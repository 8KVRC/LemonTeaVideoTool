//! 音声エンジン: アングルごとの音声をデコードしてミックスし、出力（`crate::output`。高速編集は WASAPI 共有モード）で再生する。
//! 再生した音声サンプル数を「マスタークロック」として映像側が参照する。
//! 音はステレオ（左右のインターリーブ）で扱う。読み方は動画編集のミキサーと同じ（`AudioReader` で 2ch に変換）。
//! ただしモノラルの素材は、下げずに左右に同じ音を出す（再生ソフトでそのファイルを鳴らしたときと同じ大きさ）。

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// プレビューの音を抑えるピーク（dBFS）。音声を複数混ぜても割れないよう・耳を守るため、最後に先読みなしのリミッターを掛ける。
/// 高速編集の音声エンジンでは、設定と関係なく常に掛ける（動画編集のプレビューは、タイムラインの「ピークを抑える」に従う）。
/// 動画編集の「ピークを抑える」の既定値と同じ
pub const PREVIEW_PEAK_DB: f64 = -1.0;

/// 混ぜた音（ステレオ・インターリーブ）にリミッターを掛け、全体の音量を掛ける。リミッターを掛けた後（全体の音量の前）の最大の大きさを返す
fn finish_mix(mix: &mut [f32], master: f32, limiter: &mut lemonteavideo_render::limiter::Limiter) -> f32 {
    limiter.process_in_place(mix);
    let peak = mix.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if master != 1.0 {
        mix.iter_mut().for_each(|v| *v *= master);
    }
    peak
}

/// プレビューの音の読み先（全機能共通の設定ファイルの "preview_audio_source"。環境設定で選ぶ）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PreviewAudioSource {
    /// プロキシの ON / OFF に合わせる（既定）
    #[default]
    FollowProxy,
    /// 常に元素材から（元素材が無ければプロキシ）
    Original,
    /// 常にプロキシから（プロキシが無い素材は元素材）
    Proxy,
}

impl PreviewAudioSource {
    pub const ALL: [PreviewAudioSource; 3] = [PreviewAudioSource::FollowProxy, PreviewAudioSource::Original, PreviewAudioSource::Proxy];
    pub const KEY: &'static str = "preview_audio_source";

    pub fn as_str(self) -> &'static str {
        match self {
            PreviewAudioSource::FollowProxy => "follow_proxy",
            PreviewAudioSource::Original => "original",
            PreviewAudioSource::Proxy => "proxy",
        }
    }

    pub fn from_str(s: &str) -> Self {
        Self::ALL.into_iter().find(|v| v.as_str() == s).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            PreviewAudioSource::FollowProxy => tr!("プロキシの ON / OFF に合わせる (既定)"),
            PreviewAudioSource::Original => tr!("常に元素材から (元素材が見つからない素材はプロキシから)"),
            PreviewAudioSource::Proxy => tr!("常にプロキシから (プロキシのない素材は元素材から)"),
        }
    }

    /// 設定ファイルから読む（無ければ既定）
    pub fn load() -> Self {
        lemonteavideo_media::ffmpeg_exe::read_setting(Self::KEY).and_then(|v| v.as_str().map(Self::from_str)).unwrap_or_default()
    }

    /// 音をプロキシから読むか。`use_proxy` はプレビューのプロキシ ON / OFF
    pub fn use_proxy(self, use_proxy: bool) -> bool {
        match self {
            PreviewAudioSource::FollowProxy => use_proxy,
            PreviewAudioSource::Original => false,
            PreviewAudioSource::Proxy => true,
        }
    }
}

pub struct AngleAudioSrc {
    pub path: PathBuf,
    /// 鳴らす音声ストリーム（ファイルの中の番号）。None なら最適な音声 1 本。
    /// 音声が複数あるファイルは、ストリームごとに別のトラックとして入れて混ぜる
    pub stream: Option<usize>,
    /// ネスト時間軸でのメディア 0 秒の位置
    pub offset: f64,
}

struct Track {
    /// 左右のインターリーブ
    ring: Mutex<VecDeque<f32>>,
    /// 最初の音が出来た（鳴らす音がないと分かった）世代
    primed: AtomicU64,
    /// 線形ゲイン（f32 のビット列）
    gain: AtomicU32,
    /// ネスト時間軸でのメディア 0 秒の位置（f64 のビット列）。同期の手動調整で変わる。
    offset: AtomicU64,
    /// 前に `levels` で読んでから鳴らした音の最大の大きさ（ゲインを掛けた後。f32 のビット列）
    peak: AtomicU32,
}

struct Inner {
    sr: u32,
    tracks: Vec<Track>,
    /// 全体の音量（線形。f32 のビット列）。混ぜた後に掛ける（自己テストで無音にするのに使う）
    master: AtomicU32,
    /// 前に `levels` で読んでから、リミッターを掛けた後の音の最大の大きさ（全体の音量の前。f32 のビット列）
    out_peak: AtomicU32,
    generation: AtomicU64,
    playing: AtomicBool,
    /// 再生開始位置（ネスト時刻 × sr）
    base: AtomicU64,
    /// base からの再生済みサンプル数
    played: AtomicU64,
    /// 最後のコールバック（画面に出す時刻をなめらかに進めるため）
    tick: crate::clock::Tick,
    quit: AtomicBool,
    /// 巻き戻し再生（時刻が base から played だけ戻る）
    reverse: AtomicBool,
    /// 止まっている間の音声スレッドを起こす合図（再生・シーク・終了で鳴らす）
    sig: Mutex<()>,
    cv: Condvar,
}

impl Inner {
    /// 合図を鳴らす（値を変えてから呼ぶ）
    fn notify(&self) {
        let _g = self.sig.lock().unwrap();
        self.cv.notify_all();
    }

    /// `cond` が true の間、合図があるまで眠る（念のため 1 秒で見直す）。
    /// 値の変更 → 合図の順なので、ロックを取ってから確かめれば合図を取りこぼさない
    fn sleep_while(&self, cond: impl Fn() -> bool) {
        let g = self.sig.lock().unwrap();
        if cond() {
            let _ = self.cv.wait_timeout(g, Duration::from_secs(1));
        }
    }

    /// 今の時刻（サンプル）
    fn pos_samples(&self) -> u64 {
        let (b, p) = (self.base.load(Ordering::Acquire), self.played.load(Ordering::Acquire));
        if self.reverse.load(Ordering::Acquire) { b.saturating_sub(p) } else { b + p }
    }
}

pub struct AudioEngine {
    inner: Arc<Inner>,
    _output: crate::output::Output,
    workers: Vec<std::thread::JoinHandle<()>>,
    pub device_name: String,
    /// 選んだとおりに開けなかったわけ（代わりに、共有モードなどで鳴らしている）
    pub warning: Option<String>,
}

impl AudioEngine {
    /// 音声デバイスが使えない場合は None を返す（映像は壁時計で再生する）
    pub fn new(srcs: Vec<AngleAudioSrc>) -> Option<Self> {
        // 高速編集は常に WASAPI 共有モード・既定のデバイス（出力の方式を選べるのは動画編集だけ）
        Self::new_on(srcs, &crate::output::OutputSettings::default())
    }

    /// 出力先を選んで開く
    pub fn new_on(srcs: Vec<AngleAudioSrc>, to: &crate::output::OutputSettings) -> Option<Self> {
        let offsets: Vec<f64> = srcs.iter().map(|s| s.offset).collect();
        let slot: Mutex<Option<Arc<Inner>>> = Mutex::new(None);
        let make = |sr: u32, channels: usize| -> crate::output::Callback {
            let inner = Arc::new(Inner {
                sr,
                tracks: offsets
                    .iter()
                    .map(|o| Track { ring: Mutex::new(VecDeque::new()), primed: AtomicU64::new(0), gain: AtomicU32::new(1.0f32.to_bits()), offset: AtomicU64::new(o.to_bits()), peak: AtomicU32::new(0) })
                    .collect(),
                master: AtomicU32::new(1.0f32.to_bits()),
                out_peak: AtomicU32::new(0),
                generation: AtomicU64::new(1),
                playing: AtomicBool::new(false),
                base: AtomicU64::new(0),
                played: AtomicU64::new(0),
                tick: Default::default(),
                quit: AtomicBool::new(false),
                reverse: AtomicBool::new(false),
                sig: Mutex::new(()),
                cv: Condvar::new(),
            });
            *slot.lock().unwrap() = Some(inner.clone());
            let cb = inner;
            let mut limiter = lemonteavideo_render::limiter::Limiter::new(PREVIEW_PEAK_DB, sr, 0).sample_peak();
            // リミッターを作り直す目安（シーク・再生の切り替えで続いていない音になる）
            let mut lim_gen = 0u64;
            // 混ぜる場所（コールバックごとに確保しない）
            let mut mix: Vec<f32> = Vec::new();
            // 最初の音を待っている世代と、待ったサンプル数
            let mut hold = (0u64, 0usize);
            Box::new(move |data: &mut [f32]| {
                if !cb.playing.load(Ordering::Acquire) {
                    data.iter_mut().for_each(|v| *v = 0.0);
                    return;
                }
                let frames = data.len() / channels;
                // 再生の始め・シークのあと、どのトラックも最初の音が出来るまでは時計も止めて待つ（長くは待たない）
                let g = cb.generation.load(Ordering::Acquire);
                if cb.tracks.iter().any(|t| t.primed.load(Ordering::Acquire) != g) {
                    if hold.0 != g {
                        hold = (g, 0);
                    }
                    if hold.1 < sr as usize * 3 / 10 {
                        hold.1 += frames;
                        data.fill(0.0);
                        return;
                    }
                }
                mix.clear();
                mix.resize(frames * 2, 0.0);
                for t in &cb.tracks {
                    let g = f32::from_bits(t.gain.load(Ordering::Relaxed));
                    let mut ring = t.ring.lock().unwrap();
                    let mut peak = 0.0f32;
                    // 左右の組で取り出す（ring は常に組の単位で入れている）
                    let k = ring.len().min(mix.len());
                    for (m, s) in mix.iter_mut().zip(ring.drain(..k)) {
                        *m += s * g;
                        peak = peak.max((s * g).abs());
                    }
                    // 正の f32 はビット列の大小と値の大小が同じ
                    t.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
                }
                if g != lim_gen {
                    lim_gen = g;
                    limiter.reset();
                }
                let peak = finish_mix(&mut mix, f32::from_bits(cb.master.load(Ordering::Relaxed)), &mut limiter);
                cb.out_peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
                for (frame, lr) in data.chunks_mut(channels).zip(mix.chunks_exact(2)) {
                    let (l, r) = (crate::output::safe(lr[0]), crate::output::safe(lr[1]));
                    if channels == 1 {
                        frame[0] = (l + r) * 0.5;
                    } else {
                        frame[0] = l;
                        frame[1] = r;
                        frame[2..].iter_mut().for_each(|v| *v = 0.0);
                    }
                }
                cb.tick.mark(g, cb.played.load(Ordering::Acquire) + frames as u64, frames as u64, sr);
                cb.played.fetch_add(frames as u64, Ordering::AcqRel);
            })
        };
        let output = crate::output::open(to, &crate::output::Preference::default(), &make)?;
        let inner = slot.lock().unwrap().take()?;
        let workers = srcs
            .into_iter()
            .enumerate()
            .map(|(i, src)| {
                let inner = inner.clone();
                std::thread::spawn(move || producer(inner, i, src))
            })
            .collect();
        Some(AudioEngine { inner, device_name: output.device_name.clone(), warning: output.warning.clone(), _output: output, workers })
    }

    pub fn sample_rate(&self) -> u32 {
        self.inner.sr
    }

    /// 出力の機器が使えなくなったか（`output::Output::lost`。開き直すまで鳴らず、時計も止まる）
    pub fn device_lost(&self) -> bool {
        self._output.lost()
    }

    /// 現在のネスト時刻（秒）。コールバックの間もなめらかに進む（`clock`）
    pub fn position(&self) -> f64 {
        let i = &self.inner;
        let (b, p) = (i.base.load(Ordering::Acquire) as f64, i.tick.smooth(i.sr));
        (if i.reverse.load(Ordering::Acquire) { b - p } else { b + p }).max(0.0) / i.sr as f64
    }

    /// 渡したサンプルの位置そのもの（秒）。鳴らし直すときに音がつながるように、シークなどはこれを使う
    fn sample_position(&self) -> f64 {
        self.inner.pos_samples() as f64 / self.inner.sr as f64
    }

    /// 巻き戻し再生にする・戻す（今の位置から作り直す）
    pub fn set_reverse(&self, reverse: bool) {
        let pos = self.sample_position();
        self.inner.reverse.store(reverse, Ordering::Release);
        self.seek(pos);
    }

    /// 位置を設定（再生中なら続けて再生）
    pub fn seek(&self, t: f64) {
        let i = &self.inner;
        {
            // 位置と世代は、溜めた音の鍵を全部取って変える（音声のスレッドが、新しい世代で前の位置から読み始めないように）
            let mut rings: Vec<_> = i.tracks.iter().map(|tr| tr.ring.lock().unwrap()).collect();
            rings.iter_mut().for_each(|r| r.clear());
            i.base.store((t.max(0.0) * i.sr as f64) as u64, Ordering::Release);
            i.played.store(0, Ordering::Release);
            i.tick.reset(i.generation.fetch_add(1, Ordering::AcqRel) + 1);
        }
        i.notify();
    }

    pub fn set_playing(&self, playing: bool) {
        if playing {
            // バッファを溜め直す
            self.seek(self.sample_position());
        }
        self.inner.playing.store(playing, Ordering::Release);
        self.inner.notify();
    }

    /// アングルのオフセット（同期位置）を変更する。再生中なら今の位置から読み直す。
    pub fn set_offset(&self, track: usize, offset: f64) {
        if let Some(t) = self.inner.tracks.get(track) {
            t.offset.store(offset.to_bits(), Ordering::Release);
            self.seek(self.sample_position());
        }
    }

    pub fn set_gain(&self, track: usize, linear: f32) {
        if let Some(t) = self.inner.tracks.get(track) {
            t.gain.store(linear.to_bits(), Ordering::Relaxed);
        }
    }

    /// 前に呼んでから、混ぜてリミッターを掛けた後の音の最大の大きさ（全体の音量を掛ける前）。呼ぶと 0 に戻す
    pub fn output_peak(&self) -> f32 {
        f32::from_bits(self.inner.out_peak.swap(0, Ordering::Relaxed))
    }

    /// トラックの数
    pub fn track_count(&self) -> usize {
        self.inner.tracks.len()
    }

    /// 全体の音量（線形）。トラックごとのゲインと `levels` には影響しない
    pub fn set_master(&self, linear: f32) {
        self.inner.master.store(linear.to_bits(), Ordering::Relaxed);
    }

    /// 全体の音量（線形）
    pub fn master(&self) -> f32 {
        f32::from_bits(self.inner.master.load(Ordering::Relaxed))
    }

    /// トラックごとに、前に呼んでから鳴らした音の最大の大きさ（ゲインを掛けた後、全体の音量を掛ける前）。
    /// 呼ぶと 0 に戻す。どの音声が実際に鳴っているかを確かめるのに使う
    pub fn levels(&self) -> Vec<f32> {
        self.inner.tracks.iter().map(|t| f32::from_bits(t.peak.swap(0, Ordering::Relaxed))).collect()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.inner.quit.store(true, Ordering::Release);
        self.inner.generation.fetch_add(1, Ordering::AcqRel);
        self.inner.notify();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

/// 1 回に読む長さ（サンプル。約 85ms）
const READ_FRAMES: usize = 4096;

/// 素材の読み込み（左右のインターリーブで返す）
struct Reader {
    r: lemonteavideo_media::audio_reader::AudioReader,
    /// モノラルの素材: 1ch で読んで左右に同じ値を出す（2ch への変換は左右を -3 dB にするため）
    mono: bool,
    tmp: Vec<f32>,
}

impl Reader {
    fn open(path: &std::path::Path, stream: Option<usize>, sr: u32) -> Option<Reader> {
        use lemonteavideo_media::audio_reader::AudioReader;
        let r = AudioReader::open(path, stream, sr, 2).ok()?;
        if r.source_channels() == 1 {
            let r = AudioReader::open(path, stream, sr, 1).ok()?;
            return Some(Reader { r, mono: true, tmp: Vec::new() });
        }
        Some(Reader { r, mono: false, tmp: Vec::new() })
    }

    fn seek(&mut self, t: f64) -> bool {
        self.r.seek(t).is_ok()
    }

    fn ended(&self) -> bool {
        self.r.ended()
    }

    /// `n` サンプル（左右で 2n 個）を `out` に足す
    fn read(&mut self, n: usize, out: &mut Vec<f32>) -> bool {
        if !self.mono {
            return self.r.read(n, out).is_ok();
        }
        self.tmp.clear();
        let ok = self.r.read(n, &mut self.tmp).is_ok();
        out.extend(self.tmp.iter().flat_map(|&v| [v, v]));
        ok
    }
}

fn producer(inner: Arc<Inner>, idx: usize, src: AngleAudioSrc) {
    // 音声は遅れに弱いので前面の候補に（載せ分けをするときだけ）
    lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Foreground);
    let sr = inner.sr;
    let max_buf = sr as usize * 2; // 1 秒先まで（左右で 2 倍）
    // ファイルは 1 回だけ開き、シークのたびに位置を変えて使う。開けなければ鳴らさない
    let mut reader = Reader::open(&src.path, src.stream, sr);
    loop {
        if inner.quit.load(Ordering::Acquire) {
            return;
        }
        if !inner.playing.load(Ordering::Acquire) {
            // 止まっている間は、再生・シークの合図まで眠る
            inner.sleep_while(|| !inner.playing.load(Ordering::Acquire) && !inner.quit.load(Ordering::Acquire));
            continue;
        }
        let ring = &inner.tracks[idx].ring;
        // `sent` は、時計が 0 のところから数えた、次に足すサンプル（足りずに無音を鳴らした分だけ遅れる）
        let (g, start, sent) = {
            let _r = ring.lock().unwrap();
            (inner.generation.load(Ordering::Acquire), inner.pos_samples(), std::cell::Cell::new(inner.played.load(Ordering::Acquire)))
        };
        let stale = || inner.generation.load(Ordering::Acquire) != g || inner.quit.load(Ordering::Acquire);
        let push = |chunk: &[f32]| -> bool {
            loop {
                if stale() {
                    return false;
                }
                {
                    let mut r = ring.lock().unwrap();
                    // 鍵の中でもう一度確かめる（シークで捨てたあとに前の音を足さないように）
                    if stale() {
                        return false;
                    }
                    if r.len() < max_buf {
                        // 音が間に合わずに無音を鳴らした分は飛ばす（そのまま足すと、次のシークまで音が映像より遅れ続ける）
                        let late = (inner.played.load(Ordering::Acquire) + r.len() as u64 / 2).saturating_sub(sent.get()) as usize;
                        r.extend(chunk.iter().skip(late * 2).copied());
                        sent.set(sent.get() + chunk.len() as u64 / 2);
                        inner.tracks[idx].primed.store(g, Ordering::Release);
                        return true;
                    }
                }
                if inner.playing.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                } else {
                    // 止めた: 溜まった音は減らないので、再生・シークまで眠る
                    inner.sleep_while(|| !inner.playing.load(Ordering::Acquire) && !stale());
                }
            }
        };
        let offset = f64::from_bits(inner.tracks[idx].offset.load(Ordering::Acquire));
        if let Some(r) = reader.as_mut() {
            if inner.reverse.load(Ordering::Acquire) {
                reverse_from(r, sr, start, offset, &push);
            } else {
                // メディア開始前（負の時刻）は、その分の無音から始まる
                forward_from(r, start as f64 / sr as f64 - offset, &push);
            }
        }
        // 終端まで来たら世代が変わるまで待つ（鳴らす音がなければ、ほかのトラックを待たせない）
        if !stale() {
            inner.tracks[idx].primed.store(g, Ordering::Release);
        }
        while !stale() {
            inner.sleep_while(|| !stale());
        }
    }
}

/// メディア時刻 `t` 秒から前へ順に、ファイルの終わりまで送る。途中で世代が変わったら戻る
fn forward_from(r: &mut Reader, t: f64, mut push: impl FnMut(&[f32]) -> bool) {
    if !r.seek(t) {
        return;
    }
    let mut buf = Vec::with_capacity(READ_FRAMES * 2);
    loop {
        buf.clear();
        if !r.read(READ_FRAMES, &mut buf) {
            return;
        }
        let end = r.ended();
        if !push(&buf) || end {
            return;
        }
    }
}

/// n サンプルの無音（左右）を送る。途中で世代が変わったら false
fn push_silence(push: &impl Fn(&[f32]) -> bool, n: usize) -> bool {
    let zeros = [0.0f32; 4096];
    let mut left = n * 2;
    while left > 0 {
        let k = left.min(zeros.len());
        if !push(&zeros[..k]) {
            return false;
        }
        left -= k;
    }
    true
}

/// 巻き戻し: `start`（サンプル）から前へ、0.25 秒の区切りを後ろから順に、中を逆向き（左右の組の順）にして送る。
/// 先頭まで戻ったら無音（UI 側で止める）。世代が変わったら戻る
fn reverse_from(r: &mut Reader, sr: u32, start: u64, offset: f64, push: &impl Fn(&[f32]) -> bool) {
    let chunk = (sr / 4).max(256) as u64;
    let mut end = start;
    let mut buf: Vec<f32> = Vec::with_capacity(chunk as usize * 2);
    loop {
        if end == 0 {
            if !push_silence(push, 2048) {
                return;
            }
            continue;
        }
        let lo = end.saturating_sub(chunk);
        let n = (end - lo) as usize;
        buf.clear();
        // メディアの時刻での区切り。メディア開始前・ファイルの終わりより後ろは無音（AudioReader が埋める）
        let m_lo = lo as f64 / sr as f64 - offset;
        if !r.seek(m_lo) || !r.read(n, &mut buf) {
            buf.clear();
        }
        buf.resize(n * 2, 0.0);
        reverse_frames(&mut buf);
        if !push(&buf) {
            return;
        }
        end = lo;
    }
}

/// 左右のインターリーブの並びを、組のまま逆順にする
fn reverse_frames(buf: &mut [f32]) {
    buf.reverse();
    for f in buf.chunks_exact_mut(2) {
        f.swap(0, 1);
    }
}

/// 確かめ用: 音声エンジンと同じ読み方・リミッターで、1 本の音声の `start` 秒から `dur` 秒をオフラインで作る。
/// (リミッター前, リミッター後)（どちらも左右のインターリーブ）
pub fn render_offline(path: &std::path::Path, stream: Option<usize>, sr: u32, start: f64, dur: f64) -> (Vec<f32>, Vec<f32>) {
    let mut raw = Vec::new();
    if let Some(mut r) = Reader::open(path, stream, sr) {
        forward_from(&mut r, start, |c| {
            raw.extend_from_slice(c);
            raw.len() < (dur * sr as f64).round() as usize * 2
        });
    }
    raw.truncate((dur * sr as f64).round() as usize * 2);
    let mut out = raw.clone();
    let mut lim = lemonteavideo_render::limiter::Limiter::new(PREVIEW_PEAK_DB, sr, 0).sample_peak();
    // コールバックと同じくらいの長さ（10ms）ずつ
    for c in out.chunks_mut(sr as usize / 100 * 2) {
        finish_mix(c, 1.0, &mut lim);
    }
    (raw, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 大きい音を 2 本混ぜても、リミッターで抑えたピークを超えない。小さい音は変えない
    #[test]
    fn mix_is_limited() {
        let sine = |amp: f32, f: f32| (0..48000).map(move |i| (i as f32 / 48000.0 * f * std::f32::consts::TAU).sin() * amp);
        let mut mix: Vec<f32> = sine(0.8, 440.0).zip(sine(0.8, 660.0)).map(|(a, b)| a + b).collect();
        assert!(mix.iter().any(|v| v.abs() > 1.2));
        let mut lim = lemonteavideo_render::limiter::Limiter::new(PREVIEW_PEAK_DB, 48000, 0).sample_peak();
        for c in mix.chunks_mut(512) {
            finish_mix(c, 1.0, &mut lim);
        }
        let th = 10f32.powf(PREVIEW_PEAK_DB as f32 / 20.0);
        assert!(mix.iter().all(|v| v.abs() <= th + 1e-6));
        let mut quiet: Vec<f32> = sine(0.3, 440.0).take(4800).collect();
        let orig = quiet.clone();
        let mut lim = lemonteavideo_render::limiter::Limiter::new(PREVIEW_PEAK_DB, 48000, 0).sample_peak();
        finish_mix(&mut quiet, 1.0, &mut lim);
        assert_eq!(quiet, orig);
        // 全体の音量 0（自己テスト）は無音。返す大きさはリミッターの後・全体の音量の前
        let peak = finish_mix(&mut quiet, 0.0, &mut lim);
        assert!(quiet.iter().all(|v| *v == 0.0));
        assert!((peak - orig.iter().fold(0.0f32, |m, v| m.max(v.abs()))).abs() < 1e-6);
    }

    #[test]
    fn audio_source_setting() {
        for v in PreviewAudioSource::ALL {
            assert_eq!(PreviewAudioSource::from_str(v.as_str()), v);
        }
        assert_eq!(PreviewAudioSource::from_str("?"), PreviewAudioSource::FollowProxy);
        assert!(PreviewAudioSource::FollowProxy.use_proxy(true) && !PreviewAudioSource::FollowProxy.use_proxy(false));
        assert!(!PreviewAudioSource::Original.use_proxy(true) && PreviewAudioSource::Proxy.use_proxy(false));
    }

    /// 巻き戻しは左右の組のまま逆順（左右が入れ替わらない）
    #[test]
    fn reverse_keeps_channels() {
        let mut b = vec![1.0, -1.0, 2.0, -2.0, 3.0, -3.0];
        reverse_frames(&mut b);
        assert_eq!(b, vec![3.0, -3.0, 2.0, -2.0, 1.0, -1.0]);
    }

    /// 音声エンジンの音は素材を 48kHz のまま読んだもの（モノラルの素材は下げずに左右に同じ音）で、普通の大きさの素材ではリミッターが掛からない
    #[test]
    fn offline_matches_reader() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !p.exists() {
            return;
        }
        let (raw, out) = render_offline(&p, None, 48000, 3.0, 2.0);
        assert_eq!(raw.len(), 2 * 96000);
        let mut r = lemonteavideo_media::audio_reader::AudioReader::open(&p, None, 48000, 1).unwrap();
        assert_eq!(r.source_channels(), 1);
        r.seek(3.0).unwrap();
        let mut want = Vec::new();
        r.read(96000, &mut want).unwrap();
        // モノラルの素材は左右に同じ音（下げない）
        assert!(raw.chunks_exact(2).zip(&want).all(|(f, w)| f[0] == *w && f[1] == *w));
        assert!(want.iter().any(|v| v.abs() > 0.01));
        let th = 10f32.powf(PREVIEW_PEAK_DB as f32 / 20.0);
        if raw.iter().all(|v| v.abs() <= th) {
            assert_eq!(raw, out);
        }
    }
}
