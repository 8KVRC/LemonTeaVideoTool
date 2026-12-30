//! できあがりの大きさと、かかる時間の見込み: 実際と同じ設定で、何か所かを短く作ってみて測る (計算だけでは、絵の細かさで何倍も違う)。
//!
//! - 真ん中を 3 秒、ほかを 1 秒ずつ。長さの違うものどうしの差から、ffmpeg の起動などにかかる時間を除いた速さが分かる。
//!   はじめは 1 秒のもの (その PC で初めて GPU の縮小を使うとき、ドライバーの準備に 7 秒ほどかかるので、速さはいちばん速かったもので見る。
//!   はじめが遅かったら、準備のためか、本当に遅いのかを、短いもう 1 か所で見分けてから、3 秒のものへ進む)
//! - 元のキーフレームから始める (途中から始めると、その手前のデコードに時間がかかり、速さが分からない)
//! - 短く作ると、始まりのキーフレームの分だけ大きく出るので、その分を直す
//! - 1 か所ごとに見込みを出し直す。時間のかかる設定 (CPU での AV1 など) では、途中でやめる
//! - CPU だけで作る形式 (H.266 など。`Codec::on_cpu`) は、真ん中の 1 秒から測り、はじめの 1 か所も入れて 15 秒ほどでやめる
//!   (8K の H.266 は、1 秒分に 20 秒かかり、メモリも 10 GB を超える)

use crate::exec::{self, Sample};
use crate::make::Make;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// 見込み
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    pub bytes: u64,
    pub seconds: f64,
}

/// 測るのをやめる目安 (秒。はじめの 1 か所を除く)
const ENOUGH: f64 = 10.0;
/// CPU だけで作る形式の、測るのをやめる目安 (秒。はじめの 1 か所も入れて)
const ENOUGH_ON_CPU: f64 = 15.0;

/// 測る場所: (元の時刻, 長さ)。長い動画は 5 か所、短い動画は少なく。`cpu` (CPU だけで作る形式) では、1 か所で終わることもあるので、
/// 真ん中を短く、はじめに
fn places(seconds: f64, cpu: bool) -> Vec<(f64, f64)> {
    let (long, short) = (3f64.min(seconds), 1f64.min(seconds));
    let rest: &[f64] = if seconds >= 30.0 { &[0.1, 0.9, 0.3, 0.7] } else if seconds >= 10.0 { &[0.15, 0.85] } else if seconds >= 5.0 { &[0.1] } else { &[] };
    let mut v: Vec<(f64, f64)> = rest.iter().map(|k| (k * seconds - 0.5, 1.0)).collect();
    if cpu {
        v.iter_mut().take(1).for_each(|p| p.1 = long);
        v.insert(0, ((seconds - short) / 2.0, short));
    } else {
        v.insert(v.len().min(1), ((seconds - long) / 2.0, long));
    }
    v
}

/// `places` を、元のキーフレームのすぐ後ろに寄せる (同じキーフレームになる所は 1 回だけ)。`keys` はキーフレームの時刻 (分からなければ空)
fn on_keys(places: Vec<(f64, f64)>, keys: &[f64]) -> Vec<(f64, f64)> {
    // ffmpeg は、形式によって 3/23 秒手前を探すので、その分を足しておく
    const LEAD: f64 = 0.14;
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (at, len) in places {
        let at = at.max(0.0);
        let key = lemonteavideo_media::cut::keyframe_at_or_before(keys, at);
        let at = if keys.is_empty() { at } else if key > 0.0 { key + LEAD } else { 0.0 };
        if !out.iter().any(|o| o.0 == at) {
            out.push((at, len));
        }
    }
    out
}

/// 次に測る場所を `rest` から取る (もう十分なら None)。`spent` は、はじめの 1 か所のあとにかかった時間 (`cpu` では、はじめから)
fn next(rest: &mut Vec<(f64, f64)>, samples: &[Sample], spent: f64, cpu: bool) -> Option<(f64, f64)> {
    if cpu {
        // 残りの時間で済むもの
        let slow = samples.iter().map(|s| s.took / s.len).fold(0.0, f64::max);
        let i = rest.iter().position(|p| samples.is_empty() || spent + slow * p.1 <= ENOUGH_ON_CPU)?;
        return Some(rest.remove(i));
    }
    let i = match samples {
        [s] if s.took > 5.0 => rest.iter().position(|p| p.1 <= s.len).unwrap_or(0),
        _ => 0,
    };
    let fastest = samples.iter().map(|s| s.took / s.len).fold(f64::INFINITY, f64::min);
    if rest.is_empty() || samples.len() > 1 && spent + fastest * rest[i].1 > ENOUGH {
        return None;
    }
    Some(rest.remove(i))
}

/// 測ったものから、全体の見込みを出す
fn combine(samples: &[Sample], m: &Make) -> Option<Estimate> {
    let e = combine_once(samples, m)?;
    // マルチパス: 1 回目は少し速い (絵を書かない)
    Some(if m.two_passes() { Estimate { seconds: e.seconds * 1.8, ..e } } else { e })
}

fn combine_once(samples: &[Sample], m: &Make) -> Option<Estimate> {
    let (mut bytes, mut secs) = (0.0, 0.0);
    let mut keys = Vec::new();
    for s in samples {
        let all: u64 = s.packets.iter().map(|p| p.1).sum();
        let first = s.packets.first()?.1;
        // 始まりのキーフレームを、ほかのコマの平均に置き換える (残りのキーフレームは、場面の変わり目なのでそのまま)
        let n = s.packets.len() as f64;
        bytes += if n > 1.0 { (all - first) as f64 * n / (n - 1.0) } else { first as f64 };
        secs += n / m.fps;
        keys.push(first as f64);
    }
    let video = bytes / secs * m.seconds + keys.iter().sum::<f64>() / keys.len() as f64 * (m.seconds * m.fps / m.codec.key_gap(m.fps)).max(1.0);
    let video = m.cap.map_or(video, |c| video.min(c.max_bps as f64 / 8.0 * (m.seconds + 2.0)));
    let total = (video + m.audio_rate * m.seconds) as u64;
    // 速さ: いちばん長いものと、短いもののうちいちばん速かったものの差から
    let long = samples.iter().max_by(|a, b| a.len.total_cmp(&b.len).then(b.took.total_cmp(&a.took)))?;
    let short = samples.iter().filter(|s| s.len < long.len * 0.7).min_by(|a, b| a.took.total_cmp(&b.took));
    let paces: Option<Vec<f64>> = samples.iter().map(|s| s.pace).collect();
    let (per, start) = match short {
        _ if paces.is_some() => (paces.iter().flatten().sum::<f64>() / samples.len() as f64, 1.0),
        None => ((long.took - 0.5).max(long.took * 0.4) / long.len, 0.5),
        Some(s) => {
            // 差が小さくて測れないほど速いとき・短いほうが遅かったときは、起動の分も入った値で (少し長めに出る)
            let per = ((long.took - s.took) / (long.len - s.len)).max(long.took / long.len * 0.2);
            (per, (s.took - per * s.len).max(0.0))
        }
    };
    Some(Estimate { bytes: m.limit().map_or(total, |l| total.min(l)), seconds: per * m.seconds * 1.03 + start })
}

/// 裏で測っているもの
pub struct Measuring {
    exe: PathBuf,
    pub path: PathBuf,
    pub make: Make,
    cancel: Arc<AtomicBool>,
    /// 動かしている ffmpeg も止める (アプリを閉じるとき・CPU だけで作る形式)
    kill: Arc<AtomicBool>,
    found: Arc<Mutex<Option<Estimate>>>,
    handle: std::thread::JoinHandle<()>,
}

impl Measuring {
    /// 測り始める。`light` は、一覧にたくさんあるとき (測る場所を減らす)
    pub fn start(exe: PathBuf, path: PathBuf, make: Make, light: bool, ctx: eframe::egui::Context) -> Measuring {
        let (cancel, found) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
        let kill = Arc::new(AtomicBool::new(false));
        let (c, k, f, p, m) = (cancel.clone(), kill.clone(), found.clone(), path.clone(), make.clone());
        let ffmpeg = exe.clone();
        let handle = std::thread::spawn(move || {
            // VP9 は、QSV で作れるかで、かかる時間が大きく違う
            if m.qsv {
                exec::encoder_for(&exe, &m);
            }
            let (mut decode, cpu) = (None, exec::by_cpu(&exe, &m));
            let mut samples = Vec::new();
            let keys = lemonteavideo_media::cut::keyframes(&p).unwrap_or_default();
            let mut rest: Vec<(f64, f64)> = on_keys(places(m.seconds, cpu), &keys).into_iter().take(if light { 3 } else { 5 }).collect();
            if m.codec.in_parts() {
                // CPU のコアを 1 つしか使わないので、3 か所を同時に
                let frames = lemonteavideo_media::parts::trial(m.size, m.codec == crate::make::Codec::Cinepak) as f64;
                rest.iter_mut().for_each(|p| p.1 = frames / m.fps);
                let ready = exec::encoder_for(&exe, &m).is_some();
                let samples: Vec<Sample> = std::thread::scope(|s| {
                    let all: Vec<_> = rest.iter().take(if ready { 3 } else { 0 }).map(|(at, len)| s.spawn(|| exec::sample(&exe, &p, &m, *at, *len, &mut None, &k))).collect();
                    all.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
                });
                *f.lock().unwrap() = combine(&samples, &m);
                ctx.request_repaint();
                return;
            }
            let mut first = cpu.then(Instant::now);
            while let Some((at, len)) = next(&mut rest, &samples, first.map_or(0.0, |t: Instant| t.elapsed().as_secs_f64()), cpu) {
                if c.load(Ordering::Relaxed) {
                    break;
                }
                let Some(s) = exec::sample(&exe, &p, &m, at, len, &mut decode, &k) else { break };
                eprintln!("見込み: {} の {at:.1} 秒から {len:.1} 秒 → {} コマ、{:.2} 秒", p.display(), s.packets.len(), s.took);
                // 測る所が 1 か所だけの短い動画でも、初めての GPU の準備で遅かったら、同じ所をもう一度
                if samples.is_empty() && rest.is_empty() && s.took > 5.0 && !cpu {
                    rest.push((at, len));
                }
                samples.push(s);
                first.get_or_insert_with(Instant::now);
                // GPU では、1 か所だけでは時間がまだ分からない (初めての準備の分かもしれない)
                if samples.len() > 1 || rest.is_empty() || cpu {
                    *f.lock().unwrap() = combine(&samples, &m);
                    ctx.request_repaint();
                }
            }
            ctx.request_repaint();
        });
        Measuring { exe: ffmpeg, path, make, cancel, kill, found, handle }
    }

    /// 今までに分かった見込み
    pub fn so_far(&self) -> Option<Estimate> {
        *self.found.lock().unwrap()
    }

    /// 途中でやめたか (見込みがなくても、測れないとは限らない)
    pub fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn finished(&self) -> bool {
        self.handle.is_finished()
    }

    /// やめる。動かしている ffmpeg は、短いので止めずに終わりを待つ。CPU だけで作る形式は長くかかるので、すぐ止める
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        if exec::by_cpu(&self.exe, &self.make) {
            self.kill.store(true, Ordering::Relaxed);
        }
    }

    /// 終わりを待つ
    pub fn wait(self) {
        let _ = self.handle.join();
    }

    /// アプリを閉じるとき: ffmpeg も止めて (閉じればどのみち終わる)、途中のファイルを消し終えるのを少しだけ待つ
    /// (間に合わなければ、次に開いたときに消す。`exec::sweep`)
    pub fn close(self) {
        self.stop();
        self.kill.store(true, Ordering::Relaxed);
        let t = Instant::now();
        while !self.finished() && t.elapsed().as_secs_f64() < 2.0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::look;
    use crate::make::{decide, Fix, Kind, Purpose, Want};
    use crate::plan::AacEncoder;

    fn make_of(l: &crate::look::Look, w: Want) -> Make {
        match decide(l, &l.first_choice(), Fix::AUTO, &w, AacEncoder::Ffmpeg).kind {
            Kind::Make(m) => *m,
            k => panic!("{k:?}"),
        }
    }

    /// 計算: キーフレームの分・音声・上限・起動の時間
    #[test]
    fn combine_samples() {
        let l = crate::look::Look {
            streams: vec![],
            seconds: 100.0,
            bytes: 10_000_000_000,
            ext: "mov".into(),
            video: Some(crate::look::Picture { mates: vec![], codec: "hevc".into(), width: 3840, height: 2160, fps: lemonteavideo_core::Rational::integer(60), pix_fmt: "yuv420p".into(), ..Default::default() }),
        };
        let mut m = make_of(&l, Want { purpose: Purpose::Any, ..Default::default() });
        // キーフレーム 100 kB・ほか 10 kB。起動に 0.4 秒、1 秒分を 0.5 秒で作る
        let s = |len: f64| Sample { len, took: 0.4 + len * 0.5, packets: (0..(len * 60.0) as usize).map(|i| (i == 0, if i == 0 { 100_000 } else { 10_000 })).collect(), pace: None };
        let e = combine(&[s(3.0), s(1.0), s(1.0)], &m).unwrap();
        let want = 6000.0 * 10_000.0 + 100_000.0 * 24.0;
        assert!((e.bytes as f64 / want - 1.0).abs() < 0.01 && (e.seconds - 51.9).abs() < 0.5, "{e:?} {want}");
        // 1 か所だけでも出す
        assert!((combine(&[s(3.0)], &m).unwrap().seconds - 48.0).abs() < 5.0);
        // 上限と音声
        m.cap = Some(crate::make::Cap { limit: 20_000_000, max_bps: 1_000_000, target_bps: 900_000 });
        m.audio_rate = 24_000.0;
        assert_eq!(combine(&[s(3.0)], &m).unwrap().bytes, (125_000.0 * 102.0 + 2_400_000.0) as u64);
        assert_eq!((places(100.0, false).len(), places(12.0, false).len(), places(2.0, false)), (5, 3, vec![(0.0, 2.0)]));
        // 速さが分かっているもの (区切って同時に作る形式): かかった時間は見ない
        assert!((combine(&[Sample { pace: Some(2.0), took: 99.0, ..s(1.0) }, Sample { pace: Some(4.0), ..s(1.0) }], &m).unwrap().seconds - 310.0).abs() < 1.0);
        // 初めて使う GPU の準備で、はじめの 1 か所だけが遅くても、時間の見込みは変わらない
        m.cap = None;
        let slow = Sample { took: 8.0, ..s(1.0) };
        assert!((combine(&[slow.clone(), s(3.0), s(1.0)], &m).unwrap().seconds - 51.9).abs() < 0.5);
        assert!(combine(&[slow.clone(), s(3.0)], &m).unwrap().seconds < 60.0);
        // 測る順: ふつうは 1 秒 → 3 秒 → ほか。はじめが遅かったら、もう 1 か所を 1 秒だけ測って見分ける
        let order_on = |took: fn(usize, f64) -> f64, cpu: bool| {
            let (mut rest, mut done, mut spent) = (places(100.0, cpu), Vec::new(), 0.0);
            while let Some((_, len)) = next(&mut rest, &done, spent, cpu) {
                let t = took(done.len(), len);
                spent += if done.is_empty() && !cpu { 0.0 } else { t };
                done.push(Sample { took: t, ..s(len) });
            }
            done
        };
        let order = |took: fn(usize, f64) -> f64| order_on(took, false);
        let lens = |v: &[Sample]| v.iter().map(|s| s.len).collect::<Vec<_>>();
        assert_eq!(lens(&order(|_, len| 0.5 + len * 0.4)), [1.0, 3.0, 1.0, 1.0, 1.0]);
        let cold = order(|i, len| if i == 0 { 9.0 } else { 0.4 + len * 0.5 });
        assert!(lens(&cold) == [1.0, 1.0, 3.0, 1.0, 1.0] && (combine(&cold, &m).unwrap().seconds - 51.9).abs() < 0.5);
        // 本当に遅い (1 秒に 20 秒): 2 か所でやめて、その速さで出す
        let slow = order(|_, len| 0.5 + len * 20.0);
        assert!(lens(&slow) == [1.0, 1.0] && (combine(&slow, &m).unwrap().seconds - 2060.0).abs() < 10.0);
        // CPU だけで作る形式: 真ん中の 1 秒から。速ければ 3 秒も測り、遅ければ 1 秒を 2 か所、とても遅ければ (8K の H.266 など) 1 か所だけ
        assert_eq!(lens(&order_on(|_, len| 0.3 + len * 0.8, true)), [1.0, 3.0, 1.0, 1.0, 1.0]);
        assert_eq!(lens(&order_on(|_, len| 0.5 + len * 4.0, true)), [1.0, 1.0, 1.0]);
        let one = order_on(|_, len| 0.5 + len * 20.0, true);
        assert!(lens(&one) == [1.0] && (combine(&one, &m).unwrap().seconds - 2060.0).abs() < 10.0);
        assert_eq!((places(40.0, true)[0], places(4.0, true)), ((19.5, 1.0), vec![(1.5, 1.0)]));
        assert!([5.0, 12.0, 30.0].iter().all(|s| [false, true].iter().all(|c| places(*s, *c).iter().all(|(at, len)| *at >= 0.0 && at + len <= *s))));
        // キーフレームに寄せる (10 秒ごとなら、重なる所は 1 回)
        assert_eq!(on_keys(places(40.0, false), &[0.0, 10.0, 20.0, 30.0]), vec![(0.0, 1.0), (10.14, 3.0), (30.14, 1.0), (20.14, 1.0)]);
        assert_eq!(on_keys(vec![(5.0, 1.0)], &[]), vec![(5.0, 1.0)]);
    }

    /// 実際の動画で、見込みと、作ったものの大きさ・時間がおよそ合う
    #[test]
    fn matches_the_real_result() {
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-estimate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mp4");
        let ok = std::process::Command::new(&ff).args("-v error -y -f lavfi -i testsrc2=s=1280x720:r=60:d=40 -c:v mpeg4 -q:v 3 -bf 2 -g 300".split(' ')).arg(&src).status().unwrap().success();
        assert!(ok);
        let l = look(&src).unwrap();
        let custom = |codec, ext: &str| Want { purpose: Purpose::Custom, custom: crate::make::Custom { container: crate::plan::VIDEO_FORMATS.iter().position(|f| f.ext == ext).unwrap(), video: crate::make::VideoMode::Make(codec), size: crate::make::Size::P240, ..Want::default().custom }, ..Default::default() };
        use crate::make::Codec;
        // 測り始めてすぐやめたら、見込みは出ないが、「測れない」とは区別できる
        let m = Measuring::start(ff.clone(), src.clone(), make_of(&l, custom(Codec::Cinepak, "avi")), false, Default::default());
        m.stop();
        while !m.finished() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(m.stopped() && m.so_far().is_none());
        for (p, w) in [("legacy", Want { purpose: Purpose::Any, ..Default::default() }), ("web", Want::default()), ("vp9", custom(Codec::Vp9, "webm")), ("wmv", custom(Codec::Wmv, "wmv")), ("h263", custom(Codec::H263, "avi")), ("cinepak", Want { fps: [Some(lemonteavideo_core::Rational::integer(15)); 4], ..custom(Codec::Cinepak, "avi") }), ("svq1", custom(Codec::Sorenson, "mov"))] {
            let m = make_of(&l, w);
            let t = Instant::now();
            let e = Measuring::start(ff.clone(), src.clone(), m.clone(), false, Default::default());
            while !e.finished() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let (e, measured) = (e.so_far().unwrap(), t.elapsed().as_secs_f64());
            let out = dir.join(format!("out.{}", m.ext));
            let t = Instant::now();
            exec::make(&ff, None, &src, &out, &m, &AtomicBool::new(false), &mut |_| {}).unwrap();
            let (bytes, took) = (std::fs::metadata(&out).unwrap().len(), t.elapsed().as_secs_f64());
            println!("{p}: 見込み {:.2} MB・{:.1} 秒 (測るのに {measured:.1} 秒)、実際 {:.2} MB・{took:.1} 秒", e.bytes as f64 / 1e6, e.seconds, bytes as f64 / 1e6);
            assert!((e.bytes as f64 / bytes as f64 - 1.0).abs() < 0.35, "{p}: 大きさ");
            // 時間の見込みは、ほかの試験と CPU を取り合う遅い仮想マシン (GitHub の CI) では当てにならない
            if std::env::var_os("CI").is_none() {
                assert!(e.seconds < took * 3.0 + 1.0 && e.seconds > took * 0.3 - 1.0, "{p}: 時間");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
