//! CPU の載せ分けを入れたとき（`LEMONTEAVIDEO_CPU_POLICY=auto`）、前面に載せたスレッドで開いた素材の
//! スレッド（フレームの先読み・FFmpeg の CPU デコードのフレームスレッド・フィルタのグラフ）が同じ集合に載ること。
//! この試験だけのプロセスで載せ分けを入れる。前面と裏に分けられない CPU（全部同じ種類・1 つの範囲）と、testmedia/ がないときは確かめない
use lemonteavideo_core::{Deinterlace, FieldOrder, QualityMethod, SourceFx};
use lemonteavideo_media::cpu::{self, Topology, Work};
use lemonteavideo_media::cursor::FrameCursor;
use lemonteavideo_media::video::{OutFormat, VideoDecoder};

#[test]
fn opened_media_threads_follow_the_opening_thread() {
    // SAFETY: この試験のプロセスで、ほかのスレッドが環境変数を読む前に 1 回だけ
    unsafe { std::env::set_var("LEMONTEAVIDEO_CPU_POLICY", "auto") };
    let Some(p) = lemonteavideo_core::testsupport::testmedia("cam1.mov") else { return };
    if Topology::get().set_ids(Work::Foreground).is_none() {
        return;
    }
    assert!(cpu::placement_on());
    lemonteavideo_media::init();
    std::thread::spawn(move || {
        cpu::place_thread(Work::Foreground);
        assert_eq!(cpu::current_work(), Some(Work::Foreground));

        // CPU デコード + 先読み: 先読みのスレッド 1 本と、FFmpeg のフレームスレッド (`decode_threads` 本。FFmpeg が作るのはそれより 1 本少ないことがある)
        let before = cpu::census();
        let mut c = FrameCursor::new(VideoDecoder::open(&p, 320, 180).unwrap());
        assert!(c.frame_at(0.5).unwrap().is_some());
        let after = cpu::census();
        let want = 1 + cpu::decode_threads().saturating_sub(1);
        assert!(after.foreground >= before.foreground + want, "前面 {} → {} (少なくとも {want} 本増えるはず)", before.foreground, after.foreground);
        assert!(after.unplaced <= before.unplaced, "指定なしのスレッドが増えた: {before:?} → {after:?}");
        drop(c);

        // 素材の処理 (インターレース解除 bwdif): フィルタのグラフのスレッド (`filter_threads` 本。作るのは 1 本少ない)
        let fx = SourceFx { deinterlace: Deinterlace::Quality, quality_method: QualityMethod::Bwdif, field_order: Some(FieldOrder::Tff), ..Default::default() };
        let before = cpu::census();
        let mut d = VideoDecoder::open_fx(&p, 320, 180, OutFormat::Rgba, false, Some(&fx)).unwrap();
        assert!(d.next_frame().unwrap().is_some());
        let after = cpu::census();
        let want = cpu::decode_threads().saturating_sub(1) + cpu::filter_threads().saturating_sub(1);
        assert!(after.foreground >= before.foreground + want, "前面 {} → {} (少なくとも {want} 本増えるはず)", before.foreground, after.foreground);
        assert!(after.unplaced <= before.unplaced, "指定なしのスレッドが増えた: {before:?} → {after:?}");
        // シークするとフィルタを作り直す。作り直したスレッドも前面に
        d.seek(2.0).unwrap();
        assert!(d.next_frame().unwrap().is_some());
        let again = cpu::census();
        assert!(again.unplaced <= before.unplaced, "シークのあと指定なしのスレッドが増えた: {before:?} → {again:?}");
    })
    .join()
    .unwrap();
}
