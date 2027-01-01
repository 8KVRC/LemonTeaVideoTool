//! 音声の出力先（方式とデバイス）。
//!
//! - 方式（全機能共通の設定ファイルの "audio_output_mode"）:
//!   - WASAPI 共有モード（既定）: cpal で鳴らす。Windows のミキサーを通すので、サンプリングレートは Windows の設定のまま。
//!     ほかのアプリの音と同時に鳴る。
//!   - WASAPI 排他モード: デバイスを占有して、Windows のミキサーを通さずに鳴らす（このファイルの `exclusive`）。
//!     サンプリングレートはタイムラインのもの（デバイスが対応していなければ Windows の設定のレートなど）、
//!     形式はデバイスが受け付けるもの（32-bit float → 32-bit 整数 → 24-bit → 16-bit の順に試す）に合わせる。
//!     開けなかったとき（ほかのアプリが占有している・デバイスが排他モードを許可していない・対応する形式がない）は
//!     共有モードで鳴らし、理由を `Output::warning` に入れる。
//! - デバイス（"audio_output_device"）: WASAPI のエンドポイントの ID。空なら Windows の既定のデバイス。
//!   見つからなければ既定のデバイスで鳴らし、`warning` に入れる。
//!
//!   - プラグインの出力（LTV の音声の出力のプラグイン。`docs/LTV_PLUGIN_API.md`）: 入れた出力のプラグインで鳴らす。
//!     デバイスの設定は `ltv:<プラグインの ID>|<出力先の ID>`（`plugin_device`）。
//!     プラグインの値（書き出す場所など）はプラグインの設定（`lemonteavideo_plugin::registry::Config::settings`）。
//!     開けなかったときは共有モードで鳴らし、理由を `warning` に入れる
//!   - ASIO（`lemonteavideo_media::asio`）: 別のプログラム（`asio/`）を通して、ASIO のドライバーで鳴らす。デバイスの設定は `asio:<ドライバーの名前>`、
//!     バッファの大きさなどはドライバーごとの設定（`asio::Choice`）。サンプリングレートはタイムラインのもの（できなければドライバーの今のもの）。
//!     開けなかったときは共有モードで鳴らし、理由を `warning` に入れる
//!     （ASIO is a registered trademark of Steinberg Media Technologies GmbH.）
//!
//! どの方式でも、呼ぶ側のコールバックは f32 のインターリーブ（デバイスのチャンネル数）で書く。機器の形式への変換はここで行う。
//!
//! 再生の音量（`Output::set_volume`）: WASAPI 共有モードは、Windows の音量ミキサーのこのアプリの音量（既定のオーディオセッションの
//! `ISimpleAudioVolume`）を変える（再生中は少しずつ。`volume` を参照。変え終わればサンプルはそのまま）。プラグインの出力は、対応するもの（LTV 1.7 の `set_volume`）だけ出力の側で変える。
//! 排他モード（ミキサーを通らない）・ASIO・対応しないプラグインは false を返し、呼ぶ側がサンプルに掛ける

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use lemonteavideo_media::asio;

/// 出力の方式
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OutputMode {
    /// WASAPI 共有モード（既定）
    #[default]
    Shared,
    /// WASAPI 排他モード
    Exclusive,
    /// プラグインの出力（LTV）
    Plugin,
    /// ASIO のドライバー
    Asio,
}

impl OutputMode {
    /// WASAPI のもの（いつも選べる。排他モードのない版では、共有モードだけ）
    pub const ALL: &[OutputMode] = if lemonteavideo_core::edition::EXCLUSIVE_AUDIO { &[OutputMode::Shared, OutputMode::Exclusive] } else { &[OutputMode::Shared] };
    pub const KEY: &'static str = "audio_output_mode";

    pub fn as_str(self) -> &'static str {
        match self {
            OutputMode::Shared => "wasapi_shared",
            OutputMode::Exclusive => "wasapi_exclusive",
            OutputMode::Plugin => "ltv_plugin",
            OutputMode::Asio => "asio",
        }
    }

    pub fn from_str(s: &str) -> Self {
        Self::ALL.iter().copied().chain([OutputMode::Plugin, OutputMode::Asio]).find(|v| v.as_str() == s).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            OutputMode::Shared if lemonteavideo_core::edition::LEGACY => "DirectSound",
            OutputMode::Shared => tr!("WASAPI 共有モード (既定)"),
            OutputMode::Exclusive => tr!("WASAPI 排他モード"),
            // 環境設定では、代わりにプラグインが決めた方式の名前を並べる（`plugin_output_methods`）
            OutputMode::Plugin => tr!("プラグインの出力 (LTV)"),
            OutputMode::Asio => "ASIO®",
        }
    }

    /// 機器の欄の値 `device`（`speaker::devices` のもの）に合う方式
    pub fn of_device(device: &str) -> Self {
        if asio::parse(device).is_some() {
            OutputMode::Asio
        } else if parse_plugin_device(device).is_some() {
            OutputMode::Plugin
        } else {
            OutputMode::Shared
        }
    }

    /// 占有などのために、開くときのサンプリングレートをタイムラインに合わせる方式か（曲やタイムラインのレートが変わったら、開き直す）
    pub fn follows_rate(self) -> bool {
        matches!(self, OutputMode::Exclusive | OutputMode::Asio)
    }
}

/// ASIO の説明（環境設定の「出力の方式」）
pub fn asio_note() -> &'static str {
    tr!("ASIO のドライバーで、Windows のミキサーを通さずに鳴らします。使っている間は、ほかのアプリの音が鳴らないことがあります (ドライバーによります)。
サンプリングレートは、編集しているもの (タイムラインや曲) に合わせます (ドライバーが受け付けなければ、ドライバーのもの)。ドライバーは別のプログラムで動かすので、ドライバーが落ちても、このアプリは落ちません。
開けないときは、共有モードで鳴らして理由を出します")
}

/// 出力の設定（方式とデバイス）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputSettings {
    pub mode: OutputMode,
    /// WASAPI のエンドポイントの ID。空なら既定のデバイス（プラグインの出力は `plugin_device`、ASIO は `asio::device` の形）
    pub device: String,
}

impl OutputSettings {
    pub const DEVICE_KEY: &'static str = "audio_output_device";
    /// 方式ごとに、最後に選んでいた機器
    const LAST_KEY: &'static str = "audio_output_last";

    /// ほかの方式に替える前に、選んでいた機器を覚える（`back` で戻す）
    pub fn leave(device: &str) {
        lemonteavideo_media::ffmpeg_exe::edit_setting(Self::LAST_KEY, |old| {
            let mut all = old.clone().filter(|v| v.is_object()).unwrap_or_default();
            all[OutputMode::of_device(device).as_str()] = device.into();
            if let Some((plugin, _)) = parse_plugin_device(device) {
                all[plugin] = device.into();
            }
            (old.as_ref() != Some(&all)).then_some(all)
        });
    }

    /// 出力のプラグイン `id` で、最後に選んでいた機器
    pub fn back_to(id: &str) -> Option<String> {
        Self::there(OutputMode::Plugin, id)
    }

    /// 方式 `mode` で、最後に選んでいた機器（今はないものなら None）
    pub fn back(mode: OutputMode) -> Option<String> {
        Self::there(mode, if mode == OutputMode::Exclusive { OutputMode::Shared } else { mode }.as_str())
    }

    fn there(mode: OutputMode, key: &str) -> Option<String> {
        let d = lemonteavideo_media::ffmpeg_exe::read_setting(Self::LAST_KEY)?[key].as_str()?.to_string();
        let there = match mode {
            OutputMode::Asio => asio::drivers().iter().any(|x| asio::device(&x.0) == d),
            OutputMode::Plugin => plugin_outputs().iter().any(|(p, v)| v.as_ref().is_ok_and(|v| v.iter().any(|x| plugin_device(&p.id, &x.id) == d))),
            _ => d.is_empty() || list_devices().iter().any(|x| x.id == d),
        };
        there.then_some(d)
    }

    /// 設定ファイルから読む（無ければ既定: 共有モード・既定のデバイス）
    pub fn load() -> Self {
        let get = |k: &str| lemonteavideo_media::ffmpeg_exe::read_setting(k).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        let s = OutputSettings { mode: OutputMode::from_str(&get(OutputMode::KEY)), device: get(Self::DEVICE_KEY) };
        // 自動の試験では、使っている人の選んだ機器を開かない（`usual`）。試験の機器・偽のドライバー・わざわざ渡したプラグイン（LTV_TEST_OUTPUT）はよい
        if std::env::var_os("LEMONTEAVIDEO_AUDIO_DEVICE").is_none() || s.device.is_empty() || s.device == usual("", false) || s.device.starts_with("asio:fake:") || std::env::var_os("LTV_TEST_OUTPUT").is_some() {
            return s;
        }
        Default::default()
    }
}

/// 出力のデバイス
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// WASAPI のエンドポイントの ID（設定に保存する値）
    pub id: String,
    /// 画面に出す名前
    pub name: String,
}

/// 出力のデバイスの一覧（WASAPI の有効なエンドポイント。共有・排他で同じ）
pub fn list_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let Ok(devs) = host.output_devices() else { return Vec::new() };
    devs.filter_map(|d| device_info(&d)).collect()
}

pub(crate) fn device_info(d: &cpal::Device) -> Option<DeviceInfo> {
    Some(DeviceInfo { id: d.id().ok()?.id().to_string(), name: device_name(d) })
}

/// Windows の既定の出力デバイスの名前
pub fn default_device_name() -> Option<String> {
    match usual("", false) {
        "" => cpal::default_host().default_output_device().map(|d| device_name(&d)),
        id => list_devices().into_iter().find(|d| d.id == id).map(|d| d.name),
    }
}

/// 確かめ用に決めた機器がないときの番号（どの機器の番号とも違う）
const NO_DEVICE: &str = "none";

/// 開く機器の番号。空（既定のデバイス）のとき、確かめ用の環境変数 `LEMONTEAVIDEO_AUDIO_DEVICE` に名前の一部（仮想オーディオデバイスの
/// `CABLE` など）があれば、名前にそれを含む機器にする（出力と入力で別々に探す。なければ、機器がないものとして扱う）。
/// 自動の試験が、使っている人のサウンドカードを開かないように（2026-12 に 2 回、試験をしている間に、サウンドカードの再生が止まったままになった）
pub(crate) fn usual(id: &str, input: bool) -> &str {
    static SET: std::sync::OnceLock<Option<[String; 2]>> = std::sync::OnceLock::new();
    let set = SET.get_or_init(|| {
        let name = std::env::var("LEMONTEAVIDEO_AUDIO_DEVICE").ok().filter(|n| !n.is_empty())?;
        let find = |v: Vec<DeviceInfo>| v.into_iter().find(|d| d.name.contains(&name)).map_or_else(|| NO_DEVICE.to_string(), |d| d.id);
        Some([find(list_devices()), find(crate::input::list_devices())])
    });
    match set {
        Some(s) if id.is_empty() => &s[input as usize],
        _ => id,
    }
}

fn device_name(d: &cpal::Device) -> String {
    d.description().map(|x| x.name().to_string()).unwrap_or_default()
}

/// デバイスに渡す音を書くコールバック（f32 のインターリーブ。長さは フレーム数 × チャンネル数）
pub type Callback = Box<dyn FnMut(&mut [f32]) + Send + 'static>;

/// 出力が動いているかの印（音声のスレッドが書き、`Output::lost` が見る）
#[derive(Default)]
pub(crate) struct Health {
    /// 機器が使えなくなった
    dead: std::sync::atomic::AtomicBool,
    /// 音を頼まれた回数
    beat: std::sync::atomic::AtomicU64,
    /// 渡した音が耳に届くまでの、見積もり（フレーム。共有モードと排他モード）
    wait: std::sync::atomic::AtomicU32,
}

/// 開いた出力。落とすと止まる
pub struct Output {
    _stream: Stream,
    health: std::sync::Arc<Health>,
    /// 前に見た `Health::beat` と、それが変わったのを見た時刻
    seen: std::sync::Mutex<(u64, std::time::Instant)>,
    /// WASAPI 共有モード: このアプリの音量（音量ミキサーに出るもの）
    session: Option<std::sync::Arc<dyn crate::volume::MixerVolume>>,
    pub sample_rate: u32,
    pub channels: usize,
    pub device_name: String,
    /// 実際に鳴らしている方式（排他モードで開けなければ共有モード）
    pub mode: OutputMode,
    /// 機器に渡している形式（例: "48 kHz / 32-bit float / 2ch"）
    pub format: String,
    /// 設定どおりに開けなかった理由（共有モードに戻した・既定のデバイスにした）
    pub warning: Option<String>,
}

#[allow(dead_code)]
enum Stream {
    Cpal(cpal::Stream),
    Plugin(lemonteavideo_plugin::ltv::AudioOutputStream),
    Asio(asio::Stream),
    #[cfg(all(windows, not(ltv_legacy)))]
    Exclusive(exclusive::ExclusiveStream),
}

/// 素材のサンプルの形式（ビットパーフェクトのタイムラインで、出力をそれに近づける）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceSample {
    /// 有効なビット数（8 / 16 / 24 / 32 / 64）
    pub bits: u16,
    pub float: bool,
}

impl Output {
    /// 機器が使えなくなって鳴らせなくなったか（外した・Windows の設定で形式を変えた。開き直すまで鳴らない）。
    /// 共有モードでは、知らせがなくても音を頼まれなくなって 1.5 秒たてばそうみなす（ときどき呼ぶ）
    pub fn lost(&self) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        if self.health.dead.load(Relaxed) || matches!(&self._stream, Stream::Asio(s) if s.lost()) {
            return true;
        }
        if !matches!(self._stream, Stream::Cpal(_)) {
            return false;
        }
        let n = self.health.beat.load(Relaxed);
        let mut s = self.seen.lock().unwrap();
        if s.0 != n || n == 0 {
            *s = (n, std::time::Instant::now());
            return false;
        }
        s.1.elapsed().as_secs_f64() > 1.5
    }

    /// 再生の音量（倍率 0〜1）を出力の側で変える。変えたら true（サンプルには掛けない）。
    /// false なら、呼ぶ側がサンプルに掛ける（排他モード・音量に対応しないプラグイン・ミキサーの音量を開けなかったとき）
    pub fn set_volume(&self, gain: f32) -> bool {
        let gain = if gain.is_finite() { gain.clamp(0.0, 1.0) } else { 1.0 };
        match &self._stream {
            Stream::Plugin(s) => s.set_volume(gain),
            Stream::Cpal(_) => self.session.as_ref().is_some_and(|v| v.set(gain)),
            _ => false,
        }
    }

    /// 出力の側の今の音量（倍率）。ミキサーなど外で変えられたときに、音量のバーを合わせる。出力の側で音量を持たなければ None
    pub fn volume(&self) -> Option<f32> {
        match &self._stream {
            Stream::Plugin(s) => s.volume(),
            Stream::Cpal(_) => self.session.as_ref().and_then(|v| v.get()),
            _ => None,
        }
    }

    /// WASAPI 共有モードの、ミキサーのこのアプリの音量（再生中は `volume::Glide` で少しずつ変える）
    pub(crate) fn mixer_volume(&self) -> Option<std::sync::Arc<dyn crate::volume::MixerVolume>> {
        self.session.clone()
    }

    /// 出力の遅れ（渡した音が耳に届くまでのフレーム数。`sample_rate` で）。今はプラグインの出力と ASIO だけが答え、ほかは 0
    pub fn latency_frames(&self) -> u32 {
        match &self._stream {
            Stream::Plugin(s) => s.latency_frames(),
            Stream::Asio(s) => s.latency(),
            _ => 0,
        }
    }
}

impl Output {
    /// 渡した音が耳に届くまでの、だいたいの長さ（フレーム）。`latency_frames` と違って、共有モードと排他モードでも答える
    /// （音声編集の再生位置と、弾いた音符の位置に使う。Bluetooth などの、OS に分からない遅れは入らない）
    pub fn delay_frames(&self) -> u32 {
        match &self._stream {
            Stream::Plugin(_) | Stream::Asio(_) => self.latency_frames(),
            _ => self.health.wait.load(std::sync::atomic::Ordering::Relaxed),
        }
    }
}

impl SourceSample {
    pub fn label(self) -> String {
        format!("{}-bit {}", self.bits, if self.float { "float" } else { tr!("整数") })
    }
}

/// 出力に望む形式（排他モードと ASIO でだけ効く。共有モードは Windows の設定の形式のまま）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Preference {
    /// 使いたいサンプリングレート（タイムラインのレート）
    pub rate: Option<u32>,
    /// ビットパーフェクトのタイムライン: レートも形式も、デバイスが受け付ける中で素材に一番近いものにする
    pub bit_perfect: bool,
    /// ビットパーフェクトのときの素材の形式（素材がそろっていなければ None）
    pub sample: Option<SourceSample>,
}

/// 設定どおりに出力を開く。`pref` は排他モードで使いたいレート・形式（タイムラインのもの。ビットパーフェクトなら素材のもの）。
/// `make_cb` はサンプリングレートとチャンネル数を受け取ってコールバックを作る（共有モードに戻すときなど、何度か呼ぶことがある）。
/// どの方式でも開けなければ None
pub fn open(settings: &OutputSettings, pref: &Preference, make_cb: &dyn Fn(u32, usize) -> Callback) -> Option<Output> {
    // 鳴らすコールバックを呼ぶスレッド（共有モードの cpal・排他モード・出力のプラグインが作るもの）は、最初に呼ばれたときに
    // 前面の候補に載せる（遅れに弱いので LP E コアなどに載らないように。載せ分けをするときだけ）
    let placed = |rate: u32, ch: usize| -> Callback {
        let mut cb = make_cb(rate, ch);
        Box::new(move |buf: &mut [f32]| {
            lemonteavideo_media::cpu::place_thread_once(lemonteavideo_media::cpu::Work::Foreground);
            cb(buf)
        })
    };
    let make_cb: &dyn Fn(u32, usize) -> Callback = &placed;
    // （プラグインの出力と ASIO の `device` は WASAPI の番号ではない。開けなければ既定のデバイスへ）
    let id = usual(if matches!(settings.mode, OutputMode::Plugin | OutputMode::Asio) { "" } else { &settings.device }, false);
    let health = std::sync::Arc::new(Health::default());
    let mut warning = None;
    // 閉じたばかりの ASIO のドライバーが、同じ機器を占有していることがある（同じドライバーを開くなら、続けて使うので残す）
    asio::release((settings.mode == OutputMode::Asio).then(|| asio::parse(&settings.device)).flatten());
    if settings.mode == OutputMode::Plugin {
        match open_plugin(&settings.device, pref, make_cb) {
            Ok(o) => return Some(o),
            Err(e) => warning = Some(tf!("プラグインの出力で開けなかったため、共有モードで鳴らしています: {e}")),
        }
    }
    if settings.mode == OutputMode::Asio {
        match open_asio(&settings.device, pref, make_cb) {
            Ok(o) => return Some(o),
            Err(e) => {
                warning = Some(tf!("ASIO で開けなかったため、共有モードで鳴らしています: {e}"));
                asio::release(None);
            }
        }
    }
    #[cfg(all(windows, not(ltv_legacy)))]
    if settings.mode == OutputMode::Exclusive {
        match exclusive::ExclusiveStream::open(id, *pref, make_cb, health.clone()) {
            Ok((s, info)) => {
                let name = list_devices().into_iter().find(|d| d.id == info.device_id).map(|d| d.name).unwrap_or_default();
                let same = info.rate == pref.rate.unwrap_or(info.rate) && pref.sample.is_some_and(|x| info.pcm.matches(x));
                let warning = not_exact(pref, same);
                return Some(Output { _stream: Stream::Exclusive(s), health, seen: new_seen(), session: None, sample_rate: info.rate, channels: info.channels, device_name: name, mode: OutputMode::Exclusive, format: info.format, warning });
            }
            Err(e) => warning = Some(tf!("排他モードで開けなかったため、共有モードで鳴らしています: {e}")),
        }
    }
    let host = cpal::default_host();
    let find = |id: &str| host.output_devices().ok().and_then(|mut it| it.find(|d| d.id().is_ok_and(|i| i.id() == id)));
    let mut device = None;
    if !id.is_empty() {
        device = find(id);
        if id == NO_DEVICE {
            return None;
        }
        if device.is_none() {
            let w = tr!("選んだ出力デバイスが見つからないため、既定のデバイスで鳴らしています").to_string();
            warning = Some(match warning {
                Some(x) => format!("{x}\n{w}"),
                None => w,
            });
        }
    }
    // （試験では、既定のデバイスの代わりに、試験の機器を。`usual`）
    let device = match (device, usual("", false)) {
        (Some(d), _) => d,
        (None, "") => host.default_output_device()?,
        (None, id) => find(id)?,
    };
    let config = device.default_output_config().ok()?;
    let sr = config.sample_rate();
    let channels = config.channels() as usize;
    let fmt = config.sample_format();
    let stream_config: cpal::StreamConfig = config.into();
    let cb = make_cb(sr, channels);
    let stream = match fmt {
        cpal::SampleFormat::F32 => build_cpal::<f32>(&device, &stream_config, cb, health.clone()),
        cpal::SampleFormat::I32 => build_cpal::<i32>(&device, &stream_config, cb, health.clone()),
        cpal::SampleFormat::I24 => build_cpal::<cpal::I24>(&device, &stream_config, cb, health.clone()),
        cpal::SampleFormat::I16 => build_cpal::<i16>(&device, &stream_config, cb, health.clone()),
        cpal::SampleFormat::F64 => build_cpal::<f64>(&device, &stream_config, cb, health.clone()),
        _ => None,
    }?;
    stream.play().ok()?;
    // ビットパーフェクト: 共有モードでは形式を選べないので、違えば排他モードを案内する
    let same = pref.rate.is_none_or(|r| r == sr)
        && pref.sample.is_some_and(|x| match fmt {
            cpal::SampleFormat::F32 => x.float && x.bits == 32,
            cpal::SampleFormat::I32 => !x.float && x.bits == 32,
            cpal::SampleFormat::I24 => !x.float && x.bits == 24,
            cpal::SampleFormat::I16 => !x.float && x.bits == 16,
            _ => false,
        });
    if pref.bit_perfect && !same {
        let w = bit_perfect_note(pref, false);
        warning = Some(match warning {
            Some(x) => format!("{x}\n{w}"),
            None => w,
        });
    }
    // このアプリの音量 (音量ミキサーのもの)。cpal は既定のセッションで開くので、同じデバイスの既定のセッションの音量を使う
    #[cfg(all(windows, not(ltv_legacy)))]
    let session = session::SessionVolume::open(&device.id().map(|i| i.id().to_string()).unwrap_or_default())
        .map(|v| std::sync::Arc::new(v) as std::sync::Arc<dyn crate::volume::MixerVolume>);
    #[cfg(any(not(windows), ltv_legacy))]
    let session = None;
    Some(Output {
        _stream: Stream::Cpal(stream),
        health,
        seen: new_seen(),
        session,
        sample_rate: sr,
        channels,
        device_name: device_name(&device),
        mode: OutputMode::Shared,
        format: format!("{} / {} / {channels}ch", rate_label(sr), format_label(fmt)),
        warning,
    })
}

pub use lemonteavideo_plugin::outputs::{device as plugin_device, list as plugin_outputs, methods as plugin_output_methods, parse as parse_plugin_device};

/// 出力のプラグインの `device`（`plugin_device` の形）を開いて、鳴らし始める。`rate` は望むサンプリングレート
pub(crate) fn plugin_stream(device: &str, rate: u32, make_cb: &dyn Fn(u32, usize) -> Callback) -> Result<lemonteavideo_plugin::ltv::AudioOutputStream, String> {
    let (pid, dev) = parse_plugin_device(device).ok_or(tr!("出力のプラグインを選んでいません"))?;
    let info = lemonteavideo_plugin::registry::loadable(&pid)?;
    let cfg = lemonteavideo_plugin::registry::catalog().config.setting(&pid);
    lemonteavideo_plugin::ltv::AudioOutputStream::open(&info.path, pid.trim_start_matches("ltv:"), &dev, &cfg.params, &cfg.text, (rate, 2), &|r, c| make_cb(r, c))
}

fn open_plugin(device: &str, pref: &Preference, make_cb: &dyn Fn(u32, usize) -> Callback) -> Result<Output, String> {
    let s = plugin_stream(device, pref.rate.unwrap_or(48000), make_cb)?;
    let (pid, dev) = parse_plugin_device(device).ok_or(tr!("出力のプラグインを選んでいません"))?;
    let (info, local) = (lemonteavideo_plugin::registry::loadable(&pid)?, pid.trim_start_matches("ltv:"));
    let (sr, ch) = (s.sample_rate, s.channels);
    let name = lemonteavideo_plugin::ltv::list_devices(&info.path, local).ok().and_then(|v| v.into_iter().find(|d| d.id == dev)).map(|d| d.name).unwrap_or(dev);
    let method = lemonteavideo_plugin::ltv::output_name(&info.path, local).unwrap_or_else(|_| info.name.clone());
    let warning = pref.bit_perfect.then(|| tr!("ビットパーフェクトのタイムライン: プラグインの出力には 32-bit float で渡します (形式を変えるかはプラグインしだい)").to_string());
    Ok(Output {
        _stream: Stream::Plugin(s),
        health: Default::default(),
        seen: new_seen(),
        session: None,
        sample_rate: sr, channels: ch, device_name: format!("{method} / {name}"), mode: OutputMode::Plugin, format: format!("{} / 32-bit float / {ch}ch", rate_label(sr)), warning })
}

fn open_asio(device: &str, pref: &Preference, make_cb: &dyn Fn(u32, usize) -> Callback) -> Result<Output, String> {
    let key = asio::parse(device).ok_or(tr!("ASIO のドライバーを選んでいません"))?;
    let rates = if pref.bit_perfect { rate_candidates(pref, 0) } else { pref.rate.into_iter().collect() };
    let s = asio::Stream::open(key, &rates, false, make_cb)?;
    let asio::Opened { rate, channels, bits, float } = s.opened;
    // 素材の値がそのまま入る形式か（整数は、同じかそれより多いビット。32-bit float には 24-bit まで）
    let whole = |x: SourceSample| if x.float { float && bits >= x.bits } else { bits >= x.bits + if float { 8 } else { 0 } };
    let same = rate == pref.rate.unwrap_or(rate) && pref.sample.is_some_and(whole);
    let kind = match (bits, float) {
        (b, true) => format!("{b}-bit float"),
        (16, _) => PcmFormat::I16.label().into(),
        (24, _) => PcmFormat::I24.label().into(),
        (32, _) => PcmFormat::I32.label().into(),
        (b, _) => tf!("{b}-bit 整数"),
    };
    Ok(Output {
        _stream: Stream::Asio(s),
        health: Default::default(),
        seen: new_seen(),
        session: None,
        sample_rate: rate,
        channels,
        device_name: asio::name(key),
        mode: OutputMode::Asio,
        format: format!("{} / {kind} / {channels}ch", rate_label(rate)),
        warning: not_exact(pref, same),
    })
}

fn new_seen() -> std::sync::Mutex<(u64, std::time::Instant)> {
    std::sync::Mutex::new((0, std::time::Instant::now()))
}

/// 機器に渡す値に収める（プラグインなどの異常値 (NaN・無限大) は無音に: Windows のミキサーに渡すと、PC 全体の音が乱れることがある）
pub(crate) fn safe(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
}

/// ビットパーフェクトのタイムラインで、素材の値がそのまま鳴らないときの注意（排他モードと ASIO）。`same` は、素材の値がそのまま入る形式で開けたか
fn not_exact(pref: &Preference, same: bool) -> Option<String> {
    if !pref.bit_perfect {
        return None;
    }
    // 再生は f32 で渡すので、32-bit 整数と 64-bit float の下の桁は丸まる
    match pref.sample.filter(|_| same) {
        None => Some(bit_perfect_note(pref, true)),
        Some(x) if x.bits > if x.float { 32 } else { 24 } => Some(tf!("ビットパーフェクトのタイムライン: 再生は 32-bit float で行うため、素材 ({}) の細かい桁を丸めて鳴らしています (書き出しは、素材のまま)", x.label())),
        Some(_) => None,
    }
}

/// ビットパーフェクトのタイムラインで、出力が素材の形式と違うときの注意
fn bit_perfect_note(pref: &Preference, exclusive: bool) -> String {
    let src = match (pref.sample, pref.rate) {
        (Some(x), Some(r)) => format!("{} / {}", x.label(), rate_label(r)),
        // 素材の形式が決まらない（タイムラインの上に書き出せない箇所の一覧が出ている）
        (None, r) => {
            let r = r.map(|r| format!(" ({})", rate_label(r))).unwrap_or_default();
            return tf!("ビットパーフェクトのタイムライン: 書き出せない箇所があるため素材の形式を決められず、タイムラインのサンプリングレート{r}で鳴らしています (タイムラインの上の一覧を見てください)");
        }
        (Some(x), None) => x.label(),
    };
    if exclusive {
        tf!("ビットパーフェクトのタイムライン: 素材の形式 ({src}) をこのデバイスが受け付けないため、一番近い形式で鳴らしています")
    } else {
        tf!("ビットパーフェクトのタイムライン: 共有モードでは Windows の設定の形式で鳴らします。素材の形式 ({src}) に合わせて鳴らすには、出力の方式を排他モードにしてください")
    }
}

fn build_cpal<T: cpal::SizedSample + cpal::FromSample<f32> + Send + 'static>(device: &cpal::Device, config: &cpal::StreamConfig, mut cb: Callback, health: std::sync::Arc<Health>) -> Option<cpal::Stream> {
    use std::sync::atomic::Ordering::Relaxed;
    let mut buf: Vec<f32> = Vec::new();
    let (h, rate) = (health.clone(), config.sample_rate as f64);
    let mut first = true;
    device
        .build_output_stream(
            config.clone(),
            move |data: &mut [T], info| {
                // cpal は、このスレッドの優先度を上げない（通常のままだと、CPU が混んでいるときに取りに来るのが遅れて、音が途切れる）
                if std::mem::take(&mut first) {
                    lemonteavideo_media::cpu::pro_audio();
                }
                h.beat.fetch_add(1, Relaxed);
                let t = info.timestamp();
                h.wait.store((t.playback.saturating_duration_since(t.callback).as_secs_f64().min(1.0) * rate) as u32, Relaxed);
                buf.clear();
                buf.resize(data.len(), 0.0);
                cb(&mut buf);
                for (d, s) in data.iter_mut().zip(&buf) {
                    *d = T::from_sample(safe(*s));
                }
            },
            move |e| {
                eprintln!("audio error: {e}");
                if matches!(e.kind(), cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::HostUnavailable) {
                    health.dead.store(true, Relaxed);
                }
            },
            None,
        )
        .ok()
}

/// "48 kHz" / "44.1 kHz"
pub fn rate_label(sr: u32) -> String {
    if sr % 1000 == 0 { format!("{} kHz", sr / 1000) } else { format!("{} kHz", sr as f64 / 1000.0) }
}

fn format_label(f: cpal::SampleFormat) -> &'static str {
    match f {
        cpal::SampleFormat::F32 => "32-bit float",
        cpal::SampleFormat::F64 => "64-bit float",
        cpal::SampleFormat::I32 => tr!("32-bit 整数"),
        cpal::SampleFormat::I24 => tr!("24-bit 整数"),
        cpal::SampleFormat::I16 => tr!("16-bit 整数"),
        _ => tr!("その他"),
    }
}

/// 排他モードで機器に渡す形式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum PcmFormat {
    F32,
    I32,
    /// 32-bit の入れ物に 24-bit（上位の 24-bit を使う）
    I24In32,
    /// 3 バイトに詰めた 24-bit
    I24,
    I16,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl PcmFormat {
    const ALL: [PcmFormat; 5] = [PcmFormat::F32, PcmFormat::I32, PcmFormat::I24In32, PcmFormat::I24, PcmFormat::I16];

    /// (入れ物のビット数, 有効なビット数)
    pub(crate) fn bits(self) -> (u16, u16) {
        match self {
            PcmFormat::F32 | PcmFormat::I32 => (32, 32),
            PcmFormat::I24In32 => (32, 24),
            PcmFormat::I24 => (24, 24),
            PcmFormat::I16 => (16, 16),
        }
    }

    /// 素材の形式とビットが同じか（24-bit は入れ物が 3 バイトでも 4 バイトでも同じ）
    fn matches(self, x: SourceSample) -> bool {
        match self {
            PcmFormat::F32 => x.float && x.bits == 32,
            _ => !x.float && self.bits().1 == x.bits,
        }
    }

    /// 精度（float は 32-bit の整数と同じに数える）
    fn precision(self) -> u16 {
        self.bits().1
    }

    /// 試す順: ビットパーフェクトなら素材に近い順（同じもの → 素材より多いビットの少ない順 → 少ないビットの多い順）
    fn candidates(pref: &Preference) -> Vec<PcmFormat> {
        let mut v = PcmFormat::ALL.to_vec();
        if let (true, Some(x)) = (pref.bit_perfect, pref.sample) {
            v.sort_by_key(|f| {
                let p = f.precision();
                // 同じビットなら、素材と同じ種類 (float / 整数) を先に
                let kind = (*f == PcmFormat::F32) != x.float;
                let lack = p < x.bits.min(32);
                (!f.matches(x), lack, if lack { x.bits - p } else { p - x.bits.min(32) }, kind)
            });
        }
        v
    }

    fn label(self) -> &'static str {
        match self {
            PcmFormat::F32 => "32-bit float",
            PcmFormat::I32 => tr!("32-bit 整数"),
            PcmFormat::I24In32 => tr!("24-bit 整数 (32-bit コンテナ)"),
            PcmFormat::I24 => tr!("24-bit 整数"),
            PcmFormat::I16 => tr!("16-bit 整数"),
        }
    }

    /// f32（-1〜1）を機器の形式のバイト列にする（`out` は 標本の数 × 入れ物のバイト数）。
    /// 整数は 2 の (ビット数 - 1) 乗を掛けて、上は最大の値で止める（素材の整数を f32 にしたもの (÷ 2 の累乗) が元の値に戻る）
    fn write(self, src: &[f32], out: &mut [u8]) {
        let q = |v: f32, full: f64| (v as f64 * full).round().clamp(-full, full - 1.0) as i64;
        match self {
            PcmFormat::F32 => {
                for (s, o) in src.iter().zip(out.chunks_exact_mut(4)) {
                    o.copy_from_slice(&safe(*s).to_le_bytes());
                }
            }
            PcmFormat::I32 => {
                for (s, o) in src.iter().zip(out.chunks_exact_mut(4)) {
                    o.copy_from_slice(&(q(*s, 2147483648.0) as i32).to_le_bytes());
                }
            }
            PcmFormat::I24In32 => {
                for (s, o) in src.iter().zip(out.chunks_exact_mut(4)) {
                    o.copy_from_slice(&((q(*s, 8388608.0) as i32) << 8).to_le_bytes());
                }
            }
            PcmFormat::I24 => {
                for (s, o) in src.iter().zip(out.chunks_exact_mut(3)) {
                    o.copy_from_slice(&(q(*s, 8388608.0) as i32).to_le_bytes()[..3]);
                }
            }
            PcmFormat::I16 => {
                for (s, o) in src.iter().zip(out.chunks_exact_mut(2)) {
                    o.copy_from_slice(&(q(*s, 32768.0) as i16).to_le_bytes());
                }
            }
        }
    }
}

/// 排他モードで試すサンプリングレートの順（使いたいレート → Windows の設定のレート → よく使うレート）。
/// ビットパーフェクトなら、使いたいレートに近い順（同じくらいなら高い方）
#[cfg_attr(not(windows), allow(dead_code))]
fn rate_candidates(pref: &Preference, mix: u32) -> Vec<u32> {
    let mut v = Vec::new();
    for r in pref.rate.into_iter().chain([mix, 48000, 44100, 96000, 88200, 192000, 176400, 32000, 384000, 352800, 22050, 16000]) {
        if r > 0 && !v.contains(&r) {
            v.push(r);
        }
    }
    if let (true, Some(t)) = (pref.bit_perfect, pref.rate) {
        v.sort_by_key(|&r| (r.abs_diff(t), std::cmp::Reverse(r)));
    }
    v
}

/// WASAPI 共有モードの、このアプリの音量（Windows の音量ミキサーに出る、既定のオーディオセッションの音量）
#[cfg(all(windows, not(ltv_legacy)))]
mod session {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::*;

    pub struct SessionVolume(ISimpleAudioVolume);

    // WASAPI のセッションのオブジェクトは、どのスレッドから呼んでもよい (フリースレッド)
    unsafe impl Send for SessionVolume {}
    unsafe impl Sync for SessionVolume {}

    impl SessionVolume {
        /// `device_id` (WASAPI のエンドポイントの ID。空なら既定のデバイス) の、このプロセスの既定のセッションの音量
        pub fn open(device_id: &str) -> Option<SessionVolume> {
            let device_id = super::usual(device_id, false);
            unsafe {
                // 呼んだスレッドで COM が始まっていなければ始める (画面のスレッドは始まっている: 違うモードと言われても使える)
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
                let dev = if device_id.is_empty() { en.GetDefaultAudioEndpoint(eRender, eConsole) } else { en.GetDevice(PCWSTR(HSTRING::from(device_id).as_ptr())) }.ok()?;
                let mgr: IAudioSessionManager = dev.Activate(CLSCTX_ALL, None).ok()?;
                mgr.GetSimpleAudioVolume(None, 0).ok().map(SessionVolume)
            }
        }
    }

    impl crate::volume::MixerVolume for SessionVolume {
        /// 音の倍率 `gain` (振幅) にする。Windows はこの値をそのまま振幅に掛ける (0.5 で -6 dB・0.1 で -20 dB)。
        /// 測るときは別のプロセスで録る: 同じプロセスのループバックは同じセッションに入り、音量が 2 回掛かって見える
        fn set(&self, gain: f32) -> bool {
            unsafe { self.0.SetMasterVolume(gain.clamp(0.0, 1.0), std::ptr::null()).is_ok() }
        }

        /// 今の音の倍率 (振幅)
        fn get(&self) -> Option<f32> {
            unsafe { self.0.GetMasterVolume().ok() }
        }
    }
}

#[cfg(all(windows, not(ltv_legacy)))]
pub(crate) mod exclusive {
    use super::{Callback, PcmFormat};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::*;
    use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
    use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};

    pub struct Info {
        pub pcm: PcmFormat,
        pub rate: u32,
        pub channels: usize,
        pub format: String,
        pub device_id: String,
    }

    pub struct ExclusiveStream {
        quit: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for ExclusiveStream {
        fn drop(&mut self) {
            self.quit.store(true, Ordering::Release);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// 開いたクライアント（音声のスレッドの中だけで使う）
    struct Opened {
        client: IAudioClient,
        render: IAudioRenderClient,
        event: HANDLE,
        frames: u32,
        fmt: PcmFormat,
        rate: u32,
        channels: usize,
    }

    impl ExclusiveStream {
        /// 排他モードで開く。失敗したら理由（画面に出す文）を返す
        pub fn open(device: &str, preferred: super::Preference, make_cb: &dyn Fn(u32, usize) -> Callback, health: Arc<super::Health>) -> Result<(ExclusiveStream, Info), String> {
            let (info_tx, info_rx) = mpsc::channel::<Result<Info, String>>();
            let (cb_tx, cb_rx) = mpsc::channel::<Callback>();
            let quit = Arc::new(AtomicBool::new(false));
            let q = quit.clone();
            let device = device.to_string();
            let thread = std::thread::Builder::new()
                .name("audio-exclusive".into())
                .spawn(move || {
                    unsafe {
                        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    }
                    let opened = match unsafe { init(&device, preferred) } {
                        Ok(o) => o,
                        Err(e) => {
                            let _ = info_tx.send(Err(e));
                            return;
                        }
                    };
                    let id = unsafe { device_id(&device) };
                    let _ = info_tx.send(Ok(Info {
                        pcm: opened.fmt,
                        rate: opened.rate,
                        channels: opened.channels,
                        format: format!("{} / {} / {}ch", super::rate_label(opened.rate), opened.fmt.label(), opened.channels),
                        device_id: id,
                    }));
                    let Ok(cb) = cb_rx.recv() else {
                        unsafe {
                            let _ = CloseHandle(opened.event);
                        }
                        return;
                    };
                    unsafe { run(opened, cb, &q, &health) };
                })
                .map_err(|e| e.to_string())?;
            match info_rx.recv() {
                Ok(Ok(info)) => {
                    let _ = cb_tx.send(make_cb(info.rate, info.channels));
                    Ok((ExclusiveStream { quit, thread: Some(thread) }, info))
                }
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(_) => {
                    let _ = thread.join();
                    Err(tr!("音声のスレッドが止まりました").into())
                }
            }
        }
    }

    unsafe fn get_device(id: &str) -> windows::core::Result<IMMDevice> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let id = super::usual(id, false);
            if id.is_empty() { en.GetDefaultAudioEndpoint(eRender, eConsole) } else { en.GetDevice(PCWSTR(HSTRING::from(id).as_ptr())) }
        }
    }

    /// 実際に開いたデバイスの ID（既定のデバイスなら、その ID）
    unsafe fn device_id(id: &str) -> String {
        unsafe {
            let Ok(d) = get_device(id) else { return id.to_string() };
            match d.GetId() {
                Ok(p) => {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as _));
                    s
                }
                Err(_) => id.to_string(),
            }
        }
    }

    pub(crate) fn wave_format(rate: u32, channels: u16, fmt: PcmFormat, mask: u32) -> WAVEFORMATEXTENSIBLE {
        let (container, valid) = fmt.bits();
        let block = channels * container / 8;
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                nChannels: channels,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * block as u32,
                nBlockAlign: block,
                wBitsPerSample: container,
                cbSize: (std::mem::size_of::<WAVEFORMATEXTENSIBLE>() - std::mem::size_of::<WAVEFORMATEX>()) as u16,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: valid },
            dwChannelMask: mask,
            SubFormat: if fmt == PcmFormat::F32 { KSDATAFORMAT_SUBTYPE_IEEE_FLOAT } else { KSDATAFORMAT_SUBTYPE_PCM },
        }
    }

    /// よくある並びのスピーカーの組
    pub(crate) fn default_mask(channels: u16) -> u32 {
        match channels {
            1 => 0x4,
            2 => 0x3,
            4 => 0x33,
            6 => 0x3F,
            8 => 0x63F,
            _ => 0,
        }
    }

    pub(crate) fn explain(e: &windows::core::Error) -> String {
        let code = e.code();
        if code == AUDCLNT_E_DEVICE_IN_USE {
            tr!("ほかのアプリがこのデバイスを排他モードで使っています").into()
        } else if code == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED {
            tr!("このデバイスは排他モードを許可していません (Windows のサウンドの設定の、デバイスのプロパティの「詳細」で許可できます)").into()
        } else if code == AUDCLNT_E_UNSUPPORTED_FORMAT {
            tr!("デバイスが受け付ける形式が見つかりません").into()
        } else if code == AUDCLNT_E_DEVICE_INVALIDATED {
            tr!("デバイスが外されました").into()
        } else {
            format!("{} ({:#010x})", e.message(), code.0 as u32)
        }
    }

    unsafe fn init(device_id: &str, preferred: super::Preference) -> Result<Opened, String> {
        unsafe {
            let dev = get_device(device_id).map_err(|e| if device_id.is_empty() { tf!("出力デバイスがありません: {}", explain(&e)) } else { tf!("選んだ出力デバイスが見つかりません: {}", explain(&e)) })?;
            let activate = || dev.Activate::<IAudioClient>(CLSCTX_ALL, None).map_err(|e| explain(&e));
            let client = activate()?;
            // Windows の設定の形式（レート・チャンネル・スピーカーの組）
            let mix = client.GetMixFormat().map_err(|e| explain(&e))?;
            let mix_rate = (*mix).nSamplesPerSec;
            let mix_ch = (*mix).nChannels;
            let mix_mask = if (*mix).wFormatTag == WAVE_FORMAT_EXTENSIBLE as u16 { (*(mix as *const WAVEFORMATEXTENSIBLE)).dwChannelMask } else { default_mask(mix_ch) };
            CoTaskMemFree(Some(mix as _));
            let mut chans = vec![mix_ch];
            if mix_ch != 2 {
                chans.push(2);
            }
            let mut last_err = None;
            let mut client = Some(client);
            for rate in super::rate_candidates(&preferred, mix_rate) {
                for &ch in &chans {
                    let mask = if ch == mix_ch { mix_mask } else { default_mask(ch) };
                    for fmt in PcmFormat::candidates(&preferred) {
                        let wf = wave_format(rate, ch, fmt, mask);
                        let c = match client.take() {
                            Some(c) => c,
                            None => activate()?,
                        };
                        let hr = c.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &wf.Format, None);
                        if std::env::var_os("LTV_AUDIO_DEBUG").is_some() {
                            eprintln!("exclusive: {rate} Hz {ch}ch {:?} mask {mask:#x} → {:#010x}", fmt, hr.0 as u32);
                        }
                        // 使われているなら、ほかの形式を試しても同じ。許可していないと言われても、ドライバーによっては形式ごとに答えが違うかもしれないので全部試す
                        if hr == AUDCLNT_E_DEVICE_IN_USE {
                            return Err(explain(&windows::core::Error::from(hr)));
                        }
                        if hr != windows::core::HRESULT(0) {
                            if hr != AUDCLNT_E_UNSUPPORTED_FORMAT {
                                last_err = Some(windows::core::Error::from(hr));
                            }
                            client = Some(c);
                            continue;
                        }
                        match init_client(&dev, c, &wf) {
                            Ok((c, frames)) => {
                                let event = CreateEventW(None, false, false, PCWSTR::null()).map_err(|e| explain(&e))?;
                                if let Err(e) = c.SetEventHandle(event) {
                                    let _ = CloseHandle(event);
                                    return Err(explain(&e));
                                }
                                let render: IAudioRenderClient = match c.GetService() {
                                    Ok(r) => r,
                                    Err(e) => {
                                        let _ = CloseHandle(event);
                                        return Err(explain(&e));
                                    }
                                };
                                return Ok(Opened { client: c, render, event, frames, fmt, rate, channels: ch as usize });
                            }
                            Err(e) => {
                                // 使われている・許可されていないなら、ほかの形式を試しても同じ
                                if e.code() == AUDCLNT_E_DEVICE_IN_USE || e.code() == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED {
                                    return Err(explain(&e));
                                }
                                last_err = Some(e);
                            }
                        }
                    }
                }
            }
            Err(last_err.map(|e| explain(&e)).unwrap_or_else(|| tr!("デバイスが受け付ける形式が見つかりません").into()))
        }
    }

    /// 排他モード・イベント駆動で初期化する。バッファの大きさが揃っていないと言われたら、揃った長さで作り直す
    unsafe fn init_client(dev: &IMMDevice, c: IAudioClient, wf: &WAVEFORMATEXTENSIBLE) -> windows::core::Result<(IAudioClient, u32)> {
        unsafe {
            let mut def = 0i64;
            c.GetDevicePeriod(Some(&mut def), None)?;
            let period = def.max(30_000); // 3ms 以上（短すぎると途切れる）
            match c.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, period, period, &wf.Format, None) {
                Ok(()) => {
                    let n = c.GetBufferSize()?;
                    Ok((c, n))
                }
                Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                    let n = c.GetBufferSize()?;
                    let rate = wf.Format.nSamplesPerSec as f64;
                    let aligned = (10_000_000.0 * n as f64 / rate + 0.5) as i64;
                    drop(c);
                    let c: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
                    c.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, aligned, aligned, &wf.Format, None)?;
                    let n = c.GetBufferSize()?;
                    Ok((c, n))
                }
                Err(e) => Err(e),
            }
        }
    }

    /// 鳴らす。合図（イベント）ごとにバッファ全体を書く。デバイスが使えなくなったら、時計が止まらないよう音を捨てながら同じ速さでコールバックを呼び続ける
    unsafe fn run(o: Opened, mut cb: Callback, quit: &AtomicBool, health: &super::Health) {
        unsafe {
            let mut task = 0u32;
            let _ = AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task);
            let n = o.frames as usize;
            let (container, _) = o.fmt.bits();
            let bytes = n * o.channels * container as usize / 8;
            let mut buf = vec![0.0f32; n * o.channels];
            // 合図のたびに、今鳴っている 1 つ分の次を書く
            health.wait.store(o.frames, Ordering::Relaxed);
            let mut ok = (|| -> windows::core::Result<()> {
                // 始める前に無音で満たす
                let _ = o.render.GetBuffer(o.frames)?;
                o.render.ReleaseBuffer(o.frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
                o.client.Start()
            })()
            .is_ok();
            // 続けて合図が来なかった回数
            let mut silent = 0;
            while ok && !quit.load(Ordering::Acquire) {
                if WaitForSingleObject(o.event, 200) != WAIT_OBJECT_0 {
                    // 機器を外すと、エラーではなく合図が来なくなる
                    silent += 1;
                    if let Err(e) = o.client.GetCurrentPadding() {
                        eprintln!("audio error: {}", explain(&e));
                        ok = false;
                    } else if silent >= 5 {
                        eprintln!("audio error: 機器から合図が来ません");
                        ok = false;
                    }
                    continue;
                }
                silent = 0;
                let p = match o.render.GetBuffer(o.frames) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("audio error: {}", explain(&e));
                        ok = false;
                        break;
                    }
                };
                buf.iter_mut().for_each(|v| *v = 0.0);
                cb(&mut buf);
                o.fmt.write(&buf, std::slice::from_raw_parts_mut(p, bytes));
                if let Err(e) = o.render.ReleaseBuffer(o.frames, 0) {
                    eprintln!("audio error: {}", explain(&e));
                    ok = false;
                }
            }
            let _ = o.client.Stop();
            let _ = CloseHandle(o.event);
            if !ok {
                health.dead.store(true, Ordering::Relaxed);
            }
            // 途中でデバイスが使えなくなった: 音を捨てて、同じ速さで時計を進める
            let dt = std::time::Duration::from_secs_f64(n as f64 / o.rate as f64);
            let mut next = std::time::Instant::now();
            while !ok && !quit.load(Ordering::Acquire) {
                cb(&mut buf);
                next += dt;
                if let Some(w) = next.checked_duration_since(std::time::Instant::now()) {
                    std::thread::sleep(w);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_setting() {
        for m in OutputMode::ALL.iter().copied().chain([OutputMode::Plugin, OutputMode::Asio]) {
            assert_eq!(OutputMode::from_str(m.as_str()), m);
        }
        assert_eq!(OutputMode::from_str(""), OutputMode::Shared);
        assert_eq!(OutputMode::from_str("unknown"), OutputMode::Shared);
        for (device, m) in [("", OutputMode::Shared), ("{0.0.0.00000000}.{x}", OutputMode::Shared), ("ltv:jp.x|one", OutputMode::Plugin), ("asio:Some Driver", OutputMode::Asio)] {
            assert_eq!(OutputMode::of_device(device), m);
        }
    }

    /// 実機の確かめ用（`cargo test -p lemonteavideo-playback -- --ignored --nocapture shared_session_volume`）:
    /// 共有モードで開いて、このアプリの音量 (音量ミキサーのもの) を読み、同じ値を書いて読み直す (音量は変えない)
    #[test]
    #[ignore]
    fn shared_session_volume() {
        let make = |_sr: u32, _ch: usize| -> Callback { Box::new(|b: &mut [f32]| b.fill(0.0)) };
        let o = open(&OutputSettings::default(), &Preference::default(), &make).expect("共有モードで開けません");
        assert_eq!(o.mode, OutputMode::Shared);
        let v = o.volume().expect("ミキサーの音量を読めません");
        println!("{}: このアプリの音量 {v}", o.device_name);
        assert!(o.set_volume(v));
        assert!((o.volume().unwrap() - v).abs() < 1e-4);
    }

    /// 試験では、選んだ機器が見つからなくても、使っている人の既定の機器を開かない（試験の機器で鳴らすか、鳴らさない）
    #[test]
    fn tests_never_fall_back_to_the_real_device() {
        let Ok(name) = std::env::var("LEMONTEAVIDEO_AUDIO_DEVICE") else { return };
        let make = |_: u32, _: usize| -> Callback { Box::new(|b: &mut [f32]| b.fill(0.0)) };
        for (mode, device) in [(OutputMode::Shared, "{none}"), (OutputMode::Exclusive, "{none}"), (OutputMode::Asio, "asio:fake:init=0"), (OutputMode::Asio, "asio:Real Driver"), (OutputMode::Plugin, "ltv:none|x"), (OutputMode::Shared, "asio:x")] {
            if let Some(o) = open(&OutputSettings { mode, device: device.into() }, &Preference::default(), &make) {
                assert!(o.device_name.contains(&name) && o.warning.is_some(), "{mode:?} {device}: {}", o.device_name);
            }
        }
    }

    /// 実機の確かめ用（`cargo test -p lemonteavideo-playback -- --ignored --nocapture exclusive_each_device`）:
    /// 出力デバイスごとに、排他モードで 0.5 秒だけ無音を鳴らす（開けたか・形式・開けない理由を出す）
    #[test]
    #[ignore]
    fn exclusive_each_device() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;
        for d in list_devices() {
            let frames = Arc::new(AtomicU64::new(0));
            let f = frames.clone();
            let make = move |_sr: u32, ch: usize| -> Callback {
                let f = f.clone();
                Box::new(move |data: &mut [f32]| {
                    data.iter_mut().for_each(|v| *v = 0.0);
                    f.fetch_add((data.len() / ch) as u64, Ordering::Relaxed);
                })
            };
            let o = open(&OutputSettings { mode: OutputMode::Exclusive, device: d.id.clone() }, &Preference { rate: Some(48000), ..Default::default() }, &make);
            std::thread::sleep(std::time::Duration::from_millis(500));
            match o {
                Some(o) => println!("{}: {} / {} / 0.5 秒で {} フレーム / 警告 {}", d.name, o.mode.label(), o.format, frames.load(Ordering::Relaxed), o.warning.as_deref().unwrap_or("なし")),
                None => println!("{}: 開けません", d.name),
            }
        }
    }

    #[test]
    fn rates_start_with_preferred() {
        let p = |rate: Option<u32>| Preference { rate, ..Default::default() };
        assert_eq!(rate_candidates(&p(Some(44100)), 48000)[..3], [44100, 48000, 96000]);
        assert_eq!(rate_candidates(&p(None), 96000)[0], 96000);
        let v = rate_candidates(&p(Some(48000)), 48000);
        assert_eq!(v.iter().filter(|&&r| r == 48000).count(), 1);
        // ビットパーフェクト: 素材のレートに近い順 (同じ差なら高い方)
        let bp = |rate: u32| Preference { rate: Some(rate), bit_perfect: true, sample: None };
        assert_eq!(rate_candidates(&bp(88200), 48000)[..4], [88200, 96000, 48000, 44100]);
        assert_eq!(rate_candidates(&bp(46050), 96000)[..3], [46050, 48000, 44100]);
    }

    /// ビットパーフェクト: 形式は素材と同じ → 多いビットの少ない順 → 少ないビットの多い順
    #[test]
    fn formats_nearest_to_source() {
        use PcmFormat::*;
        let bp = |bits: u16, float: bool| PcmFormat::candidates(&Preference { rate: Some(48000), bit_perfect: true, sample: Some(SourceSample { bits, float }) });
        assert_eq!(bp(16, false), [I16, I24In32, I24, I32, F32]);
        assert_eq!(bp(24, false)[..2], [I24In32, I24]);
        assert_eq!(bp(24, false)[2..], [I32, F32, I16]);
        assert_eq!(bp(32, false)[..2], [I32, F32]);
        assert_eq!(bp(32, true)[..2], [F32, I32]);
        assert_eq!(bp(64, true)[..2], [F32, I32]);
        assert_eq!(bp(8, false)[0], I16);
        // ふだんは 32-bit float から
        assert_eq!(PcmFormat::candidates(&Preference::default())[0], F32);
    }

    /// 素材の整数を f32 にしたもの (÷ 2 の (ビット数 - 1) 乗) は、同じビット数の機器の形式で元の値に戻る
    #[test]
    fn integer_round_trip() {
        for k in [-8388608i32, -8388607, -1, 0, 1, 4194304, 8388607] {
            let mut o = [0u8; 3];
            PcmFormat::I24.write(&[k as f32 / 8388608.0], &mut o);
            assert_eq!(i32::from_le_bytes([0, o[0], o[1], o[2]]) >> 8, k);
        }
        for k in [-32768i32, -1, 0, 1, 32767] {
            let mut o = [0u8; 2];
            PcmFormat::I16.write(&[k as f32 / 32768.0], &mut o);
            assert_eq!(i16::from_le_bytes(o) as i32, k);
        }
    }

    /// 機器の形式への変換: 端の値と、24-bit の詰め方
    #[test]
    fn pcm_write() {
        let src = [1.0f32, -1.0, 0.5, 2.0];
        let mut o = vec![0u8; 8];
        PcmFormat::I16.write(&src, &mut o);
        let v: Vec<i16> = o.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(v, [32767, -32768, 16384, 32767]);
        let mut o = vec![0u8; 12];
        PcmFormat::I24.write(&src, &mut o);
        let v: Vec<i32> = o.chunks_exact(3).map(|c| i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8).collect();
        assert_eq!(v, [8388607, -8388608, 4194304, 8388607]);
        let mut o = vec![0u8; 16];
        PcmFormat::I24In32.write(&src, &mut o);
        let v: Vec<i32> = o.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        assert_eq!(v[0], 8388607 << 8);
        assert_eq!(v[1], -8388608 << 8);
        PcmFormat::F32.write(&src, &mut o);
        assert_eq!(f32::from_le_bytes([o[12], o[13], o[14], o[15]]), 1.0);
        PcmFormat::I32.write(&src, &mut o);
        assert_eq!(i32::from_le_bytes([o[0], o[1], o[2], o[3]]), i32::MAX);
    }

    /// プラグインの出力（LTV の見本の WAV に書く出力）で開いて鳴らせる。設定の値（書く場所）も渡る
    #[test]
    fn plugin_output_writes_wav() {
        use lemonteavideo_plugin::*;
        let path = std::path::Path::new("C:/virtual/playback-samples.ltvplugin");
        let entry = unsafe { std::mem::transmute::<unsafe extern "C" fn(*const ltv_samples::ltv_abi::ltv_host) -> *const ltv_samples::ltv_abi::ltv_plugin_list, ltv_abi::ltv_plugin_entry_fn>(ltv_samples::ltv_plugin_entry) };
        ltv::register_entry(path, entry).unwrap();
        registry::register(ltv::inspect(path).unwrap());
        let wav = std::env::temp_dir().join(format!("lemonteavideo-playback-out-{}.wav", std::process::id()));
        let mut cfg = registry::catalog().config;
        let mut e = lemonteavideo_core::PluginEffect::new("ltv:jp.lemonkaju.sample.wav_output", "");
        e.text.insert("path".into(), wav.to_string_lossy().into_owned());
        cfg.settings.insert(e.id.clone(), e);
        registry::set_config_unsaved(cfg);
        let outs = plugin_outputs();
        assert!(outs.iter().any(|(p, d)| p.id == "ltv:jp.lemonkaju.sample.wav_output" && d.as_ref().is_ok_and(|d| d[0].id == "wav")));
        // 方式の名前はプラグインが決めたもの
        assert!(plugin_output_methods().iter().any(|(p, n)| p.id == "ltv:jp.lemonkaju.sample.wav_output" && n == "WAV ファイル (見本)"));
        let make = |_sr: u32, _ch: usize| -> Callback { Box::new(|b: &mut [f32]| b.fill(0.5)) };
        let st = OutputSettings { mode: OutputMode::Plugin, device: plugin_device("ltv:jp.lemonkaju.sample.wav_output", "wav") };
        let o = open(&st, &Preference { rate: Some(44100), ..Default::default() }, &make).unwrap();
        assert_eq!(o.mode, OutputMode::Plugin);
        assert_eq!((o.sample_rate, o.channels), (44100, 2));
        assert!(o.device_name.contains("WAV"), "{}", o.device_name);
        assert!(o.warning.is_none());
        // 遅れを答えないプラグインは 0 (映像は今まで通り)
        assert_eq!(o.latency_frames(), 0);
        std::thread::sleep(std::time::Duration::from_millis(100));
        // 再生の音量を出力の側で持つプラグイン (LTV 1.7): 出力に渡して、出力が掛ける
        assert_eq!(o.volume(), Some(1.0));
        assert!(o.set_volume(0.5));
        assert_eq!(o.volume(), Some(0.5));
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(o);
        let d = std::fs::read(&wav).unwrap();
        assert!(d.len() > 44 + 44100 * 8 / 10, "{}", d.len());
        assert_eq!(f32::from_le_bytes(d[44..48].try_into().unwrap()), 0.5);
        assert_eq!(f32::from_le_bytes(d[d.len() - 4..].try_into().unwrap()), 0.25);
        let _ = std::fs::remove_file(&wav);
        // タイムラインの再生: 音量は出力に渡してサンプルには掛けない。出力の側で変えられたら知らせる。自己テストの無音 (サンプルだけ) は出力の音量を変えない
        {
            use lemonteavideo_core::command::{Command, Editor};
            let mut ed = Editor::new(lemonteavideo_core::Project::new("t", Default::default()));
            let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(Default::default()) }).unwrap().created[0].clone();
            let a = crate::timeline::TimelineAudio::with_output(std::sync::Arc::new(ed.project.clone()), &seq, &st).unwrap();
            assert_eq!(a.mode, OutputMode::Plugin);
            assert!(a.volume_in_output());
            // 開いて初めは出力の今の音量を知らせる (音量のバーを合わせる)
            assert_eq!(a.output_volume_changed(), Some(1.0));
            assert_eq!(a.output_volume_changed(), None);
            a.set_volume(0.5);
            assert_eq!(a.test_volumes(), (1.0, Some(0.5)));
            assert_eq!(a.output_volume_changed(), None);
            // 外で変えた
            assert!(a.test_set_output_volume(0.25));
            assert_eq!(a.output_volume_changed(), Some(0.25));
            assert_eq!(a.output_volume_changed(), None);
            // 合わせた値を頼み直しても送り直さない
            a.set_volume(0.25);
            assert_eq!(a.test_volumes(), (1.0, Some(0.25)));
            // サンプルだけ (出力の音量はそのまま)
            a.set_sample_volume(0.0);
            assert_eq!(a.test_volumes(), (0.0, Some(0.25)));
            assert!(!a.volume_in_output());
            assert_eq!(a.output_volume_changed(), None);
            a.set_volume(0.8);
            assert_eq!(a.test_volumes(), (1.0, Some(0.8)));
            drop(a);
            let _ = std::fs::remove_file(&wav);
        }
        // ないプラグインは共有モードに戻す（理由を出す）
        let bad = OutputSettings { mode: OutputMode::Plugin, device: plugin_device("ltv:jp.example.none", "x") };
        if let Some(o) = open(&bad, &Preference::default(), &make) {
            assert_eq!(o.mode, OutputMode::Shared);
            assert!(o.warning.unwrap().contains("プラグインの出力"));
        }
        assert_eq!(parse_plugin_device("ltv:a.b|dev|x"), Some(("ltv:a.b".into(), "dev|x".into())));
        assert_eq!(OutputMode::from_str("ltv_plugin"), OutputMode::Plugin);
    }
}
