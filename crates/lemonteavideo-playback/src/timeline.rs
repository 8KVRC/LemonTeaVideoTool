//! 一般のタイムラインの再生（動画編集のプレビュー）。
//!
//! - 音声: 書き出しと同じミキサー（`lemonteavideo_render::mixer`）で作った音を cpal で鳴らす。再生したサンプル数が時計。
//!   ミックスはタイムラインの「音声の内部処理」の型（64-bit float なら f64）で行い、機器に渡すときに f32 にする
//!   （ビットパーフェクトのタイムラインも、プレビューは機器のサンプリングレートに変換して f32 で鳴らす）。
//!   タイムラインの「ピークを抑える」がオンなら、ミキサーの中（書き出しと同じ）に加えて、再生の音量を掛けた後の最後にも
//!   同じ値で先読みなしのリミッターを掛ける（`set_output_limit`）。オフなら掛けない（音量を上げすぎて割れたことに気づけるように）。
//!   メーターはミキサーの後・再生の音量の前を測る。
//!   チャンネルはタイムラインの設定の並び（1〜8ch）。機器にその並びのスピーカーが全部あれば（5.1 の機器に 5.1 など）そのまま出し、
//!   なければステレオに混ぜて出す（C とサラウンドは -3 dB、LFE は捨て、大きくなりすぎないよう全体を下げる。`route_matrix`）。
//! - 映像: 書き出しと同じ合成エンジン（`lemonteavideo_render::compose`）を別スレッドで動かし、要求された時刻の
//!   フレームを作る。UI は最新のフレームを表示するだけ（重い場面ではフレームが間引かれる）。
//!   GPU の装置を渡されたら（`set_gpu`）、GPU で合成し（`lemonteavideo_render::gpu`）、出来た画像を GPU に置いたまま渡す。
//!   GPU での合成に失敗したら、それ以降は CPU で合成する（`gpu_error` で理由が分かる。装置を渡し直すとまた GPU を試す）。
//! - 再生の速さ（`set_rate`）: 倍速・スロー・巻き戻し（負の値）。音は速さに合わせて伸び縮みさせる（音程も変わる）。巻き戻しは短い区切りごとに逆順に鳴らす。
//! - 編集でプロジェクトが変わったら `set_project` で差し替える。等倍の再生中は溜めた音を捨てない: 溜めた範囲の音が変わらなければ
//!   そのまま鳴らし、変わるなら変わる所から作り直して上書きする（鳴らしている途中の音が変わるときだけ短いクロスフェード。`follow_edit`）。
//!   アングルの切り替えなどの編集で音が途切れないように

use lemonteavideo_core::{AudioLayout, Project};
use lemonteavideo_render::compose::Compositor;
use lemonteavideo_render::gpu::{Gpu, GpuCompositor, OutImage};
use lemonteavideo_render::mixer::PreviewMixer as Mixer;
use lemonteavideo_render::mixer::{EditChange, preview_format};
use lemonteavideo_render::timeline::TimelineView;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// プレビューに使う素材: プロキシがあればプロキシ
pub fn preview_path(p: &Project, media_id: &str) -> Option<PathBuf> {
    preview_path_ex(p, media_id, true)
}

/// use_proxy が false なら元素材（オリジナル画質の確認用。元素材が見つからなければプロキシ）
pub fn preview_path_ex(p: &Project, media_id: &str, use_proxy: bool) -> Option<PathBuf> {
    lemonteavideo_render::media_path(p, media_id, use_proxy)
}

// ---------------------------------------------------------------------------
// 音声
// ---------------------------------------------------------------------------

struct AudioInner {
    sr: u32,
    /// 音をプロキシから読む（`set_proxy_audio`）
    proxy_audio: AtomicBool,
    ring: Mutex<VecDeque<f32>>,
    /// シーク・再生の始め（溜めた音を捨てて作り直す）の回数
    generation: AtomicU64,
    /// 再生中の編集（`set_project`。溜めた音は捨てず、音声のスレッドがつなぎ直す `follow_edit`）の回数
    edit: AtomicU64,
    /// 音声のスレッドが音に入れ終えた編集の回数（`edit` と同じなら、それまでの編集はもう鳴らす音に入っている）
    edit_done: AtomicU64,
    playing: Arc<AtomicBool>,
    /// 再生開始位置（サンプル）
    base: AtomicU64,
    /// base からの再生済みサンプル数
    played: AtomicU64,
    /// 最後のコールバック（`heard_position` をなめらかに進めるため）
    tick: crate::clock::Tick,
    /// 出力の遅れ（渡した音が耳に届くまでのフレーム数）。時刻は played からこれを引いて、映像を聞こえている音にそろえる
    latency: AtomicU64,
    quit: AtomicBool,
    project: Mutex<(Arc<Project>, String)>,
    /// サンプルに掛ける再生の音量（f32 のビット。コールバックがなだらかに変える）
    volume_bits: Arc<std::sync::atomic::AtomicU32>,
    /// 最後のリミッターのピーク（dBFS の f64 のビット。NaN なら掛けない）
    limit_bits: AtomicU64,
    /// 最初の音が出来た世代（`generation` と違えば、再生の始め・シークのあとの音を作っている途中）
    primed: AtomicU64,
    /// 再生中に音が間に合わなかった（無音で埋めた）サンプル数（途切れの計測用）
    starved: AtomicU64,
    /// 音を作るのにかかった時間（ナノ秒の累計。計測用）
    render_ns: AtomicU64,
    /// 再生の速さ（f64 のビット。1 = 等倍、負 = 巻き戻し）
    rate_bits: AtomicU64,
    /// 前に読んでから鳴らした音のチャンネルごとのトゥルーピーク（再生の音量を掛ける前 = 書き出しと同じ大きさ。正の f32 のビットは大小の順が値と同じ）
    peak_bits: [std::sync::atomic::AtomicU32; 8],
    /// 溜めている音のチャンネルの並び（`AudioLayout::ALL` の番号。音を作る側が溜める前に書く）
    layout: std::sync::atomic::AtomicU8,
    /// ラウドネスの計測用に、鳴らした音（再生の音量を掛ける前）を写す（`set_loudness_tap`）。等倍の再生のときだけ
    tap_on: AtomicBool,
    /// 写した音（並びの番号と、インターリーブのサンプル）。読む側が `take_tap` で取り出す
    tap: Mutex<(u8, Vec<f32>)>,
    /// 止まっている間の音声スレッドを起こす合図（再生・シーク・終了で鳴らす）
    sig: Mutex<()>,
    cv: Condvar,
}

impl AudioInner {
    /// 合図を鳴らす（値を変えてから呼ぶ）
    fn notify(&self) {
        let _g = self.sig.lock().unwrap();
        self.cv.notify_all();
    }

    /// `cond` が true の間、合図があるまで眠る（念のため 1 秒で見直す）
    fn sleep_while(&self, cond: impl Fn() -> bool) {
        let g = self.sig.lock().unwrap();
        if cond() {
            let _ = self.cv.wait_timeout(g, Duration::from_secs(1));
        }
    }

    /// 音が溜まっていっぱいのとき: 鳴らしている間は少し待つ。止めていれば（溜まった音は減らないので）再生・シークまで眠る
    fn wait_room(&self, g: u64) {
        if self.playing.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(5));
        } else {
            self.sleep_while(|| !self.playing.load(Ordering::Acquire) && self.generation.load(Ordering::Acquire) == g && !self.quit.load(Ordering::Acquire));
        }
    }

    fn rate(&self) -> f64 {
        f64::from_bits(self.rate_bits.load(Ordering::Acquire))
    }

    fn new(project: Arc<Project>, seq_id: &str, sr: u32) -> Self {
        AudioInner {
            sr,
            proxy_audio: AtomicBool::new(true),
            ring: Mutex::new(VecDeque::new()),
            generation: AtomicU64::new(1),
            edit: AtomicU64::new(0),
            edit_done: AtomicU64::new(0),
            playing: Arc::new(AtomicBool::new(false)),
            base: AtomicU64::new(0),
            played: AtomicU64::new(0),
            tick: Default::default(),
            latency: AtomicU64::new(0),
            quit: AtomicBool::new(false),
            project: Mutex::new((project, seq_id.to_string())),
            volume_bits: Arc::new(std::sync::atomic::AtomicU32::new(1.0f32.to_bits())),
            limit_bits: AtomicU64::new(f64::NAN.to_bits()),
            primed: AtomicU64::new(0),
            starved: AtomicU64::new(0),
            render_ns: AtomicU64::new(0),
            rate_bits: AtomicU64::new(1.0f64.to_bits()),
            peak_bits: Default::default(),
            layout: std::sync::atomic::AtomicU8::new(layout_index(AudioLayout::Stereo)),
            tap_on: AtomicBool::new(false),
            tap: Mutex::new((u8::MAX, Vec::new())),
            sig: Mutex::new(()),
            cv: Condvar::new(),
        }
    }

    /// 時刻 `t`（秒）から鳴らし直す（溜めた音を捨てる）。位置と世代は溜めた音と同じ鍵の中で変える
    /// （音声のスレッドが、新しい世代で前の位置から作り始めないように）
    fn seek(&self, t: f64) {
        {
            let mut r = self.ring.lock().unwrap();
            r.clear();
            self.base.store((t.max(0.0) * self.sr as f64) as u64, Ordering::Release);
            self.played.store(0, Ordering::Release);
            self.tick.reset(self.generation.fetch_add(1, Ordering::AcqRel) + 1);
        }
        self.notify();
    }

    /// 等倍の音 `data`（サンプル `at` から）を、鳴る時刻に合わせて溜めた音 `r` の後ろに足し、次に作るサンプルを返す。
    /// 音が間に合わずに無音を鳴らした分だけ `at` は遅れているので、その分は鳴らさずに飛ばす（そのまま足すと、次のシークまで音が
    /// 映像より遅れ続ける）。大きく遅れたら、少し先へ飛んで作り直す
    fn push_at(&self, r: &mut VecDeque<f32>, ch: usize, at: i64, data: &[f32]) -> i64 {
        let n = (data.len() / ch) as i64;
        let want = (self.base.load(Ordering::Acquire) + self.played.load(Ordering::Acquire)) as i64 + (r.len() / ch) as i64;
        let late = want - at;
        if late > self.sr as i64 / 2 {
            return want + self.sr as i64 / 10;
        }
        if late < 0 {
            r.extend(std::iter::repeat_n(0.0, (-late) as usize * ch));
        }
        r.extend(data[late.clamp(0, n) as usize * ch..].iter().copied());
        at + n
    }

    /// 今の時刻（秒）。渡したサンプルの位置そのもの（鳴らし直すときに音がつながるように、シークなどはこれを使う）
    fn position(&self) -> f64 {
        self.pos_samples() / self.sr as f64
    }

    /// 画面に出す、`ago` 秒前の時刻（秒）。`position` をコールバックの間もなめらかに進めたもの（`clock`）
    fn heard_position(&self, ago: f64) -> f64 {
        self.pos_from(self.tick.smooth(self.sr) - ago * self.sr as f64) / self.sr as f64
    }

    fn set_playing(&self, playing: bool) {
        if playing {
            // .ts は激しいシークで壊れることがあるので、再生を始めるときにデコーダー・音声の読み込みを開き直させる
            lemonteavideo_media::fragile::reset();
            self.seek(self.position());
        }
        self.playing.store(playing, Ordering::Release);
        self.notify();
    }

    /// 編集後のプロジェクトに差し替える。等倍で再生中なら溜めた音は捨てない: 音声のスレッドが、溜めた範囲の音が変わるかを確かめ、
    /// 変わらなければそのまま続け、変われば変わる所から新しい音を作って差し替える（`follow_edit`）。
    /// アングルの切り替えなどの編集で音が途切れないように。別のシーケンス・倍速やスローの再生中・ミックスの形
    /// （64-bit float か・チャンネルの並び）が変わったときは今の位置から作り直す
    fn set_project(&self, project: Arc<Project>, seq_id: &str) {
        let keep = {
            let mut p = self.project.lock().unwrap();
            let keep = p.1 == seq_id && preview_format(&p.0, seq_id) == preview_format(&project, seq_id);
            *p = (project, seq_id.to_string());
            keep
        };
        if self.playing.load(Ordering::Acquire) {
            if keep && self.rate() == 1.0 {
                self.edit.fetch_add(1, Ordering::AcqRel);
                self.notify();
            } else {
                self.seek(self.position());
            }
        }
    }

    /// 今の時刻（サンプル）。聞こえたサンプル数（渡したサンプル数から出力の遅れを引く）× 速さだけ base から進む。
    /// シーク・再生の始めのあとは、遅れの分だけ base に留まってから進む
    fn pos_samples(&self) -> f64 {
        self.pos_from(self.played.load(Ordering::Acquire) as f64)
    }

    fn pos_from(&self, played: f64) -> f64 {
        let heard = (played - self.latency.load(Ordering::Acquire) as f64).max(0.0);
        (self.base.load(Ordering::Acquire) as f64 + heard * self.rate()).max(0.0)
    }
}

pub struct TimelineAudio {
    inner: Arc<AudioInner>,
    /// WASAPI 共有モード: ミキサーのこのアプリの音量を少しずつ変える
    glide: Option<crate::volume::Glide>,
    _output: crate::output::Output,
    worker: Option<std::thread::JoinHandle<()>>,
    pub device_name: String,
    /// 実際に鳴らしている方式（排他モードで開けなければ共有モード）
    pub mode: crate::output::OutputMode,
    /// 機器に渡している形式（例: "48 kHz / 32-bit float / 2ch"）
    pub format: String,
    /// 設定どおりに開けなかった理由（ビットパーフェクトで素材の形式で鳴らせないときも）
    pub warning: Option<String>,
    /// 開いたときに望んだ形式（タイムラインのレート、ビットパーフェクトなら素材の形式）。変わったら開き直す（`output_preference`）
    pub preference: crate::output::Preference,
    /// 再生の音量の状態（`set_volume`）
    volume: Mutex<VolumeState>,
}

/// 再生の音量の状態
#[derive(Default)]
struct VolumeState {
    /// 最後に頼んだ音量（倍率）
    asked: Option<f32>,
    /// 出力の側で変えたか（WASAPI 共有モードのミキサーの音量・対応するプラグイン。サンプルには掛けない）
    in_output: bool,
    /// 出力の側の音量を最後に見た・変えた値（外で変えられたかを見分ける）
    seen: Option<f32>,
    /// サンプルにだけ掛けている（`set_sample_volume`。出力の側の音量は見ない・変えない）
    samples_only: bool,
}

/// タイムラインが出力に望む形式: タイムラインのサンプリングレート。ビットパーフェクトのタイムラインなら、
/// 素材の深度・サンプリングレート（そろっていなければタイムラインのレートだけ）で、排他モードではデバイスが受け付ける中で一番近いものにする
pub fn output_preference(project: &Project, seq_id: &str) -> crate::output::Preference {
    use crate::output::{Preference, SourceSample};
    use lemonteavideo_media::pcm_reader::PcmSample;
    let Some(seq) = project.sequence(seq_id) else { return Preference::default() };
    let rate = Some(seq.settings.sample_rate).filter(|&r| r > 0);
    if seq.settings.audio_processing != lemonteavideo_core::AudioProcessing::BitPerfect {
        return Preference { rate, ..Default::default() };
    }
    match lemonteavideo_render::bitperfect::check(project, seq_id) {
        Ok(plan) => {
            let (bits, float) = match plan.sample {
                PcmSample::U8 => (8, false),
                PcmSample::S16 => (16, false),
                PcmSample::S24 => (24, false),
                PcmSample::S32 => (32, false),
                PcmSample::F32 => (32, true),
                PcmSample::F64 => (64, true),
            };
            Preference { rate: Some(plan.rate).filter(|&r| r > 0).or(rate), bit_perfect: true, sample: Some(SourceSample { bits, float }) }
        }
        Err(_) => Preference { rate, bit_perfect: true, sample: None },
    }
}

impl TimelineAudio {
    /// 音声デバイスがなければ None（映像は壁時計で再生する）。出力の方式・デバイスは設定ファイルのもの（`OutputSettings::load`）
    pub fn new(project: Arc<Project>, seq_id: &str) -> Option<Self> {
        Self::with_output(project, seq_id, &crate::output::OutputSettings::load())
    }

    /// 出力の方式・デバイスを指定して開く。排他モードではタイムラインのサンプリングレート（ビットパーフェクトなら素材の形式）で開こうとする
    pub fn with_output(project: Arc<Project>, seq_id: &str, settings: &crate::output::OutputSettings) -> Option<Self> {
        let preferred = output_preference(&project, seq_id);
        // コールバックを作るときに出来た共有の状態（共有モードに戻すとき作り直すので、最後のもの）
        let slot: Mutex<Option<Arc<AudioInner>>> = Mutex::new(None);
        let make = |sr: u32, channels: usize| -> crate::output::Callback {
            let inner = Arc::new(AudioInner::new(project.clone(), seq_id, sr));
            *slot.lock().unwrap() = Some(inner.clone());
            Box::new(callback(inner, sr, channels))
        };
        let output = crate::output::open(settings, &preferred, &make)?;
        let inner = slot.lock().unwrap().take()?;
        inner.latency.store(output.latency_frames() as u64, Ordering::Release);
        let w = inner.clone();
        let worker = std::thread::spawn(move || producer(w));
        let glide = output.mixer_volume().map(|m| crate::volume::Glide::new(m, inner.volume_bits.clone(), inner.playing.clone()));
        Some(TimelineAudio {
            inner,
            glide,
            device_name: output.device_name.clone(),
            mode: output.mode,
            format: output.format.clone(),
            warning: output.warning.clone(),
            preference: preferred,
            volume: Mutex::new(VolumeState::default()),
            _output: output,
            worker: Some(worker),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.inner.sr
    }

    /// 現在のタイムライン時刻（秒）。出力の遅れを引いた、いま聞こえている音の時刻（映像はこれに合わせる）
    pub fn position(&self) -> f64 {
        self.position_ago(0.0)
    }

    /// `ago` 秒前の `position`（機器で押した時刻など）。再生を始めた所・シークした所より前にはならない
    pub fn position_ago(&self, ago: f64) -> f64 {
        self.refresh_latency();
        self.inner.heard_position(ago)
    }

    /// 出力の遅れ（秒）
    pub fn latency_secs(&self) -> f64 {
        self.refresh_latency();
        self.inner.latency.load(Ordering::Acquire) as f64 / self.inner.sr as f64
    }

    /// 出力の遅れを読み直す（途中で変わる出力もあるので、時刻を読むたびに）
    fn refresh_latency(&self) {
        self.inner.latency.store(self._output.latency_frames() as u64, Ordering::Release);
    }

    /// 再生の速さを変える（1 = 等倍、2 = 2 倍速、0.5 = スロー、負 = 巻き戻し）。今の位置から作り直す
    pub fn set_rate(&self, rate: f64) {
        self.refresh_latency();
        let pos = self.inner.position();
        // 速さに比例した大きさの作業領域を取るので、極端な値は収める（画面で選べるのは 0.5〜8 倍）
        let rate = if rate.is_finite() { rate.abs().clamp(0.05, 16.0).copysign(rate) } else { 1.0 };
        self.inner.rate_bits.store(rate.to_bits(), Ordering::Release);
        self.seek(pos);
    }

    pub fn rate(&self) -> f64 {
        self.inner.rate()
    }

    pub fn seek(&self, t: f64) {
        self.inner.seek(t);
    }

    pub fn set_playing(&self, playing: bool) {
        self.inner.set_playing(playing);
    }

    /// 出力の機器が使えなくなったか（`output::Output::lost`。開き直すまで鳴らず、時計も止まる）
    pub fn device_lost(&self) -> bool {
        self._output.lost()
    }

    /// 再生中に音が間に合わずに無音で埋めたサンプル数（累計。シーク直後の溜め直しの分も含む）
    pub fn starved_samples(&self) -> u64 {
        self.inner.starved.load(Ordering::Relaxed)
    }

    /// 音を作るのにかかった時間の累計（秒）
    pub fn render_secs(&self) -> f64 {
        self.inner.render_ns.load(Ordering::Relaxed) as f64 / 1e9
    }

    /// 前に呼んでから鳴らした音のチャンネルごとのトゥルーピーク（振幅。1.0 = 0 dBTP。オーバーサンプリングしてサンプルの間の山まで。再生の音量を掛ける前なので、書き出しと同じ大きさ）。
    /// 長さは今のチャンネルの数（`layout`）。読むと 0 に戻る
    pub fn take_peaks(&self) -> Vec<f32> {
        let n = self.layout().channels();
        self.inner.peak_bits[..n].iter().map(|a| f32::from_bits(a.swap(0, Ordering::Relaxed))).collect()
    }

    /// ラウドネスの計測用に、鳴らした音を写すかどうか。オフにすると写した分も捨てる
    pub fn set_loudness_tap(&self, on: bool) {
        if self.inner.tap_on.swap(on, Ordering::AcqRel) != on && !on {
            self.inner.tap.lock().unwrap().1 = Vec::new();
        }
    }

    /// 写した音を取り出す（並びと、インターリーブのサンプル。再生の音量を掛ける前 = 書き出しと同じ大きさ。等倍の再生の分だけ）
    pub fn take_tap(&self) -> (AudioLayout, Vec<f32>) {
        let mut t = self.inner.tap.lock().unwrap();
        let l = AudioLayout::ALL[t.0 as usize % AudioLayout::ALL.len()];
        (l, std::mem::take(&mut t.1))
    }

    /// 鳴らしている音のチャンネルの並び（タイムラインの設定。ビットパーフェクトはステレオ）
    pub fn layout(&self) -> AudioLayout {
        AudioLayout::ALL[self.inner.layout.load(Ordering::Acquire) as usize % AudioLayout::ALL.len()]
    }

    /// 音をプロキシから読むか（プロキシのない素材は元素材から）。変わったら今の位置から読み直す
    pub fn set_proxy_audio(&self, on: bool) {
        if self.inner.proxy_audio.swap(on, Ordering::AcqRel) != on {
            self.refresh_latency();
            self.seek(self.inner.position());
        }
    }

    /// 音をプロキシから読んでいるか
    pub fn proxy_audio(&self) -> bool {
        self.inner.proxy_audio.load(Ordering::Acquire)
    }

    /// 再生の音量（書き出しには影響しない。1.0 = そのまま）。出力の側で変えられれば (WASAPI 共有モードは Windows の音量ミキサーの
    /// このアプリの音量、音量に対応するプラグイン) そこで変えてサンプルはそのまま、変えられなければサンプルに掛ける。同じ値なら何もしない
    pub fn set_volume(&self, v: f32) {
        let mut st = self.volume.lock().unwrap();
        if st.asked == Some(v) && !st.samples_only {
            return;
        }
        st.samples_only = false;
        st.asked = Some(v);
        // 出力の側がもうその音量なら送らない (ミキサーで変えた値に合わせたとき。dB との行き来の誤差で値をずらさない)
        if st.in_output && st.seen.is_some_and(|s| (s - v.clamp(0.0, 1.0)).abs() < 1e-4) {
            return;
        }
        if let Some(g) = &self.glide {
            // サンプルに掛ける分も `Glide` が決める
            st.in_output = g.set(v);
            if !st.in_output {
                self.inner.volume_bits.store(v.to_bits(), Ordering::Relaxed);
            }
            st.seen = st.in_output.then(|| v.clamp(0.0, 1.0));
            return;
        }
        st.in_output = self._output.set_volume(v);
        if st.in_output {
            st.seen = Some(v.clamp(0.0, 1.0));
        }
        self.inner.volume_bits.store(if st.in_output { 1.0f32 } else { v }.to_bits(), Ordering::Relaxed);
    }

    /// サンプルにだけ音量を掛ける（出力の側の音量は変えない。自己テストの無音用: Windows はアプリの音量を覚えているので、ミキサーの音量を 0 にしない）
    pub fn set_sample_volume(&self, v: f32) {
        let mut st = self.volume.lock().unwrap();
        st.samples_only = true;
        st.in_output = false;
        if let Some(g) = &self.glide {
            g.cancel();
        }
        self.inner.volume_bits.store(v.to_bits(), Ordering::Relaxed);
    }

    /// 再生の音量を出力の側で持っているか（WASAPI 共有モードのミキサーの音量・対応するプラグイン）
    pub fn volume_in_output(&self) -> bool {
        let st = self.volume.lock().unwrap();
        if st.samples_only {
            false
        } else if st.asked.is_some() {
            st.in_output
        } else {
            self._output.volume().is_some()
        }
    }

    /// 出力の側の音量（倍率）が、最後に見た・変えた値から外で変えられていれば、その値（音量ミキサーで変えたときなど）。
    /// 開いて初めて呼んだときも返す（ミキサーの音量に音量のバーを合わせる）。出力の側で音量を持たなければいつも None
    pub fn output_volume_changed(&self) -> Option<f32> {
        let mut st = self.volume.lock().unwrap();
        if st.samples_only || (st.asked.is_some() && !st.in_output) {
            return None;
        }
        let cur = match &self.glide {
            Some(g) => g.changed(st.seen.is_none())?,
            None => {
                let cur = self._output.volume()?;
                if st.seen.is_some_and(|s| (s - cur).abs() < 1e-4) {
                    return None;
                }
                self.inner.volume_bits.store(1.0f32.to_bits(), Ordering::Relaxed);
                cur
            }
        };
        st.seen = Some(cur);
        // 次の set_volume で同じ値を出力に送り直さない
        st.asked = Some(cur);
        st.in_output = true;
        Some(cur)
    }

    /// 試験用: (サンプルに掛けている音量, 出力の側の音量)
    #[cfg(test)]
    pub(crate) fn test_volumes(&self) -> (f32, Option<f32>) {
        (f32::from_bits(self.inner.volume_bits.load(Ordering::Relaxed)), self._output.volume())
    }

    /// 試験用: 出力の側の音量を外から変える（ミキサーで変えたのと同じ）
    #[cfg(test)]
    pub(crate) fn test_set_output_volume(&self, g: f32) -> bool {
        self._output.set_volume(g)
    }

    /// 最後（再生の音量の後）のリミッターのピーク（dBFS）。None なら掛けない（0 dBFS で切るだけ）
    pub fn set_output_limit(&self, peak_db: Option<f64>) {
        self.inner.limit_bits.store(peak_db.unwrap_or(f64::NAN).to_bits(), Ordering::Relaxed);
    }

    /// 編集後のプロジェクトに差し替える。等倍で再生中は音を途切れさせない（変わらない所はそのまま、変わる所は短いクロスフェードでつなぐ）。
    /// 別のシーケンス・倍速やスローの再生中は今の位置から作り直す
    pub fn set_project(&self, project: Arc<Project>, seq_id: &str) {
        self.inner.set_project(project, seq_id);
    }
}

impl Drop for TimelineAudio {
    fn drop(&mut self) {
        self.inner.quit.store(true, Ordering::Release);
        self.inner.generation.fetch_add(1, Ordering::AcqRel);
        self.inner.notify();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}


/// 機器へ音を渡すコールバック（`data` は機器のチャンネル数のインターリーブ）
fn callback(cb: Arc<AudioInner>, sr: u32, channels: usize) -> impl FnMut(&mut [f32]) + Send + 'static {
    // 最後のリミッター（オフなら None）と、作り直す目安（値が変わったとき・シーク・再生の切り替えで続いていない音になる）
    let mut limiter: Option<lemonteavideo_render::limiter::Limiter> = None;
    let mut lim_bits = f64::NAN.to_bits();
    let mut lim_gen = 0u64;
    let mut out: Vec<f32> = Vec::new();
    let mut raw: Vec<f32> = Vec::new();
    // メーター用: 再生の音量を掛ける前の音（足りない所は無音）と、トゥルーピークの計測（チャンネルの数が変わったら作り直す。シークで続いていない音になったら最初から）
    let mut pre: Vec<f32> = Vec::new();
    let mut tp: Option<lemonteavideo_render::loudness::TruePeakMeter> = None;
    let mut tp_gen = 0u64;
    // 機器への振り分け（タイムラインの並びが変わったら作り直す）
    let mut route: (u8, Vec<f32>) = (u8::MAX, Vec::new());
    // 最初の音を待っている世代と、待ったサンプル数
    let mut hold = (0u64, 0usize);
    // 再生の音量（段で変えるとぷつぷつするので、なだらかに）
    let mut ramp = crate::volume::Ramp::new(sr);
    move |data: &mut [f32]| {
        if !cb.playing.load(Ordering::Acquire) {
            ramp.reset();
            data.iter_mut().for_each(|v| *v = 0.0);
            return;
        }
        let vol = f32::from_bits(cb.volume_bits.load(Ordering::Relaxed));
        let frames = data.len() / channels;
        let li = cb.layout.load(Ordering::Acquire);
        let layout = AudioLayout::ALL[li as usize % AudioLayout::ALL.len()];
        let ch = layout.channels();
        if route.0 != li {
            route = (li, route_matrix(layout, channels));
        }
        let tapping = cb.tap_on.load(Ordering::Relaxed) && cb.rate() == 1.0;
        let mut ring = cb.ring.lock().unwrap();
        let g = cb.generation.load(Ordering::Acquire);
        // 再生の始め・シークのあと、最初の音が出来るまでは時計も止めて待つ（進めると、頭の音が欠ける）。長くは待たない
        if cb.primed.load(Ordering::Acquire) != g {
            if hold.0 != g {
                hold = (g, 0);
            }
            if hold.1 < sr as usize * 3 / 10 {
                hold.1 += frames;
                drop(ring);
                data.fill(0.0);
                return;
            }
        }
        let mut got = 0;
        let mut peak = [0.0f32; 8];
        out.clear();
        raw.clear();
        pre.clear();
        for _ in 0..frames {
            let vol = ramp.next(vol);
            if ring.len() >= ch {
                got += 1;
                for _ in 0..ch {
                    let v = ring.pop_front().unwrap_or(0.0);
                    pre.push(v);
                    out.push(v * vol);
                    if tapping {
                        raw.push(v);
                    }
                }
            } else {
                out.extend(std::iter::repeat_n(0.0, ch));
                pre.extend(std::iter::repeat_n(0.0, ch));
            }
        }
        // 音が足りなくても時計は進める（映像が止まらないように）。足りなかった分は、音声のスレッドが飛ばして追いつく（`push_at`）
        cb.starved.fetch_add((frames - got) as u64, Ordering::Relaxed);
        cb.tick.mark(g, cb.played.load(Ordering::Acquire) + frames as u64, frames as u64, sr);
        cb.played.fetch_add(frames as u64, Ordering::AcqRel);
        drop(ring);
        // メーターはトゥルーピーク（サンプルの間の山まで。書き出しと同じ大きさ = 再生の音量の前）
        if tp.as_ref().is_none_or(|t| t.channels() != ch) {
            tp = lemonteavideo_render::loudness::TruePeakMeter::new(ch, sr);
        }
        if let Some(t) = tp.as_mut() {
            if g != tp_gen {
                t.reset();
                tp_gen = g;
            }
            t.push(&pre, &mut peak[..ch]);
        }
        // 読む側が止まっていても溜めすぎない (30 秒分まで。超えたら古い分を捨てる)。取れなければこの分は写さない
        if !raw.is_empty() {
            if let Ok(mut t) = cb.tap.try_lock() {
                if t.0 != li {
                    *t = (li, Vec::new());
                }
                let cap = sr as usize * ch * 30;
                if t.1.len() + raw.len() > cap {
                    let drop_n = (t.1.len() + raw.len() - cap).min(t.1.len()) / ch * ch;
                    t.1.drain(..drop_n);
                }
                t.1.extend_from_slice(&raw);
            }
        }
        let lb = cb.limit_bits.load(Ordering::Relaxed);
        if lb != lim_bits || limiter.as_ref().is_some_and(|l| l.channels() != ch) {
            lim_bits = lb;
            let db = f64::from_bits(lb);
            limiter = db.is_finite().then(|| lemonteavideo_render::limiter::Limiter::with_channels(db, sr, 0, ch));
        }
        if let Some(lim) = limiter.as_mut() {
            if g != lim_gen {
                lim.reset();
            }
            lim.process_in_place(&mut out);
        }
        lim_gen = g;
        // 機器のチャンネルへ（行列: 機器のチャンネル × タイムラインのチャンネル）
        for (frame, x) in data.chunks_mut(channels).zip(out.chunks_exact(ch)) {
            for (d, o) in frame.iter_mut().enumerate() {
                let row = &route.1[d * ch..(d + 1) * ch];
                let mut v = 0.0;
                for (k, xi) in row.iter().zip(x) {
                    v += k * xi;
                }
                *o = crate::output::safe(v);
            }
        }
        for (a, p) in cb.peak_bits.iter().zip(peak) {
            if p.is_finite() {
                a.fetch_max(p.to_bits(), Ordering::Relaxed);
            }
        }
    }
}

fn producer(inner: Arc<AudioInner>) {
    // 音声は遅れに弱いので前面の候補に（LP E コアなどに載らないように。載せ分けをするときだけ）
    lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Foreground);
    let sr = inner.sr;
    // 0.5 秒先まで（× チャンネル数）。重い場面（8K の素材を読む・クロスフェードで同時に読む素材が増える）でも途切れないように
    let half = sr as usize / 2;
    let mut mixer: Option<(Mixer, Arc<Project>, String, bool)> = None;
    let mut buf = Vec::new();
    loop {
        if inner.quit.load(Ordering::Acquire) {
            return;
        }
        if !inner.playing.load(Ordering::Acquire) {
            // 止まっている間は、再生・シークの合図まで眠る
            inner.sleep_while(|| !inner.playing.load(Ordering::Acquire) && !inner.quit.load(Ordering::Acquire));
            continue;
        }
        let g = inner.generation.load(Ordering::Acquire);
        // 編集の回数はプロジェクトより先に読む（このあとの編集は下で `follow_edit` がつなぐ）
        let mut e = inner.edit.load(Ordering::Acquire);
        let (project, seq_id) = inner.project.lock().unwrap().clone();
        let proxy = inner.proxy_audio.load(Ordering::Acquire);
        match &mut mixer {
            Some((m, p, s, px)) if *s == seq_id && *px == proxy => {
                if !Arc::ptr_eq(p, &project) {
                    m.set_project(project.clone());
                    *p = project.clone();
                }
            }
            _ => mixer = Some((Mixer::new(project.clone(), &seq_id, sr, proxy).with_preview_limiter(), project.clone(), seq_id.clone(), proxy)),
        }
        let (m, cur, _, _) = mixer.as_mut().unwrap();
        let ch = m.channels();
        let max_buf = half * ch;
        // 溜める前に並びを知らせる（並びが変わるのは編集のときで、そのときは溜めた音を捨てて作り直している）
        inner.layout.store(layout_index(m.layout()), Ordering::Release);
        let rate = inner.rate();
        if rate != 1.0 {
            produce_rate(&inner, m, g, rate, max_buf);
            continue;
        }
        let mut pos = {
            let _r = inner.ring.lock().unwrap();
            (inner.base.load(Ordering::Acquire) + inner.played.load(Ordering::Acquire)) as i64
        };
        inner.edit_done.store(e, Ordering::Release);
        while inner.generation.load(Ordering::Acquire) == g && !inner.quit.load(Ordering::Acquire) {
            // 再生中の編集: 溜めた音を捨てずにつなぐ（並びが変わったときは今の位置から作り直しになる）
            let e2 = inner.edit.load(Ordering::Acquire);
            if e2 != e {
                e = e2;
                let project = inner.project.lock().unwrap().0.clone();
                if !Arc::ptr_eq(cur, &project) {
                    *cur = project.clone();
                    follow_edit(&inner, m, project, g, &mut pos);
                }
                inner.edit_done.store(e, Ordering::Release);
                if m.channels() != ch {
                    // チャンネルの数が変わった: 溜める大きさから決め直す
                    break;
                }
                continue;
            }
            if inner.ring.lock().unwrap().len() >= max_buf {
                inner.wait_room(g);
                continue;
            }
            const N: usize = 1024;
            buf.clear();
            buf.resize(N * ch, 0.0);
            let t0 = Instant::now();
            if m.render(pos, N, &mut buf).is_err() {
                buf.iter_mut().for_each(|v| *v = 0.0);
            }
            inner.render_ns.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
            let mut r = inner.ring.lock().unwrap();
            if inner.generation.load(Ordering::Acquire) != g {
                break;
            }
            pos = inner.push_at(&mut r, ch, pos, &buf);
            inner.primed.store(g, Ordering::Release);
        }
    }
}

/// クロスフェードの長さ（秒）。再生中の編集で、鳴らしている途中の音が変わるときに、溜めた音から新しい音へつなぐ
const EDIT_XFADE_SECS: f64 = 0.01;

/// 再生中の編集（`AudioInner::set_project`）をつなぐ。`pos` は溜めた音の終わり（次に作るサンプル）で、溜めた音は
/// 今鳴らしている所 〜 `pos`。
/// - その範囲の音が新しいプロジェクトでも同じ（`set_project_from`。アングルを切り替えても音はミックスのままなど）: 何もしない。
///   溜めた音をそのまま鳴らし、`pos` から新しいプロジェクトで作り続ける（音は 1 サンプルも変わらない）
/// - 変わる: 変わる所の手前の区切り（`resume_point`。前と同じ区切り・リミッターの状態）から新しい音を作り、まだ鳴らしていない
///   溜めた音を頭から順に上書きする（`Splice`）。溜めた量は減らさない（終わりまで作り直す）。作っている間も溜めた音が鳴るので途切れない。
///   鳴らしている途中の音が変わるときだけ `EDIT_XFADE_SECS` のクロスフェードを掛ける
/// - ミックスの形が変わった（ふつうは `set_project` がシークしている）: 溜めた音を捨て、鳴らしている所から新しい形で作る
fn follow_edit(inner: &AudioInner, m: &mut Mixer, project: Arc<Project>, g: u64, pos: &mut i64) {
    let ch = m.channels();
    let from = *pos - (inner.ring.lock().unwrap().len() / ch) as i64;
    let change = match m.set_project_from(project, from, *pos) {
        EditChange::Same => return,
        EditChange::Rebuilt => {
            let mut r = inner.ring.lock().unwrap();
            if inner.generation.load(Ordering::Acquire) == g {
                *pos -= (r.len() / ch) as i64;
                r.clear();
                inner.layout.store(layout_index(m.layout()), Ordering::Release);
            }
            return;
        }
        EditChange::From(s) => s,
    };
    const N: usize = 1024;
    let mut sp = Splice { old_end: *pos, xfade: ((inner.sr as f64 * EDIT_XFADE_SECS) as i64).max(1), first: None, fade: None };
    let start = m.resume_point(change, from);
    let mut fpos = start;
    // 差し替える前に作った分（`start` から）。鳴らしている所より 2 区切り先まで出来たら、まとめて書いてからは 1 区切りずつ書く
    let mut fresh: Vec<f32> = Vec::new();
    let mut spliced = false;
    let mut buf = vec![0.0f32; N * ch];
    while inner.generation.load(Ordering::Acquire) == g && !inner.quit.load(Ordering::Acquire) {
        buf.iter_mut().for_each(|v| *v = 0.0);
        let t0 = Instant::now();
        if m.render(fpos, N, &mut buf).is_err() {
            buf.iter_mut().for_each(|v| *v = 0.0);
        }
        inner.render_ns.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        if !spliced {
            fresh.extend_from_slice(&buf);
        }
        let at = fpos;
        fpos += N as i64;
        let mut r = inner.ring.lock().unwrap();
        if inner.generation.load(Ordering::Acquire) != g {
            return;
        }
        let c = *pos - (r.len() / ch) as i64;
        if !spliced {
            if fpos < c + 2 * N as i64 && !r.is_empty() {
                continue;
            }
            sp.write(&mut r, ch, c, pos, start, &fresh);
            spliced = true;
        } else {
            sp.write(&mut r, ch, c, pos, at, &buf);
        }
        if fpos >= sp.old_end {
            return;
        }
        // 作り直すのが鳴らすのに追いつかれそう（実際の時間より遅いとき）: まだ前の音の残りを鳴らすと新しい音のあとに前の音が
        // 戻ってしまうので、残りは捨てる（溜めた量は減る）
        if fpos - c < N as i64 {
            r.truncate((fpos - c).max(0) as usize * ch);
            *pos = fpos;
            return;
        }
    }
}

/// 再生中の編集で作り直した音を、溜めた音に書く（`follow_edit`）
struct Splice {
    /// 作り直す前の溜めた音の終わり（これより前には前の音がある）
    old_end: i64,
    xfade: i64,
    /// 最初に書いたサンプル（鳴らしている所の次）
    first: Option<i64>,
    /// 前の音と違う最初のサンプルと、そこからのクロスフェードの長さ（違いが書き始めより後ろなら 0 = そこまで新しい音と同じなので要らない）
    fade: Option<(i64, i64)>,
}

impl Splice {
    /// `data`（サンプル `at` から）を溜めた音（鳴らしている所 `c` 〜 `end`）に書く。`c` より前は鳴らしたので捨て、`end` より後ろは足す。
    /// 前の音と同じ値のサンプルはそのまま（ビットパーフェクトのタイムラインも、変わらない所は 1 ビットも変えない）
    fn write(&mut self, r: &mut VecDeque<f32>, ch: usize, c: i64, end: &mut i64, at: i64, data: &[f32]) {
        let frames = (data.len() / ch) as i64;
        for s in at.max(c)..at + frames {
            let d = &data[(s - at) as usize * ch..][..ch];
            let first = *self.first.get_or_insert(s);
            if s >= *end {
                r.extend(d.iter().copied());
                *end += 1;
                continue;
            }
            let i = (s - c) as usize * ch;
            if self.fade.is_none() && (0..ch).any(|k| r[i + k] != d[k]) {
                // 書き始めから違う = 鳴らした前の音の続きが変わる: クロスフェード（前の音のある所まで）
                let len = if s == first { self.xfade.min(self.old_end - s) } else { 0 };
                self.fade = Some((s, len));
            }
            let a = match self.fade {
                Some((f0, len)) if s - f0 < len => Some(((s - f0) as f32 + 0.5) / len as f32),
                _ => None,
            };
            for (k, n) in d.iter().enumerate() {
                let o = r[i + k];
                r[i + k] = match a {
                    Some(a) if o != *n => o + (*n - o) * a,
                    _ => *n,
                };
            }
        }
    }
}

fn layout_index(l: AudioLayout) -> u8 {
    AudioLayout::ALL.iter().position(|x| *x == l).unwrap_or(1) as u8
}

/// 機器（`device_channels` チャンネル。その数の標準の並びとみなす: 1 = モノラル、4 = クアッド、6 = 5.1、8 = 7.1、ほかは 1・2ch 目が L / R）
/// へ出す行列（機器のチャンネル × タイムラインのチャンネル、行ごと）。
/// 機器にタイムラインのスピーカーが全部あればそのまま振り分け、なければステレオに混ぜる（C・サラウンドは -3 dB、
/// 後ろの中央は -6 dB、LFE は捨てる。行の和が 1 を超えるときは全体を下げる）。モノラルの機器には左右の平均
pub fn route_matrix(layout: AudioLayout, device_channels: usize) -> Vec<f32> {
    let names = layout.channel_names();
    let ch = names.len();
    let dc = device_channels.max(1);
    let dev: &[&str] = match dc {
        1 => &["C"],
        4 => &["L", "R", "Lb", "Rb"],
        6 => &["L", "R", "C", "LFE", "Lb", "Rb"],
        8 => &["L", "R", "C", "LFE", "Lb", "Rb", "Ls", "Rs"],
        _ => &["L", "R"],
    };
    let mut m = vec![0.0f32; dc * ch];
    if names.iter().all(|n| dev.contains(n)) {
        for (c, n) in names.iter().enumerate() {
            let d = dev.iter().position(|x| x == n).unwrap();
            m[d * ch + c] = 1.0;
        }
        return m;
    }
    // ステレオに混ぜる
    const K: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let mut lr = vec![[0.0f32; 2]; ch];
    for (c, n) in names.iter().enumerate() {
        lr[c] = match *n {
            "L" => [1.0, 0.0],
            "R" => [0.0, 1.0],
            // モノラルのタイムラインは左右とも同じ大きさ
            "C" if ch == 1 => [1.0, 1.0],
            "C" => [K, K],
            "Lb" | "Ls" => [K, 0.0],
            "Rb" | "Rs" => [0.0, K],
            "Cb" => [0.5, 0.5],
            _ => [0.0, 0.0],
        };
    }
    let sum = (0..2).map(|o| lr.iter().map(|x| x[o]).sum::<f32>()).fold(0.0f32, f32::max);
    let norm = if sum > 1.0 { 1.0 / sum } else { 1.0 };
    if dc == 1 {
        for c in 0..ch {
            m[c] = (lr[c][0] + lr[c][1]) * 0.5 * norm;
        }
    } else {
        for c in 0..ch {
            m[c] = lr[c][0] * norm;
            m[ch + c] = lr[c][1] * norm;
        }
    }
    m
}

/// 等倍以外の速さで音を作る（generation が変わるまで）。
///
/// 元の音を区切り（前向きは 2048 サンプル、巻き戻しは 0.2 秒 × 速さ）ずつ前向きに作り、
/// 速さの間隔で拾って（直線補間）鳴らす。巻き戻しは区切りを後ろから順に、中を逆向きに拾う。
fn produce_rate(inner: &AudioInner, m: &mut Mixer, g: u64, rate: f64, max_buf: usize) {
    let chunk = if rate > 0.0 { 2048usize.max((rate * 1024.0) as usize) } else { ((inner.sr as f64 * 0.2 * -rate) as usize).max(256) };
    let start = || inner.base.load(Ordering::Acquire) as f64 + inner.played.load(Ordering::Acquire) as f64 * rate;
    let mut src = {
        let _r = inner.ring.lock().unwrap();
        start().max(0.0)
    };
    let ch = m.channels();
    let mut seg = vec![0.0f32; chunk * ch];
    let mut out: Vec<f32> = Vec::new();
    while inner.generation.load(Ordering::Acquire) == g && !inner.quit.load(Ordering::Acquire) {
        if inner.ring.lock().unwrap().len() >= max_buf {
            inner.wait_room(g);
            continue;
        }
        out.clear();
        // この区切りの頭の時刻（先頭まで戻った後の無音なら None）
        let mut from = Some(src);
        let lo = if rate > 0.0 { src.floor() as i64 } else { src.ceil() as i64 - chunk as i64 };
        if rate < 0.0 && src <= 0.0 {
            // 先頭まで戻った: 無音（UI 側で止める）
            from = None;
            out.resize(1024 * ch, 0.0);
        } else {
            seg.iter_mut().for_each(|v| *v = 0.0);
            let t0 = Instant::now();
            if m.render(lo, chunk, &mut seg).is_err() {
                seg.iter_mut().for_each(|v| *v = 0.0);
            }
            inner.render_ns.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
            let end = (lo + chunk as i64) as f64;
            let mut x = src;
            while (rate > 0.0 && x < end) || (rate < 0.0 && x > lo as f64 && x > 0.0) {
                let f = x - lo as f64;
                let i0 = (f.floor() as usize).min(chunk - 1);
                let i1 = (i0 + 1).min(chunk - 1);
                let fr = (f - f.floor()) as f32;
                for c in 0..ch {
                    out.push(seg[i0 * ch + c] * (1.0 - fr) + seg[i1 * ch + c] * fr);
                }
                x += rate;
            }
            src = x;
        }
        let mut r = inner.ring.lock().unwrap();
        if inner.generation.load(Ordering::Acquire) != g {
            return;
        }
        // 間に合わずに無音を鳴らした分は飛ばす（`AudioInner::push_at` と同じ）
        let late = from.map_or(0, |f| ((start() + (r.len() / ch) as f64 * rate - f) / rate).round().max(0.0) as usize);
        r.extend(out.iter().skip(late.saturating_mul(ch)).copied());
        inner.primed.store(g, Ordering::Release);
        if late > inner.sr as usize / 2 {
            src = (start() + (inner.sr / 10) as f64 * rate).max(0.0);
        }
    }
}

// ---------------------------------------------------------------------------
// 映像
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct PreviewFrame {
    /// どの時刻のフレームか
    pub t: f64,
    /// どのプロジェクトの版から作ったか
    pub revision: u64,
    pub w: u32,
    pub h: u32,
    /// CPU で合成したとき: RGBA8（プリマルチプライド）。GPU で合成したときは、読み戻しを頼んだとき（スコープ。`set_readback`）だけ入る（ほかは空）
    pub rgba: Arc<Vec<u8>>,
    /// GPU で合成したときの、スコープ用に間引いて読み戻した絵: (幅, 高さ, RGBA8)。頼んでいなければ None
    pub scope: Option<Arc<(u32, u32, Vec<u8>)>>,
    /// GPU で合成したとき: GPU の上の画像（RGBA8、プリマルチプライド。画面にそのまま貼る）。
    /// 持っている間は次の合成に使われない
    pub gpu: Option<Arc<OutImage>>,
    /// このフレームの合成にプロキシで読んだ素材が含まれるか (元素材が見つからずプロキシで代わりに読んだものも含む)
    pub proxy: bool,
    /// 合成した通し番号 (同じ時刻・版でも、表示だけの設定 (色補正のバイパスなど) を変えて作り直したら変わる)
    pub serial: u64,
}

struct Request {
    project: Arc<Project>,
    revision: u64,
    seq_id: String,
    t: f64,
    w: u32,
    h: u32,
    use_proxy: bool,
    /// 前向きに再生中（間に合わなければ遅れたフレームを出す）
    live: bool,
}

struct PreviewShared {
    req: Mutex<Option<Request>>,
    cv: Condvar,
    out: Mutex<Option<PreviewFrame>>,
    error: Mutex<Option<String>>,
    quit: AtomicBool,
    /// 1 フレームの合成にかかった時間（秒）
    last_ms: Mutex<f64>,
    /// フレームが出来たときに呼ぶ（画面の描き直し）
    waker: Mutex<Option<crate::Waker>>,
    /// GPU で合成するときの装置と、渡し直した回数（失敗したあとに渡し直すとまた試す）
    gpu: Mutex<(Option<Gpu>, u64)>,
    /// GPU での合成に失敗した理由（CPU で合成している）
    gpu_error: Mutex<Option<String>>,
    /// 最後のフレームを GPU で合成したか
    used_gpu: AtomicBool,
    /// GPU で合成したフレームも本体のメモリへ読み戻す（スコープが見えている間）
    readback: AtomicBool,
    /// 合成した通し番号
    serial: std::sync::atomic::AtomicU64,
    /// 色補正の表示だけの設定（バイパス・キーの表示・分割表示）
    view: Mutex<lemonteavideo_core::grade::GradeView>,
}

/// 合成エンジンを別スレッドで動かすプレビュー
pub struct PreviewRenderer {
    shared: Arc<PreviewShared>,
    worker: Option<std::thread::JoinHandle<()>>,
    /// 最後に要求した内容（同じ要求を繰り返さない）
    last_req: Option<(u64, String, f64, u32, u32, bool)>,
    /// 最後に渡した GPU の装置があるか（同じ設定を渡し直さない）
    gpu_set: Option<bool>,
    /// 前向きに再生中か
    live: bool,
}

impl Default for PreviewRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl PreviewRenderer {
    pub fn new() -> Self {
        let shared = Arc::new(PreviewShared {
            req: Mutex::new(None),
            cv: Condvar::new(),
            out: Mutex::new(None),
            error: Mutex::new(None),
            quit: AtomicBool::new(false),
            last_ms: Mutex::new(0.0),
            waker: Mutex::new(None),
            gpu: Mutex::new((None, 0)),
            gpu_error: Mutex::new(None),
            used_gpu: AtomicBool::new(false),
            readback: AtomicBool::new(false),
            serial: std::sync::atomic::AtomicU64::new(1),
            view: Mutex::new(Default::default()),
        });
        let s = shared.clone();
        let worker = std::thread::spawn(move || preview_worker(s));
        PreviewRenderer { shared, worker: Some(worker), last_req: None, gpu_set: None, live: false }
    }

    /// 前向きに再生中か。再生中は、デコードが間に合わなければ、待たずに遅れたフレームを出す（`cursor::with_live`）。
    /// 止めたときは、今の位置のフレームを作り直す
    pub fn set_live(&mut self, on: bool) {
        if self.live && !on {
            self.last_req = None;
        }
        self.live = on;
    }

    /// GPU で合成するときの装置を渡す（None なら CPU で合成する）。前と同じ設定（有無）なら何もしない。
    /// 変えたときは、今の位置のフレームを作り直す
    pub fn set_gpu(&mut self, gpu: Option<&Gpu>) {
        if self.gpu_set == Some(gpu.is_some()) {
            return;
        }
        self.gpu_set = Some(gpu.is_some());
        {
            let mut g = self.shared.gpu.lock().unwrap();
            g.0 = gpu.cloned();
            g.1 += 1;
        }
        *self.shared.gpu_error.lock().unwrap() = None;
        self.last_req = None;
    }

    /// フレーム `f` の全部の画素（RGBA8、プリマルチプライド）。GPU で合成したものは、ここで読み戻す（ボタンを押したときなど、
    /// 1 コマだけ要るとき）
    pub fn pixels(&self, f: &PreviewFrame) -> Option<Arc<Vec<u8>>> {
        if !f.rgba.is_empty() {
            return Some(f.rgba.clone());
        }
        let gpu = self.shared.gpu.lock().unwrap().0.clone()?;
        f.gpu.as_ref()?.read(&gpu).ok().map(Arc::new)
    }

    /// GPU で合成したフレームも、間引いて本体のメモリへ読み戻すか（スコープ用）。オンにしたときは今の位置のフレームを作り直す
    pub fn set_readback(&mut self, on: bool) {
        if self.shared.readback.swap(on, Ordering::AcqRel) != on && on {
            self.last_req = None;
        }
    }

    /// 色補正の表示だけの設定（変わったら今の位置のフレームを作り直す）
    pub fn set_view(&mut self, v: lemonteavideo_core::grade::GradeView) {
        let mut g = self.shared.view.lock().unwrap();
        if *g != v {
            *g = v;
            self.last_req = None;
        }
    }

    /// GPU での合成に失敗して CPU で合成しているときの理由
    pub fn gpu_error(&self) -> Option<String> {
        self.shared.gpu_error.lock().unwrap().clone()
    }

    /// 最後のフレームを GPU で合成したか
    pub fn used_gpu(&self) -> bool {
        self.shared.used_gpu.load(Ordering::Acquire)
    }

    /// フレームが出来たときに呼ぶものを設定する（画面の描き直しを頼む）
    pub fn set_waker(&self, w: crate::Waker) {
        *self.shared.waker.lock().unwrap() = Some(w);
    }

    pub fn has_waker(&self) -> bool {
        self.shared.waker.lock().unwrap().is_some()
    }

    /// 時刻 t のフレームを要求する（前の要求は上書き）
    /// use_proxy が false なら元素材で合成する（オリジナル画質の確認）
    #[allow(clippy::too_many_arguments)]
    pub fn request(&mut self, project: &Arc<Project>, revision: u64, seq_id: &str, t: f64, w: u32, h: u32, use_proxy: bool) {
        let key = (revision, seq_id.to_string(), t, w, h, use_proxy);
        if self.last_req.as_ref() == Some(&key) {
            return;
        }
        self.last_req = Some(key);
        *self.shared.req.lock().unwrap() = Some(Request { project: project.clone(), revision, seq_id: seq_id.to_string(), t, w, h, use_proxy, live: self.live });
        self.shared.cv.notify_one();
    }

    /// 最新のフレーム
    pub fn latest(&self) -> Option<PreviewFrame> {
        self.shared.out.lock().unwrap().clone()
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }

    pub fn last_ms(&self) -> f64 {
        *self.shared.last_ms.lock().unwrap()
    }
}

impl Drop for PreviewRenderer {
    fn drop(&mut self) {
        {
            // `req` の錠を持って立てる（作業のスレッドが確かめてから眠るまでの間に知らせると、起きずに join が終わらない）
            let _g = self.shared.req.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.quit.store(true, Ordering::Release);
        }
        self.shared.cv.notify_one();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

/// 素材の ID ごとに最後に見たファイルの場所 `seen` を `p` に合わせる。場所の変わった素材があれば true
/// （つなぎ直し `Command::RelinkMedia` と、その取り消し）
fn note_paths(seen: &mut std::collections::HashMap<String, String>, p: &Project) -> bool {
    let mut moved = false;
    for m in &p.media {
        match seen.get_mut(&m.id) {
            Some(x) if *x == m.path => {}
            Some(x) => {
                x.clone_from(&m.path);
                moved = true;
            }
            None => {
                seen.insert(m.id.clone(), m.path.clone());
            }
        }
    }
    moved
}

/// シェーダーができるのを待つ長さ。ふつうの PC では、この間にできて、そのまま GPU で合成できる（CPU の分のデコーダーを開かずに済む。
/// 開いて頭出しするのにも、同じくらいかかる）
const PIPE_WAIT: Duration = Duration::from_millis(1000);

/// 再生していく先の、シェーダーを先に作っておく長さと、見る間隔（秒）
const PIPE_AHEAD: (f64, f64) = (4.0, 0.25);

fn preview_worker(s: Arc<PreviewShared>) {
    // プレビューの合成は前面の計算（ここで開くデコーダーのスレッドも前面の候補に載る。載せ分けをするときだけ）
    lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Foreground);
    // 初めて使う PC でも、CUDA の縮小の準備を待たずに絵を出す
    lemonteavideo_media::hw::quick_start_thread();
    // 素材の場所はプロジェクトの版ごとに変わりうるので共有して差し替える
    let current: Arc<Mutex<Arc<Project>>> = Arc::new(Mutex::new(Arc::new(Project::new("", Default::default()))));
    // 見た目に関わる設定: 色空間・ビット深度・色拡張（変わったら作り直す）
    type Look = (lemonteavideo_core::ColorSpace, lemonteavideo_core::BitDepth, bool);
    let mut comp: Option<(Compositor, u32, u32, (u32, u32), Look, bool)> = None;
    // GPU の合成（最後の要素は装置を渡し直した回数）と、出力の画像（画面が持っていないものを使い回す）
    let mut gcomp: Option<(GpuCompositor, u32, u32, (u32, u32), Look, bool, u64)> = None;
    let mut outs: Vec<Arc<OutImage>> = Vec::new();
    // GPU での合成に失敗した（装置を渡し直した回数）。渡し直すまで CPU で合成する
    let mut gpu_failed: Option<u64> = None;
    // 飾りのあるトランジションなどのシェーダーが間に合わなかったので、全部そろうまで CPU で合成している（始めた時刻）
    let mut no_shader: Option<Instant> = None;
    // 最後に CPU で合成した 1 枚にかかった時間（ミリ秒）
    let mut cpu_ms = 0.0;
    // 確かめ用: 1 枚ごとに、何で合成して何ミリ秒かかったかを書く
    let debug = std::env::var_os("LEMONTEAVIDEO_DEBUG_PREVIEW").is_some();
    let mut buf = Vec::new();
    // 素材ごとにプロキシで読むか (プロジェクトの版と use_proxy ごとに作り直す。ファイルの有無の確認をフレームごとに繰り返さない)
    let mut uses_proxy: (u64, bool, std::collections::HashMap<String, bool>) = (u64::MAX, true, Default::default());
    // 素材の ID ごとに、最後に見たファイルの場所（`note_paths`）
    let mut paths = std::collections::HashMap::new();
    loop {
        let req = {
            let mut g = s.req.lock().unwrap();
            loop {
                if s.quit.load(Ordering::Acquire) {
                    return;
                }
                if let Some(r) = g.take() {
                    break r;
                }
                g = s.cv.wait(g).unwrap();
            }
        };
        // 合成は素材の ID ごとに開いたファイルを持つので、場所が変わったら開き直す（前のファイルの絵を出さない）
        if note_paths(&mut paths, &req.project) {
            if let Some(c) = &mut gcomp {
                c.0.reopen_media();
            }
            if let Some(c) = &mut comp {
                c.0.reopen_media();
            }
        }
        *current.lock().unwrap() = req.project.clone();
        // 素材の映像の処理（インターレース解除など）をデコーダーに登録する（変わったら合成のデコーダーが開き直す）
        lemonteavideo_media::source_fx::sync_project(&req.project);
        let Ok(view) = TimelineView::new(&req.project, &req.seq_id) else { continue };
        let seq_w = view.sequence().settings.width;
        // シーケンスの高さ: 素材を画面に収める枠に使う（プレビューの大きさは偶数に丸めるので縦横比がわずかに違う。`with_seq_height`）
        let seq_h = view.sequence().settings.height;
        let cs: Look = (view.sequence().settings.color_space, view.sequence().settings.bit_depth, req.project.color_extended(&req.seq_id));
        let up = req.use_proxy;
        let t0 = Instant::now();
        // 確かめ用: シェーダーができるのを待った時間と、合成の内訳（素材の読み込み・命令作り・GPU の完了待ち）
        let (mut waited, mut wait_ms) = (t0, 0.0);
        let (mut prof, mut draws) = ([0.0; 3], [0; 2]);
        let frames = view.frame_at(req.t);
        let pkey = req.revision;
        if uses_proxy.0 != pkey || uses_proxy.1 != up {
            uses_proxy = (pkey, up, Default::default());
        }
        let proxy = lemonteavideo_render::timeline::frame_media_ids(&frames)
            .into_iter()
            .any(|id| *uses_proxy.2.entry(id.clone()).or_insert_with(|| lemonteavideo_render::media_uses_proxy(&req.project, &id, up)));
        // GPU で合成する（装置があり、失敗していなければ）
        let (gpu, gen_) = s.gpu.lock().unwrap().clone();
        let mut done = false;
        if let Some(g) = gpu.filter(|_| gpu_failed != Some(gen_)) {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> anyhow::Result<Option<Arc<OutImage>>> {
                if !matches!(&gcomp, Some((_, w, h, sw, c, u, gg)) if *w == req.w && *h == req.h && *sw == (seq_w, seq_h) && *c == cs && *u == up && *gg == gen_) {
                    gcomp = None;
                    let cur = current.clone();
                    let gc = GpuCompositor::new(g.clone(), req.w, req.h, seq_w, true, Box::new(move |id: &str| preview_path_ex(&cur.lock().unwrap(), id, up)))?.with_seq_height(seq_h).with_color(cs.0).with_depth(cs.1).with_extended(cs.2)?.with_tap();
                    gcomp = Some((gc, req.w, req.h, (seq_w, seq_h), cs, up, gen_));
                }
                let gc = &mut gcomp.as_mut().unwrap().0;
                gc.set_view(s.view.lock().unwrap().clone());
                // シェーダーを裏で作っておく。飾りのあるトランジション・色補正などの、今要るものがまだなら少しだけ待って、だめなら、この先の
                // 数秒で要るものがそろうまで CPU で合成する（1 枚ごとに行き来すると、そのたびに両方のデコーダーが頭出しし直す）。
                // CPU では重い絵（VR など）なら、今要るものがそろった所で GPU に戻る
                gc.warm_up();
                let mut ahead = false;
                if !gc.pipes_done() {
                    for i in 0..=(PIPE_AHEAD.0 / PIPE_AHEAD.1) as usize {
                        ahead |= gc.lacks_pipes(&view.frame_at(req.t + i as f64 * PIPE_AHEAD.1), false);
                    }
                }
                waited = Instant::now();
                if no_shader.is_none() && gc.lacks_pipes(&frames, true) {
                    let t = Instant::now();
                    while gc.lacks_pipes(&frames, true) {
                        if t.elapsed() > PIPE_WAIT {
                            no_shader = Some(t);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(4));
                    }
                }
                wait_ms = waited.elapsed().as_secs_f64() * 1000.0;
                if let Some(t) = no_shader {
                    if gc.lacks_pipes(&frames, true) || (ahead && cpu_ms < 250.0) {
                        return Ok(None);
                    }
                    eprintln!("プレビュー: シェーダーの準備に {:.1} 秒かかりました (その間は CPU で合成)", t.elapsed().as_secs_f64());
                    no_shader = None;
                }
                // 画面が持っていない出力の画像を使い回す（大きさが変わったものは捨てる）
                outs.retain(|o| o.w == req.w && o.h == req.h);
                let out = match outs.iter().find(|o| Arc::strong_count(o) == 1) {
                    Some(o) => o.clone(),
                    None => {
                        let o = Arc::new(OutImage::new(&g, req.w, req.h));
                        outs.push(o.clone());
                        o
                    }
                };
                let before = (gc.prof, gc.draws());
                lemonteavideo_media::cursor::with_live(req.live, || gc.render_to(&frames, &out, true))?;
                prof = std::array::from_fn(|i| (gc.prof[i] - before.0[i]) * 1000.0);
                draws = std::array::from_fn(|i| gc.draws()[i] - before.1[i]);
                Ok(Some(out))
            }));
            match r {
                Ok(Ok(None)) => {}
                Ok(Ok(Some(out))) => {
                    *s.error.lock().unwrap() = None;
                    s.used_gpu.store(true, Ordering::Release);
                    // スコープ用に、間引いて読み戻す（頼まれたときだけ）
                    let step = (req.w as usize).div_ceil(lemonteavideo_render::scopes::MAX_SRC_W) as u32;
                    let scope = if s.readback.load(Ordering::Acquire) { out.read_sparse(&g, step).ok().map(Arc::new) } else { None };
                    *s.out.lock().unwrap() = Some(PreviewFrame { t: req.t, revision: req.revision, w: req.w, h: req.h, rgba: Arc::default(), scope, gpu: Some(out), proxy, serial: s.serial.fetch_add(1, Ordering::AcqRel) });
                    done = true;
                    // CPU の合成の分のデコーダーは、もう要らない
                    comp = None;
                }
                Ok(Err(e)) if !lemonteavideo_render::gpu::is_gpu_failure(&e) => {
                    // 素材がない・読めないなど GPU 以外の失敗: CPU でも同じなので、GPU のまま理由を出す
                    *s.error.lock().unwrap() = Some(format!("{e:#}"));
                    done = true;
                }
                r => {
                    let msg = match r {
                        Ok(Err(e)) => format!("{e:#}"),
                        Err(p) => p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| tr!("GPU での合成が止まりました").into()),
                        _ => unreachable!(),
                    };
                    eprintln!("GPU での合成に失敗したので CPU で合成します: {msg}");
                    *s.gpu_error.lock().unwrap() = Some(msg);
                    gpu_failed = Some(gen_);
                    gcomp = None;
                    outs.clear();
                }
            }
        }
        let mut fresh = false;
        if !done {
            fresh = !matches!(&comp, Some((_, w, h, sw, c, u)) if *w == req.w && *h == req.h && *sw == (seq_w, seq_h) && *c == cs && *u == up);
            if !matches!(&comp, Some((_, w, h, sw, c, u)) if *w == req.w && *h == req.h && *sw == (seq_w, seq_h) && *c == cs && *u == up) {
                let cur = current.clone();
                comp = Some((Compositor::new(req.w, req.h, seq_w, true, Box::new(move |id: &str| preview_path_ex(&cur.lock().unwrap(), id, up))).with_seq_height(seq_h).with_color(cs.0).with_depth(cs.1).with_tap(), req.w, req.h, (seq_w, seq_h), cs, up));
            }
            let c = &mut comp.as_mut().unwrap().0;
            c.view = s.view.lock().unwrap().clone();
            match lemonteavideo_media::cursor::with_live(req.live, || c.render_rgba(&frames, &mut buf)) {
                Ok(()) => {
                    *s.error.lock().unwrap() = None;
                    s.used_gpu.store(false, Ordering::Release);
                    *s.out.lock().unwrap() = Some(PreviewFrame { t: req.t, revision: req.revision, w: req.w, h: req.h, rgba: Arc::new(buf.clone()), scope: None, gpu: None, proxy, serial: s.serial.fetch_add(1, Ordering::AcqRel) });
                }
                Err(e) => *s.error.lock().unwrap() = Some(format!("{e:#}")),
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        *s.last_ms.lock().unwrap() = ms;
        // シェーダーを待った時間と、デコーダーを開いた 1 枚目は、CPU で合成する速さに数えない
        if !done && !fresh {
            cpu_ms = ms - wait_ms;
        }
        if debug {
            eprintln!("[プレビュー] {:.2} 秒: {} {ms:.0} ms (シェーダー待ち {wait_ms:.0}、読み込み {:.0}、命令 {:.0}、GPU {:.0}、{}x{}、描いた数 {} 切り替え {})", req.t, if done { "GPU" } else { "CPU" }, prof[0], prof[1] - prof[0], prof[2], req.w, req.h, draws[0], draws[1]);
        }
        if let Some(w) = s.waker.lock().unwrap().as_ref() {
            w();
        }
    }
}

#[cfg(test)]
mod route_tests {
    use super::route_matrix;
    use lemonteavideo_core::AudioLayout;

    /// 行列の (機器のチャンネル d, タイムラインのチャンネル c)
    fn at(m: &[f32], ch: usize, d: usize, c: usize) -> f32 {
        m[d * ch + c]
    }

    #[test]
    fn same_speakers_are_routed_directly() {
        // ステレオ → 2ch: そのまま（以前と同じ）。6ch の機器でも 1・2ch 目だけ
        assert_eq!(route_matrix(AudioLayout::Stereo, 2), vec![1.0, 0.0, 0.0, 1.0]);
        let m = route_matrix(AudioLayout::Stereo, 6);
        assert_eq!((at(&m, 2, 0, 0), at(&m, 2, 1, 1)), (1.0, 1.0));
        assert!((2..6).all(|d| at(&m, 2, d, 0) == 0.0 && at(&m, 2, d, 1) == 0.0));
        // 5.1 → 5.1 の機器、5.0 → 7.1 の機器（Lb は 5ch 目、LFE には入れない）
        let m = route_matrix(AudioLayout::L5_1, 6);
        for c in 0..6 {
            assert_eq!(at(&m, 6, c, c), 1.0);
        }
        let m = route_matrix(AudioLayout::L5_0, 8);
        assert_eq!(at(&m, 5, 4, 3), 1.0, "Lb");
        assert!((0..5).all(|c| at(&m, 5, 3, c) == 0.0), "LFE に入れた");
    }

    #[test]
    fn missing_speakers_are_mixed_to_stereo() {
        // 5.1 → 2ch: C は左右に同じ、LFE は捨てる、Lb は左だけ。行の和は 1 以下
        let m = route_matrix(AudioLayout::L5_1, 2);
        assert!(at(&m, 6, 0, 2) > 0.0 && at(&m, 6, 0, 2) == at(&m, 6, 1, 2));
        assert_eq!((at(&m, 6, 0, 3), at(&m, 6, 1, 3)), (0.0, 0.0));
        assert!(at(&m, 6, 0, 4) > 0.0 && at(&m, 6, 1, 4) == 0.0);
        for d in 0..2 {
            assert!((0..6).map(|c| at(&m, 6, d, c)).sum::<f32>() <= 1.0 + 1e-6);
        }
        // モノラルのタイムライン → 2ch: 左右とも同じ大きさ
        assert_eq!(route_matrix(AudioLayout::Mono, 2), vec![1.0, 1.0]);
        // ステレオ → モノラルの機器: 左右の平均（以前と同じ）
        assert_eq!(route_matrix(AudioLayout::Stereo, 1), vec![0.5, 0.5]);
    }
}

#[cfg(test)]
mod bit_perfect_tests {
    use super::*;
    use crate::output::{Preference, SourceSample};
    use lemonteavideo_core::command::{Command, Editor};
    use lemonteavideo_core::*;

    /// 24-bit・ステレオの WAV（値は位置から決まる疑似乱数で、全ビットを使う）
    fn write_wav24(path: &std::path::Path, rate: u32, frames: usize) -> Vec<i32> {
        let mut vals = Vec::new();
        let mut data = Vec::new();
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..frames * 2 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let b = &x.to_le_bytes()[..3];
            data.extend_from_slice(b);
            vals.push(i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8);
        }
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * 6).to_le_bytes());
        w.extend_from_slice(&6u16.to_le_bytes());
        w.extend_from_slice(&24u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data.len() as u32).to_le_bytes());
        w.extend_from_slice(&data);
        std::fs::write(path, w).unwrap();
        vals
    }

    /// 44.1 kHz の 24-bit の素材を 1 つ置いたタイムライン（音声の内部処理を指定）
    fn project(processing: AudioProcessing, wav: &std::path::Path) -> (Project, String) {
        let mut st = SequenceSettings::default();
        st.sample_rate = 44100;
        st.audio_processing = processing;
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let track = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(2), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s24le".into(), channels: 2, sample_rate: 44100, title: None }] };
        let m = ed.apply(Command::AddMedia { path: wav.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m, stream_index: None };
        ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: track, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap();
        (ed.project.clone(), seq)
    }

    fn wav(name: &str) -> (std::path::PathBuf, Vec<i32>) {
        let d = std::env::temp_dir().join(format!("lemonteavideo-playback-bp-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("a.wav");
        let v = write_wav24(&p, 44100, 88200);
        (p, v)
    }

    /// ビットパーフェクトのタイムラインは素材の深度・レートを望み、ふだんはタイムラインのレートだけ
    #[test]
    fn preference_follows_source() {
        let (p, _) = wav("pref");
        let (pr, seq) = project(AudioProcessing::BitPerfect, &p);
        assert_eq!(output_preference(&pr, &seq), Preference { rate: Some(44100), bit_perfect: true, sample: Some(SourceSample { bits: 24, float: false }) });
        let (pr, seq) = project(AudioProcessing::Float32, &p);
        assert_eq!(output_preference(&pr, &seq), Preference { rate: Some(44100), bit_perfect: false, sample: None });
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    /// 素材と同じレートで鳴らせば、プレビューの音 (f32) は素材の整数を 2^23 で割った値そのもの
    /// （出力の形式で 2^23 を掛けると元の 24-bit の値に戻る。`output::tests::integer_round_trip`）
    #[test]
    fn preview_samples_are_exact() {
        let (p, want) = wav("exact");
        let (pr, seq) = project(AudioProcessing::BitPerfect, &p);
        let mut m = Mixer::new(Arc::new(pr), &seq, 44100, false);
        let n = 44100;
        let mut out = vec![0.0f32; n * 2];
        m.render(0, n, &mut out).unwrap();
        assert!(out.iter().zip(&want).all(|(o, w)| *o == *w as f32 / 8388608.0), "最初の値: {:?} / {:?}", &out[..4], &want[..4]);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    /// ASIO（試験用の偽のドライバー。`asio/src/fake.cpp`）: 24-bit の素材の値が、1 ビットも変わらずにドライバーに届く
    #[cfg(all(windows, not(ltv_legacy)))]
    #[test]
    fn asio_gets_the_same_bits() {
        use crate::output::{OutputMode, OutputSettings};
        let (p, want) = wav("asio");
        let (pr, seq) = project(AudioProcessing::BitPerfect, &p);
        let pr = Arc::new(pr);
        // （ほかの処理で混んでいて途切れたら、やり直す）
        let mut tries = [(17, 3), (18, 4)].into_iter().flat_map(|k| [k; 4]);
        let mut done = 0;
        while let Some((kind, bytes)) = tries.next() {
            if kind == done {
                continue;
            }
            let out = p.with_file_name(format!("heard-{kind}-{}.raw", tries.clone().count()));
            let device = lemonteavideo_media::asio::device(&format!("fake:type={kind};file={}", out.display()));
            let a = TimelineAudio::with_output(pr.clone(), &seq, &OutputSettings { mode: OutputMode::Asio, device }).unwrap();
            assert_eq!((a.mode, a.sample_rate(), a.warning.as_deref()), (OutputMode::Asio, 44100, None));
            assert!(a.latency_secs() > 0.01);
            a.set_playing(true);
            std::thread::sleep(std::time::Duration::from_millis(900));
            drop(a);
            std::thread::sleep(std::time::Duration::from_millis(400));
            let raw = std::fs::read(&out).unwrap();
            // 24-bit の値を、32-bit の上の方にそろえる
            let got: Vec<i32> = raw.chunks_exact(bytes).map(|b| i32::from_le_bytes(if bytes == 3 { [0, b[0], b[1], b[2]] } else { [b[0], b[1], b[2], b[3]] })).collect();
            let at = got.iter().position(|x| *x != 0).unwrap() / 2 * 2;
            let same = got[at..].iter().zip(&want).take_while(|(g, w)| **g == **w << 8).count();
            if same > 22050 {
                done = kind;
            }
            assert!(done == kind || tries.clone().any(|k| k.0 == kind), "形式 {kind}: 同じなのは {same} 個 ({:?} / {:?})", &got[at..at + 4], &want[..4]);
        }
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    /// 実機の確かめ用（`cargo test -p lemonteavideo-playback -- --ignored --nocapture bit_perfect_device`）:
    /// 44.1 kHz・24-bit の素材のビットパーフェクトのタイムラインを、各デバイスに排他モードで開いて形式を出す（無音・すぐ閉じる）
    #[test]
    #[ignore]
    fn bit_perfect_device() {
        use crate::output::{OutputMode, OutputSettings};
        let (p, _) = wav("device");
        let (pr, seq) = project(AudioProcessing::BitPerfect, &p);
        let pr = Arc::new(pr);
        for d in crate::output::list_devices() {
            for mode in OutputMode::ALL.iter().copied() {
                match TimelineAudio::with_output(pr.clone(), &seq, &OutputSettings { mode, device: d.id.clone() }) {
                    Some(a) => println!("{} / {}: {} / {} / 注意 {}", d.name, mode.label(), a.mode.label(), a.format, a.warning.as_deref().unwrap_or("なし")),
                    None => println!("{} / {}: 開けません", d.name, mode.label()),
                }
            }
        }
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;
    use lemonteavideo_core::command::{Command, Editor};
    use lemonteavideo_core::*;

    /// 16-bit・ステレオ・48 kHz の、全部が同じ値の WAV
    fn write_const_wav(path: &std::path::Path, value: i16, frames: usize) {
        let data: Vec<u8> = (0..frames * 2).flat_map(|_| value.to_le_bytes()).collect();
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&48000u32.to_le_bytes());
        w.extend_from_slice(&(48000u32 * 4).to_le_bytes());
        w.extend_from_slice(&4u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data.len() as u32).to_le_bytes());
        w.extend_from_slice(&data);
        std::fs::write(path, w).unwrap();
    }

    /// 素材を読み込んでタイムラインの頭に置く（読み込みと配置で 2 回の操作）
    fn import_and_place(ed: &mut Editor, seq: &str, track: &str, path: &std::path::Path) {
        let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(1), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 2, sample_rate: 48000, title: None }] };
        let m = ed.apply(Command::AddMedia { path: path.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m, stream_index: None };
        ed.apply(Command::AddClip { timeline_id: seq.into(), track_id: track.into(), source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap();
    }

    /// 不具合の手順: 素材 A を読み込んで置く → 元に戻して何もない状態に → 素材 B を読み込んで置く → 鳴らすと A の音だった。
    /// 再生のミキサーは素材の ID で読み込み口を覚えて使い回すので、B が A と同じ ID になると A のファイルのまま鳴っていた
    #[test]
    fn undo_then_import_plays_new_media() {
        let d = std::env::temp_dir().join(format!("lemonteavideo-playback-undo-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (pa, pb) = (d.join("a.wav"), d.join("b.wav"));
        write_const_wav(&pa, 8192, 48000);
        write_const_wav(&pb, -16384, 48000);
        let mut st = SequenceSettings::default();
        st.sample_rate = 48000;
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let track = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let render = |m: &mut Mixer| {
            let mut out = vec![0.0f32; 4800 * 2];
            m.render(0, 4800, &mut out).unwrap();
            out[2000]
        };
        import_and_place(&mut ed, &seq, &track, &pa);
        let mut m = Mixer::new(Arc::new(ed.project.clone()), &seq, 48000, false);
        assert_eq!(render(&mut m), 0.25);
        // 読み込み前に戻す (配置・読み込みの 2 回)
        assert!(ed.undo() && ed.undo());
        assert!(ed.project.media.is_empty());
        m.set_project(Arc::new(ed.project.clone()));
        import_and_place(&mut ed, &seq, &track, &pb);
        m.set_project(Arc::new(ed.project.clone()));
        assert_eq!(render(&mut m), -0.5, "元に戻す前の素材 A の音が鳴っている");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod edit_tests {
    use super::*;
    use lemonteavideo_core::command::{Command, Editor, NewAngle};
    use lemonteavideo_core::*;

    const SR: u32 = 48000;

    /// 16-bit・ステレオ・48 kHz の WAV（値は `f(フレーム, チャンネル)`）
    fn write_wav(path: &std::path::Path, frames: usize, f: impl Fn(usize, usize) -> i16) {
        let data: Vec<u8> = (0..frames).flat_map(|i| [f(i, 0), f(i, 1)]).flat_map(i16::to_le_bytes).collect();
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&SR.to_le_bytes());
        w.extend_from_slice(&(SR * 4).to_le_bytes());
        w.extend_from_slice(&4u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data.len() as u32).to_le_bytes());
        w.extend_from_slice(&data);
        std::fs::write(path, w).unwrap();
    }

    /// 映像と音声のある素材（音声だけ WAV から読む。映像は合成しないので中身はない）
    fn info() -> MediaInfo {
        MediaInfo {
            video_tracks: Vec::new(),
            duration: Rational::integer(3),
            video: Some(VideoInfo {
                stream_index: 1,
                audio_streams: Vec::new(),
                codec: "hevc".into(),
                width: 640,
                height: 360,
                frame_rate: Rational::integer(25),
                pix_fmt: "yuv420p".into(),
                vfr_suspected: false,
                alpha: None,
                still: false,
                color_space: None,
                scan: None,
                sample_aspect: None, hdr: None,
                vr: Default::default(), turn: Default::default(), fill: None,
            }),
            audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 2, sample_rate: SR, title: None }],
        }
    }

    /// 2 アングル（それぞれ別の音）のマルチカメラを置いたタイムライン: (編集, タイムライン, 映像トラック, 2 つ目のアングル, 素材のフォルダ)
    fn multicam(name: &str, audio_mode: MulticamAudioMode, processing: AudioProcessing) -> (Editor, String, String, String, std::path::PathBuf) {
        let d = std::env::temp_dir().join(format!("lemonteavideo-playback-edit-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (pa, pb) = (d.join("a.wav"), d.join("b.wav"));
        write_wav(&pa, 3 * SR as usize, |i, c| (((i * 7919 + c * 131) % 4001) as i32 - 2000) as i16 * 4);
        write_wav(&pb, 3 * SR as usize, |i, c| (((i * 104_729 + c * 17) % 3001) as i32 - 1500) as i16 * 5);
        let mut st = SequenceSettings::default();
        st.sample_rate = SR;
        let mut ed = Editor::new(Project::new("t", st));
        let add = |ed: &mut Editor, p: &std::path::Path| ed.apply(Command::AddMedia { path: p.to_string_lossy().into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let (m1, m2) = (add(&mut ed, &pa), add(&mut ed, &pb));
        let na = |m: String| NewAngle { media_id: m, name: None, offset: Rational::ZERO, vr: None };
        let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![na(m1), na(m2)], settings: None }).unwrap().created[0].clone();
        let o = ed.apply(Command::CreateMulticamTimeline { name: "tl".into(), multicam_id: mc.clone(), audio_mode }).unwrap();
        let (seq, vt) = (o.created[0].clone(), o.created[1].clone());
        let s = ed.project.sequences.iter_mut().find(|s| s.id == seq).unwrap();
        s.settings.audio_processing = processing;
        let a2 = ed.project.sequence(&mc).unwrap().angles()[1].id.clone();
        (ed, seq, vt, a2, d)
    }

    /// 書き出しと同じ区切り（頭から 1024 サンプルずつ）でプレビューのミキサーが作る音
    fn offline(p: &Project, seq: &str, frames: usize) -> Vec<f32> {
        let mut m = Mixer::new(Arc::new(p.clone()), seq, SR, true).with_preview_limiter();
        let ch = m.channels();
        let mut out = vec![0.0f32; frames.div_ceil(1024) * 1024 * ch];
        for (k, part) in out.chunks_mut(1024 * ch).enumerate() {
            m.render(k as i64 * 1024, 1024, part).unwrap();
        }
        out.truncate(frames * ch);
        out
    }

    /// 機器の代わり: 音声のスレッドを動かし、コールバックを呼んで鳴った音を集める
    struct Player {
        inner: Arc<AudioInner>,
        worker: Option<std::thread::JoinHandle<()>>,
        cb: Box<dyn FnMut(&mut [f32])>,
        heard: Vec<f32>,
        /// 編集を音に入れ終えたときに溜まっていた音（フレーム）
        depth: usize,
    }

    impl Player {
        fn new(p: &Project, seq: &str) -> Self {
            let inner = Arc::new(AudioInner::new(Arc::new(p.clone()), seq, SR));
            let w = inner.clone();
            let worker = Some(std::thread::spawn(move || producer(w)));
            let cb = Box::new(callback(inner.clone(), SR, 2));
            inner.set_playing(true);
            Player { inner, worker, cb, heard: Vec::new(), depth: 0 }
        }

        /// 溜まった音が `frames` になるまで待つ
        fn wait_for(&self, frames: usize) {
            let t0 = Instant::now();
            while self.inner.ring.lock().unwrap().len() < frames * 2 {
                assert!(t0.elapsed() < Duration::from_secs(20), "音が溜まりません");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// 機器が `frames` 鳴らす（`wait` なら、先に音が溜まるのを待つ。間に合わない機器の代わりに）
        fn pull(&mut self, frames: usize, wait: bool) {
            if wait {
                self.wait_for(frames);
            }
            let mut d = vec![0.0f32; frames * 2];
            (self.cb)(&mut d);
            self.heard.extend_from_slice(&d);
        }

        fn starved(&self) -> u64 {
            self.inner.starved.load(Ordering::Relaxed)
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            self.inner.quit.store(true, Ordering::Release);
            self.inner.generation.fetch_add(1, Ordering::AcqRel);
            self.inner.notify();
            if let Some(w) = self.worker.take() {
                let _ = w.join();
            }
        }
    }

    /// 0.32 秒鳴らし、0.4 秒分溜まってから、その位置で映像のアングルを 2 つ目に切り替える（再生中のキーの 2 と同じ編集）。
    /// 切り替えの直後と、そのあと 0.6 秒鳴らす
    fn play_and_switch(ed: &mut Editor, seq: &str, vt: &str, a2: &str) -> Player {
        play_and_edit(ed, seq, |ed, at| {
            ed.apply(Command::SwitchAngleAt { timeline_id: seq.into(), track_id: vt.into(), at, angle_id: a2.into() }).unwrap();
        })
    }

    /// 0.32 秒鳴らし、0.4 秒分溜まってから編集し（`edit` に今の位置を渡す）、その直後と、そのあと 0.6 秒鳴らす
    fn play_and_edit(ed: &mut Editor, seq: &str, edit: impl FnOnce(&mut Editor, Rational)) -> Player {
        let mut pl = Player::new(&ed.project, seq);
        for _ in 0..32 {
            pl.pull(480, true);
        }
        pl.wait_for(SR as usize * 2 / 5);
        let at = Rational::new(8, 25);
        assert_eq!(pl.inner.pos_samples(), at.as_f64() * SR as f64);
        edit(ed, at);
        pl.inner.set_project(Arc::new(ed.project.clone()), seq);
        pl.pull(480, false);
        // 機器の代わりのコールバックは実際の時間より速く呼ぶので、音声のスレッドが編集を音に入れるまで待つ
        // （実際の機器は 0.5 秒溜めた音を鳴らしている間に入る）
        let t0 = Instant::now();
        while pl.inner.edit_done.load(Ordering::Acquire) != pl.inner.edit.load(Ordering::Acquire) {
            assert!(t0.elapsed() < Duration::from_secs(20), "編集が音に入りません");
            std::thread::sleep(Duration::from_millis(1));
        }
        pl.depth = pl.inner.ring.lock().unwrap().len() / 2;
        for _ in 0..60 {
            pl.pull(480, true);
        }
        pl
    }

    /// 音が間に合わずに無音を鳴らしたあとも、音は時計（映像）に合ったまま（遅れたままにならない）。始めの音は欠けない
    #[test]
    fn audio_realigns_after_starving() {
        let (ed, seq, _, _, d) = multicam("starve", MulticamAudioMode::Mixed, AudioProcessing::Float32);
        let mut pl = Player::new(&ed.project, &seq);
        // 最初の音を待つ間は時計が進まない
        let mut d0 = vec![0.0f32; 64 * 2];
        while pl.inner.primed.load(Ordering::Acquire) != pl.inner.generation.load(Ordering::Acquire) {
            (pl.cb)(&mut d0);
            assert!(pl.inner.played.load(Ordering::Acquire) == 0 || pl.inner.primed.load(Ordering::Acquire) != 0);
            std::thread::sleep(Duration::from_millis(1));
        }
        let p0 = pl.inner.played.load(Ordering::Acquire) as usize;
        // 溜まっている分より長く鳴らす（途中から無音）
        pl.pull(SR as usize, false);
        assert!(pl.starved() > 0);
        let p1 = pl.inner.played.load(Ordering::Acquire) as usize;
        assert_eq!(p1, p0 + SR as usize);
        pl.heard.clear();
        pl.pull(SR as usize * 2 / 5, true);
        let want = offline(&ed.project, &seq, p1 + SR as usize * 2 / 5);
        // 大きく遅れたときは 0.1 秒先に飛んで作り直すので、その間は無音。そのあとは時計どおりの音
        let from = SR as usize / 10 + 100;
        let (a, b) = (&pl.heard[from * 2..], &want[(p1 + from) * 2..]);
        assert!(b.iter().any(|v| v.abs() > 0.01), "比べる所が無音");
        assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3), "音が時計とずれている");
        drop(pl);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 不具合: 再生中にマルチカメラのアングルを切り替えると、音が切り替えで変わらない（アングル 1 の音のまま）のに一瞬止まった。
    /// 編集のたびに溜めた音を捨てて作り直していたため。音が変わらない編集では、溜めた音をそのまま鳴らし続ける
    /// （書き出しと同じ音が 1 サンプルも欠けずに続く。64-bit float・ビットパーフェクトのタイムラインも）
    #[test]
    fn angle_switch_keeps_unchanged_audio() {
        for (i, processing) in [AudioProcessing::Float32, AudioProcessing::Float64, AudioProcessing::BitPerfect].into_iter().enumerate() {
            let (mut ed, seq, vt, a2, d) = multicam(&format!("same{i}"), MulticamAudioMode::Mixed, processing);
            let before = ed.project.clone();
            let pl = play_and_switch(&mut ed, &seq, &vt, &a2);
            let n = pl.heard.len() / 2;
            let want = offline(&ed.project, &seq, n);
            assert_eq!(want, offline(&before, &seq, n), "切り替えで音が変わらない場面のはず");
            assert!(want.iter().all(|v| *v != 0.0) || want.iter().filter(|v| **v == 0.0).count() < 100);
            assert_eq!(pl.starved(), 0, "{processing:?}: 音が途切れた");
            let diff = pl.heard.iter().zip(&want).position(|(h, w)| h != w);
            assert_eq!(diff, None, "{processing:?}: {} サンプル目から書き出しと違う", diff.unwrap_or(0) / 2);
            drop(pl);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// タイムライン全体の音声のエフェクト（遅れのあるもの）があっても、音の変わらないアングルの切り替えでは溜めた音をそのまま鳴らし
    /// （書き出しと同じ音・途切れない）、音の変わる切り替えでも途切れず、替わったあとは書き出しと同じ音
    #[test]
    fn angle_switch_with_timeline_plugins() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let path = std::path::Path::new("C:/virtual/playback-timeline-plugins.clap");
            let entry = unsafe { &*(&lemonteavideo_plugin_testkit::clap_test::clap_entry as *const _ as *const lemonteavideo_plugin::clap_abi::clap_plugin_entry) };
            lemonteavideo_plugin::clap::register_entry(path, entry).unwrap();
            lemonteavideo_plugin::registry::register(lemonteavideo_plugin::clap::inspect(path).unwrap());
        });
        let mut gain = lemonteavideo_core::PluginEffect::new("clap:jp.lemonkaju.test.gain", "Test Gain");
        gain.params.insert("0".into(), -6.0);
        let fx = vec![lemonteavideo_core::PluginEffect::new("clap:jp.lemonkaju.test.delay", "Test Delay"), gain];
        for mode in [MulticamAudioMode::Mixed, MulticamAudioMode::FollowVideo] {
            let mixed = mode == MulticamAudioMode::Mixed;
            let (mut ed, seq, vt, a2, d) = multicam(&format!("master{mixed}"), mode.clone(), AudioProcessing::Float32);
            ed.apply(Command::SetTimelinePlugins { timeline_id: seq.clone(), effects: fx.clone() }).unwrap();
            let before = ed.project.clone();
            let pl = play_and_switch(&mut ed, &seq, &vt, &a2);
            let n = pl.heard.len() / 2;
            let want = offline(&ed.project, &seq, n);
            assert_eq!(pl.starved(), 0, "{mode:?}: 音が途切れた");
            if mixed {
                assert_eq!(want, offline(&before, &seq, n), "切り替えで音が変わらない場面のはず");
                let diff = pl.heard.iter().zip(&want).position(|(h, w)| h != w);
                assert_eq!(diff, None, "{} サンプル目から書き出しと違う", diff.unwrap_or(0) / 2);
            } else {
                // 替わったあと (切り替えから 0.1 秒より後) は書き出しと同じ音
                let from = (SR as usize * 8 / 25 + SR as usize / 10) * 2;
                let worst = pl.heard[from..].iter().zip(&want[from..]).map(|(h, w)| (h - w).abs()).fold(0f32, f32::max);
                assert!(worst < 1e-6, "替わったあとの音が書き出しと違う ({worst})");
            }
            drop(pl);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// アングルごとに音も替わる（映像と同じアングルの音）: 切り替えても途切れず、切り替えの直後に短いクロスフェードで新しいアングルの音に
    /// 替わる（プチ音の出る段差なし）。替わったあとは書き出しと同じ音
    #[test]
    fn angle_switch_crossfades_changed_audio() {
        let (mut ed, seq, vt, a2, d) = multicam("follow", MulticamAudioMode::FollowVideo, AudioProcessing::Float32);
        let before = ed.project.clone();
        let pl = play_and_switch(&mut ed, &seq, &vt, &a2);
        let n = pl.heard.len() / 2;
        let (old, new) = (offline(&before, &seq, n), offline(&ed.project, &seq, n));
        let at = SR as usize * 8 / 25;
        assert!(old[..at * 2] == new[..at * 2] && old[at * 2..at * 2 + 2] != new[at * 2..at * 2 + 2], "切り替えから音が替わるはず");
        assert_eq!(pl.starved(), 0, "音が途切れた");
        // 差し替えても溜めた量はほとんど減らない（0.5 秒溜めて、切り替えのあと 480 鳴らした）
        assert!(pl.depth >= SR as usize * 2 / 5, "溜めた音が {} に減った", pl.depth);
        // 替わり始め: 切り替えの位置より前ではなく、溜めた音を鳴らし切る前（編集のあと鳴らした 1 回 (480) の先）
        let s = pl.heard.iter().zip(&old).position(|(h, o)| h != o).expect("新しいアングルの音に替わらない") / 2;
        assert!((at..at + 480 + SR as usize / 20).contains(&s), "替わり始め {s} / 切り替え {at}");
        // クロスフェードの間は前と後の音の間の値、そのあとは書き出しと同じ
        let xf = (SR as f64 * EDIT_XFADE_SECS) as usize;
        for i in s * 2..(s + xf) * 2 {
            let (h, o, w) = (pl.heard[i], old[i], new[i]);
            assert!(h >= o.min(w) - 1e-6 && h <= o.max(w) + 1e-6, "{} サンプル目がクロスフェードの外: {h} ({o} → {w})", i / 2);
        }
        // 本当に混ぜている（切り替えの瞬間に段差で替えていない）: 間の値が前の音とも後の音とも違うサンプルが半分より多い
        let mixed = (s * 2..(s + xf) * 2).filter(|&i| pl.heard[i] != old[i] && pl.heard[i] != new[i]).count();
        assert!(mixed > xf, "クロスフェードしていない ({mixed} / {})", xf * 2);
        let tail = (s + xf) * 2;
        let diff = pl.heard[tail..].iter().zip(&new[tail..]).position(|(h, w)| (h - w).abs() > 1e-6);
        assert_eq!(diff, None, "クロスフェードのあとが書き出しと違う ({} サンプル目)", diff.unwrap_or(0) / 2 + s + xf);
        // 段差（プチ音）がない: 隣のサンプルとの差は、前後の音の中の差の最大より大きくならない
        let step = |v: &[f32]| v.chunks(2).zip(v.chunks(2).skip(1)).map(|(a, b)| (a[0] - b[0]).abs().max((a[1] - b[1]).abs())).fold(0.0f32, f32::max);
        assert!(step(&pl.heard) <= step(&old).max(step(&new)) + 1e-6);
        drop(pl);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 再生位置より先から音が変わる編集（0.6 秒から後ろの音量を下げる）: それより前の溜めた音は 1 サンプルも変えず、0.6 秒からは
    /// 書き出しと同じ音（まだ鳴らしていない所なのでクロスフェードも掛けない）。ピークを抑えるリミッターが効いていても
    /// （作り直す頭でリミッターの状態を戻す）
    #[test]
    fn edit_ahead_keeps_audio_before_change() {
        let (mut ed, seq, _, _, d) = multicam("ahead", MulticamAudioMode::Mixed, AudioProcessing::Float32);
        ed.project.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.loudness.peak_db = Some(-20.0);
        let before = ed.project.clone();
        let mut free = before.clone();
        free.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.loudness.peak_db = None;
        let pl = play_and_edit(&mut ed, &seq, |ed, _| {
            let clip = ed.project.sequence(&seq).unwrap().tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap().clips[0].id.clone();
            let right = ed.apply(Command::SplitClip { timeline_id: seq.clone(), clip_id: clip, at: Rational::new(3, 5) }).unwrap().created[0].clone();
            ed.apply(Command::SetClipGain { timeline_id: seq.clone(), clip_id: right, gain_db: -6.0 }).unwrap();
        });
        let n = pl.heard.len() / 2;
        let (old, new) = (offline(&before, &seq, n), offline(&ed.project, &seq, n));
        let at = SR as usize * 3 / 5;
        assert!(old[..at * 2] == new[..at * 2] && old[at * 2..] != new[at * 2..], "0.6 秒から音が変わるはず");
        assert_ne!(old, offline(&free, &seq, n), "リミッターが効いていない");
        assert_eq!(pl.starved(), 0, "音が途切れた");
        assert!(pl.depth >= SR as usize * 2 / 5, "溜めた音が {} に減った", pl.depth);
        let diff = pl.heard.iter().zip(&new).position(|(h, w)| h != w);
        assert_eq!(diff, None, "{} サンプル目から書き出しと違う", diff.unwrap_or(0) / 2);
        drop(pl);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// ミックスの形（チャンネルの並び・64-bit float）が変わる編集は、溜めた音と並びが違うので、今の位置から作り直す（シークと同じ。
    /// 音声のスレッドからはシークしない）
    #[test]
    fn layout_change_restarts_from_position() {
        let (mut ed, seq, _, _, d) = multicam("layout", MulticamAudioMode::Mixed, AudioProcessing::Float32);
        let mut pl = Player::new(&ed.project, &seq);
        for _ in 0..10 {
            pl.pull(480, true);
        }
        let (g, e) = (pl.inner.generation.load(Ordering::Acquire), pl.inner.edit.load(Ordering::Acquire));
        // 映像だけの編集は作り直さない
        ed.project.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.width = 1280;
        pl.inner.set_project(Arc::new(ed.project.clone()), &seq);
        assert_eq!((pl.inner.generation.load(Ordering::Acquire), pl.inner.edit.load(Ordering::Acquire)), (g, e + 1));
        ed.project.sequences.iter_mut().find(|s| s.id == seq).unwrap().settings.audio_layout = AudioLayout::L5_1;
        pl.inner.set_project(Arc::new(ed.project.clone()), &seq);
        assert_eq!(pl.inner.generation.load(Ordering::Acquire), g + 1, "シークしていない");
        assert_eq!(pl.inner.position(), 4800.0 / SR as f64);
        pl.pull(480, true);
        assert_eq!(pl.inner.layout.load(Ordering::Acquire), layout_index(AudioLayout::L5_1));
        drop(pl);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 出力の遅れ: 時刻は聞こえている音の位置（渡したサンプル数から遅れを引く）。シークのあとは遅れの分だけ留まる。遅れ 0 なら今まで通り
    #[test]
    fn position_waits_for_output_latency() {
        let p = Project::new("t", Default::default());
        let inner = AudioInner::new(Arc::new(p), "", SR);
        inner.seek(10.0);
        inner.played.store(4800, Ordering::Release);
        assert!((inner.position() - 10.1).abs() < 1e-9);
        inner.latency.store(960, Ordering::Release);
        assert!((inner.position() - 10.08).abs() < 1e-9);
        inner.played.store(500, Ordering::Release);
        assert_eq!(inner.position(), 10.0);
        inner.rate_bits.store(2.0f64.to_bits(), Ordering::Release);
        inner.played.store(4800, Ordering::Release);
        assert!((inner.position() - 10.16).abs() < 1e-9);
        // 少し前の時刻（2 倍速）。始めた所より前にはならない
        let g = inner.generation.load(Ordering::Acquire);
        inner.tick.mark(g, 48_000, 4_800, SR);
        let (now, ago) = (inner.heard_position(0.0), inner.heard_position(0.1));
        assert!(now > 10.5 && (0.15..0.25).contains(&(now - ago)), "{now} {ago}");
        assert_eq!(inner.heard_position(5.0), 10.0);
    }
}
