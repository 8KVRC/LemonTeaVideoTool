//! フレームカーソルの先読み（別のスレッドでデコードしておく）: 同じスレッドで読むときと同じフレームが出ること。
//! testmedia/ がある場合だけ
use lemonteavideo_media::cursor::FrameCursor;
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::PathBuf;

#[track_caller]
fn testmedia(name: &str) -> Option<PathBuf> {
    lemonteavideo_core::testsupport::testmedia(name)
}

/// 時刻ごとのフレーム（無ければ None）の時刻と中身の要約
fn walk(c: &mut FrameCursor, times: &[f64]) -> Vec<Option<(f64, u64)>> {
    times
        .iter()
        .map(|&t| {
            c.frame_at(t).unwrap().map(|f| {
                let h = f.data.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
                (f.pts_secs, h)
            })
        })
        .collect()
}

fn times() -> Vec<f64> {
    let mut v = Vec::new();
    // 頭から 1 コマずつ・少し飛ばして進む・戻る・3 秒より先へ飛ぶ・終わりを過ぎる・終わりのあとで戻る
    for i in 0..40 {
        v.push(i as f64 / 60.0);
    }
    v.extend([0.9, 1.3, 2.0, 0.5, 0.51, 4.5, 4.6, 3.0, 12.0, 11.95, 19.9, 25.0, 26.0, 1.0, 1.0 + 1.0 / 60.0, 30.0]);
    v
}

#[test]
fn read_ahead_gives_the_same_frames() {
    let Some(p) = testmedia("Proxies/cam1_Proxy.mov") else { return };
    let ts = times();
    for fmt in [OutFormat::Yuv420p, OutFormat::Rgba] {
        let open = || VideoDecoder::open_with(&p, 320, 180, fmt, true).unwrap();
        let inline = walk(&mut FrameCursor::with_read_ahead(open(), false), &ts);
        let ahead = walk(&mut FrameCursor::with_read_ahead(open(), true), &ts);
        assert_eq!(inline.len(), ahead.len());
        for (i, (a, b)) in inline.iter().zip(&ahead).enumerate() {
            assert_eq!(a, b, "{fmt:?} {} 秒", ts[i]);
        }
        assert!(inline.iter().any(|x| x.is_none()), "終わりを過ぎた所は None");
        assert!(inline[..40].iter().all(|x| x.is_some()));
    }
}

/// 先読みのカーソルを何本も別のスレッドで同時に読み、終わりで止まらずに捨てられる（スレッドを片付ける）
#[test]
fn many_read_ahead_cursors_at_once() {
    let Some(p) = testmedia("Proxies/cam1_Proxy.mov") else { return };
    let ts: Vec<f64> = (0..120).map(|i| i as f64 / 60.0).collect();
    let want = walk(&mut FrameCursor::with_read_ahead(VideoDecoder::open_with(&p, 320, 180, OutFormat::Yuv420p, true).unwrap(), false), &ts);
    // 合成と同じく 1 本のスレッドで 4 本のカーソルを順に読む
    let mut cs: Vec<FrameCursor> = (0..4).map(|_| FrameCursor::with_read_ahead(VideoDecoder::open_with(&p, 320, 180, OutFormat::Yuv420p, true).unwrap(), true)).collect();
    for (k, &t) in ts.iter().enumerate() {
        for c in cs.iter_mut() {
            let got = walk(c, &[t]);
            assert_eq!(got[0], want[k], "{t} 秒");
        }
    }
    // 途中で捨てる（先読みの途中でも止まる）
    drop(cs);
}
