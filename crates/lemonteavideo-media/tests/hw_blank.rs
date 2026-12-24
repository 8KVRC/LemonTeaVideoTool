//! GPU から取り出したフレームが空（Y・U・V が全部 0）だったとき、それを出さずに CPU で開き直し、同じフレームから読み直すか。
//! UHD 630 の D3D12VA で、縮小したフレームが中身のないまま取り出され、合成が暗い緑一色になった件。
//! 環境変数 LEMONTEAVIDEO_HW_BLANK_AT=6 で、各素材を GPU で処理する 6 枚目を空のフレームにする（プロセス全体に効くので別のファイル）
use lemonteavideo_media::hw::{self, HwKind};
use lemonteavideo_media::video::{OutFormat, VideoDecoder};

#[test]
fn blank_gpu_frame_reopens_on_cpu() {
    let Some(p) = lemonteavideo_core::testsupport::testmedia("Proxies/cam3_Proxy.mov") else { return };
    // SAFETY: このテストのプロセスでは、ほかのスレッドが環境変数を読み書きしない（このファイルのテストは 1 つだけ）
    unsafe { std::env::set_var("LEMONTEAVIDEO_HW_BLANK_AT", "6") };
    for k in HwKind::ALL {
        if hw::probe(k, false).is_err() {
            eprintln!("{}: 使えないので飛ばす", k.label());
            continue;
        }
        for fmt in [OutFormat::Rgba, OutFormat::Yuv420p] {
            let mut d = VideoDecoder::open_kinds(&p, 320, 180, fmt, false, &[k]).unwrap();
            assert_eq!(d.hw_kind(), Some(k));
            // シークの直後に空のフレームが出ても、前の位置に戻らずにシーク先から読み直す
            d.seek(2.1).unwrap();
            let mut ts = Vec::new();
            for _ in 0..12 {
                let f = d.next_frame().unwrap().unwrap();
                // 空のフレーム（RGBA なら緑一色、YUV なら色差が全部 0）は出てこない
                let blank = match fmt {
                    OutFormat::Rgba => f.data.chunks(4).all(|p| p[0] == 0 && p[2] == 0),
                    _ => f.data[(f.width * f.height) as usize..].iter().all(|&v| v == 0),
                };
                assert!(!blank, "{} {fmt:?}: 空のフレームが出た (時刻 {})", k.label(), f.pts_secs);
                ts.push(f.pts_secs);
            }
            eprintln!("{} {fmt:?}: 最後の経路 {:?}、GPU で処理 {} 枚、時刻 {:?}", k.label(), d.hw_kind(), d.hw_frames, &ts[..8]);
            let step = ts[1] - ts[0];
            assert!((ts[0] - 2.1).abs() < step, "{} {fmt:?}: シーク先から始まっていない: {ts:?}", k.label());
            assert!(ts.windows(2).all(|w| ((w[1] - w[0]) - step).abs() < 1e-6), "{} {fmt:?}: フレームが飛んだ・重なった: {ts:?}", k.label());
            assert_eq!(d.hw_kind(), None, "{} {fmt:?}: CPU で開き直していない", k.label());
            assert_eq!(d.hw_frames, 5, "{} {fmt:?}", k.label());
        }
    }
}
