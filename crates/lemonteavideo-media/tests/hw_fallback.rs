//! GPU でのデコードが途中で失敗したとき、CPU で開き直して続きから読めるか（環境変数 LEMONTEAVIDEO_HW_FAIL_AT=6 で、各素材の 6 枚目を失敗させる）。
//! 環境変数はプロセス全体に効くので、ほかのテストとは別のファイルにしている
use lemonteavideo_media::hw::{self, HwKind};
use lemonteavideo_media::video::{OutFormat, VideoDecoder};

#[test]
fn falls_back_to_cpu_and_continues() {
    let Some(p) = lemonteavideo_core::testsupport::testmedia("Proxies/cam1_Proxy.mov") else { return };
    // SAFETY: このテストのプロセスでは、ほかのスレッドが環境変数を読み書きしない（このファイルのテストは 1 つだけ）
    unsafe { std::env::set_var("LEMONTEAVIDEO_HW_FAIL_AT", "6") };
    for k in HwKind::ALL {
        if hw::probe(k, false).is_err() {
            eprintln!("{}: 使えないので飛ばす", k.label());
            continue;
        }
        let mut d = VideoDecoder::open_kinds(&p, 320, 180, OutFormat::Yuv420p, false, &[k]).unwrap();
        assert_eq!(d.hw_kind(), Some(k));
        let mut ts = Vec::new();
        for _ in 0..20 {
            ts.push(d.next_frame().unwrap().unwrap().pts_secs);
        }
        let step = ts[1] - ts[0];
        let ok = ts.windows(2).all(|w| ((w[1] - w[0]) - step).abs() < 1e-6);
        eprintln!("{}: 最後の経路 {:?}、GPU で処理 {} 枚、時刻 {:?}", k.label(), d.hw_kind(), d.hw_frames, &ts[..8]);
        assert!(ok, "フレームが飛んだ・重なった: {ts:?}");
        assert_eq!(d.hw_kind(), None, "{}: CPU で開き直していない", k.label());
        assert_eq!(d.hw_frames, 5, "{}", k.label());
    }
}
