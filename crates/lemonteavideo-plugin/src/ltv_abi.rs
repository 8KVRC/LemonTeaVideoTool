//! LTV プラグインの C ABI の型（`sdk/ltv_plugin.h` と同じ並び）。std だけに依存する（見本のプラグインも `#[path]` で使う）
#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_void};

pub const LTV_API_MAJOR: u32 = 1;
pub const LTV_API_MINOR: u32 = 8;

pub const LTV_OK: i32 = 0;
pub const LTV_ERROR: i32 = 1;
pub const LTV_CANCELLED: i32 = 2;

pub const LTV_KIND_VIDEO_EFFECT: u32 = 1;
pub const LTV_KIND_AUDIO_OUTPUT: u32 = 2;
pub const LTV_KIND_POST_EXPORT: u32 = 3;
/// 1.3 から: 素材の読み込み
pub const LTV_KIND_MEDIA_IMPORT: u32 = 4;

pub const LTV_IMPORT_VIDEO: u32 = 1;
pub const LTV_IMPORT_AUDIO: u32 = 2;

/// probe の答え（1.4 から ASK・FALLBACK）
pub const LTV_PROBE_NO: i32 = 0;
pub const LTV_PROBE_YES: i32 = 1;
pub const LTV_PROBE_ASK: i32 = 2;
pub const LTV_PROBE_FALLBACK: i32 = 3;

/// 1.4 から: 曲の一覧の 1 つ
#[repr(C)]
pub struct ltv_import_item {
    pub id: [c_char; 256],
    pub name: [c_char; 256],
    pub duration: f64,
    pub note: [c_char; 256],
}

pub const LTV_PARAM_FLOAT: u32 = 0;
pub const LTV_PARAM_INT: u32 = 1;
pub const LTV_PARAM_BOOL: u32 = 2;
pub const LTV_PARAM_CHOICE: u32 = 3;
pub const LTV_PARAM_TEXT: u32 = 4;
pub const LTV_PARAM_PATH: u32 = 5;
pub const LTV_PARAM_FOLDER: u32 = 6;

pub const LTV_LOG_INFO: i32 = 0;
pub const LTV_LOG_WARNING: i32 = 1;
pub const LTV_LOG_ERROR: i32 = 2;

pub const LTV_PIXEL_RGBA8: u32 = 0;
pub const LTV_PIXEL_RGBA32F: u32 = 1;

/// 1.5 から: 画素の値の原色（`ltv_video_frame_info::primaries`）
pub const LTV_PRIMARIES_BT709: u32 = 0;
pub const LTV_PRIMARIES_BT2020: u32 = 1;
/// 1.5 から: 画素の値の伝達関数（`ltv_video_frame_info::transfer`）
pub const LTV_TRANSFER_SDR: u32 = 0;
pub const LTV_TRANSFER_PQ: u32 = 1;
pub const LTV_TRANSFER_HLG: u32 = 2;
/// 1.5 から: 映像のエフェクトの色の扱い（`ltv_video_effect::color_flags`）。HDR の信号（PQ / HLG）をそのまま受け取る。
/// 立てないプラグインには、HDR のタイムラインでも SDR（BT.709・sRGB の曲線・白 1.0）に直して渡し、結果をタイムラインの色に戻す
pub const LTV_COLOR_HDR_AWARE: u32 = 1;

#[repr(C)]
pub struct ltv_host {
    pub struct_size: u32,
    pub api_major: u32,
    pub api_minor: u32,
    pub app_name: *const c_char,
    pub app_version: *const c_char,
    pub log: Option<unsafe extern "C" fn(host: *const ltv_host, level: i32, message: *const c_char)>,
    pub host_data: *mut c_void,
    /// 1.2: 呼んだスレッドの CPU の載せ先（0 = 指定なし）と、並列に処理するときのスレッドの数（`thread_count`）。
    /// 自分でスレッドを作って並列に処理するプラグインが、ホストに呼ばれたスレッドで呼ぶ
    pub thread_placement: Option<unsafe extern "C" fn(host: *const ltv_host, thread_count: *mut u32) -> u64>,
    /// 1.2: 自分で作ったスレッドの最初で呼ぶ。そのスレッドを `thread_placement` が返した載せ先に載せる
    pub enter_thread_placement: Option<unsafe extern "C" fn(host: *const ltv_host, placement: u64)>,
    /// 1.8: 今の画面の言語（"ja"・"en"・"zh-Hans"・"zh-Hant"・"ko"・"th"。あとの版で増えることがある）。エラー・進み具合の文などを
    /// その言語で返すために、文を作るたびに聞く（動いているあいだに変わることがある）。どのスレッドから呼んでもよい。返る文字列はずっと有効
    pub language: Option<unsafe extern "C" fn(host: *const ltv_host) -> *const c_char>,
}

impl ltv_host {
    /// `thread_placement`・`enter_thread_placement` があるか（1.2 から。`struct_size` で確かめる）
    pub fn has_thread_placement(&self) -> bool {
        self.struct_size as usize >= std::mem::offset_of!(ltv_host, enter_thread_placement) + std::mem::size_of::<usize>()
    }

    /// `language` があるか（1.8 から）
    pub fn has_language(&self) -> bool {
        self.struct_size as usize >= std::mem::offset_of!(ltv_host, language) + std::mem::size_of::<usize>()
    }
}

#[repr(C)]
pub struct ltv_param_desc {
    pub struct_size: u32,
    pub id: *const c_char,
    pub name: *const c_char,
    pub ty: u32,
    pub min_value: f64,
    pub max_value: f64,
    pub default_value: f64,
    pub choices: *const *const c_char,
    pub choice_count: u32,
    pub default_text: *const c_char,
    pub unit: *const c_char,
}

#[repr(C)]
pub struct ltv_value {
    pub id: *const c_char,
    pub number: f64,
    pub text: *const c_char,
}

#[repr(C)]
pub struct ltv_values {
    pub items: *const ltv_value,
    pub count: u32,
}

#[repr(C)]
pub struct ltv_image {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct ltv_video_frame_info {
    pub struct_size: u32,
    pub time: f64,
    pub frame_rate: f64,
    pub sequence_width: u32,
    pub sequence_height: u32,
    /// 1.1 から: 渡す画像の、素材の元の解像度に対する倍率（画像の幅 / 素材の幅）。プレビューでは 1 より小さい
    pub render_scale: f64,
    /// 1.5 から: 渡す画素の値の原色（`LTV_PRIMARIES_*`）・伝達関数（`LTV_TRANSFER_*`）
    pub primaries: u32,
    pub transfer: u32,
    /// 1.5 から: SDR の白（203 nits）の信号の値（SDR は 1、PQ は約 0.58、HLG は 0.75）
    pub sdr_white: f32,
    /// 1.5 から: タイムラインの HDR のピークの明るさ（nits。SDR は 0）
    pub peak_nits: f32,
}

#[repr(C)]
pub struct ltv_video_effect {
    pub struct_size: u32,
    pub pixel_formats: u32,
    pub create: Option<unsafe extern "C" fn(host: *const ltv_host) -> *mut c_void>,
    pub destroy: Option<unsafe extern "C" fn(instance: *mut c_void)>,
    pub render: Option<unsafe extern "C" fn(instance: *mut c_void, info: *const ltv_video_frame_info, params: *const ltv_values, image: *mut ltv_image) -> i32>,
    /// 1.5 から: 色の扱い（`LTV_COLOR_*`）。`struct_size` で有無を確かめる
    pub color_flags: u32,
}

impl ltv_video_effect {
    /// `color_flags` があるか（1.5 から）。構造体の全体の大きさではなく、その項目の終わりまであるかで見る
    /// (あとの版で後ろに項目を足しても、1.5〜の今のプラグインの color_flags を読めるように)
    pub fn has_color_flags(&self) -> bool {
        self.struct_size as usize >= std::mem::offset_of!(ltv_video_effect, color_flags) + std::mem::size_of::<u32>()
    }
}

#[repr(C)]
pub struct ltv_audio_device {
    pub id: [c_char; 256],
    pub name: [c_char; 256],
    pub max_channels: u32,
    pub default_rate: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ltv_audio_format {
    pub sample_rate: u32,
    pub channels: u32,
    pub block_frames: u32,
}

pub type ltv_audio_render_fn = unsafe extern "C" fn(host_ctx: *mut c_void, interleaved: *mut f32, frames: u32);

#[repr(C)]
pub struct ltv_audio_output {
    pub struct_size: u32,
    pub list_devices: Option<unsafe extern "C" fn(host: *const ltv_host, out: *mut ltv_audio_device, capacity: u32) -> u32>,
    pub open: Option<
        unsafe extern "C" fn(
            host: *const ltv_host,
            device_id: *const c_char,
            params: *const ltv_values,
            format: *mut ltv_audio_format,
            render: ltv_audio_render_fn,
            host_ctx: *mut c_void,
            error: *mut c_char,
            error_size: u32,
        ) -> *mut c_void,
    >,
    pub start: Option<unsafe extern "C" fn(stream: *mut c_void) -> i32>,
    pub close: Option<unsafe extern "C" fn(stream: *mut c_void)>,
    /// 1.6 から: 出力の遅れ（render で渡した音が耳に届くまでのフレーム数）。None・0 は遅れなし
    pub latency: Option<unsafe extern "C" fn(stream: *mut c_void) -> u32>,
    /// 1.6 から: 出力の方式の名前（"WaveOut" など。環境設定の「出力の方式」に出す）。NULL・空ならプラグインの名前
    pub output_name: *const c_char,
    /// 1.7 から: 再生の音量を出力の側で変える（`gain` は倍率 0〜1。1 = 等倍）。LTV_OK を返したら、ホストはサンプルに音量を掛けない。
    /// None・LTV_OK 以外なら、ホストがサンプルに掛ける（1.6 までと同じ）
    pub set_volume: Option<unsafe extern "C" fn(stream: *mut c_void, gain: f32) -> i32>,
    /// 1.7 から: 出力の側の今の音量（ほかのアプリ・機器の側で変えられたとき、ホストの音量のバーを合わせる）。LTV_OK なら `*gain` に書く。None なら聞かない
    pub get_volume: Option<unsafe extern "C" fn(stream: *mut c_void, gain: *mut f32) -> i32>,
}

#[repr(C)]
pub struct ltv_export_info {
    pub struct_size: u32,
    pub output_path: *const c_char,
    pub ffmpeg_path: *const c_char,
    pub project_path: *const c_char,
    pub timeline_name: *const c_char,
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub frame_rate: f64,
    pub sample_rate: u32,
    pub channels: u32,
}

#[repr(C)]
pub struct ltv_progress {
    pub struct_size: u32,
    pub ctx: *mut c_void,
    pub report: Option<unsafe extern "C" fn(ctx: *mut c_void, fraction: f64, message: *const c_char)>,
    pub cancelled: Option<unsafe extern "C" fn(ctx: *mut c_void) -> i32>,
    pub add_output: Option<unsafe extern "C" fn(ctx: *mut c_void, path: *const c_char)>,
}

#[repr(C)]
pub struct ltv_post_export {
    pub struct_size: u32,
    pub run: Option<unsafe extern "C" fn(host: *const ltv_host, info: *const ltv_export_info, params: *const ltv_values, progress: *const ltv_progress, error: *mut c_char, error_size: u32) -> i32>,
}

/// 1.3 から: 読み込むファイル
#[repr(C)]
pub struct ltv_import_source {
    pub struct_size: u32,
    pub path: *const c_char,
    pub work_dir: *const c_char,
    pub ffmpeg_path: *const c_char,
    /// 1.4 から: ファイルごとの値と、変換する曲の ID（NULL 可）
    pub file_values: *const ltv_values,
    pub item_id: *const c_char,
}

/// 1.3 から: 変換の結果の渡し方（`sdk/ltv_plugin.h` の説明）
#[repr(C)]
pub struct ltv_import_sink {
    pub struct_size: u32,
    pub ctx: *mut c_void,
    pub audio_begin: Option<unsafe extern "C" fn(ctx: *mut c_void, sample_rate: u32, channels: u32) -> i32>,
    pub audio_write: Option<unsafe extern "C" fn(ctx: *mut c_void, interleaved: *const f32, frames: u32) -> i32>,
    pub video_begin: Option<unsafe extern "C" fn(ctx: *mut c_void, width: u32, height: u32, rate_num: u32, rate_den: u32, sar_num: u32, sar_den: u32) -> i32>,
    pub video_write: Option<unsafe extern "C" fn(ctx: *mut c_void, image: *const ltv_image) -> i32>,
    pub add_file: Option<unsafe extern "C" fn(ctx: *mut c_void, path: *const c_char, streams: u32, offset: f64) -> i32>,
}

/// 1.3 から: 素材の読み込み
#[repr(C)]
pub struct ltv_media_import {
    pub struct_size: u32,
    pub extensions: *const c_char,
    pub probe: Option<unsafe extern "C" fn(host: *const ltv_host, path: *const c_char) -> i32>,
    pub convert: Option<
        unsafe extern "C" fn(host: *const ltv_host, source: *const ltv_import_source, params: *const ltv_values, sink: *const ltv_import_sink, progress: *const ltv_progress, error: *mut c_char, error_size: u32) -> i32,
    >,
    /// 1.4 から: ファイルごとの値（probe が ASK・FALLBACK のとき聞く）
    pub file_params: *const ltv_param_desc,
    pub file_param_count: u32,
    /// 1.4 から: 曲の一覧（全部の数を返す。NULL なら一覧はない）
    pub list_items: Option<unsafe extern "C" fn(host: *const ltv_host, path: *const c_char, file_values: *const ltv_values, out: *mut ltv_import_item, capacity: u32, error: *mut c_char, error_size: u32) -> u32>,
}

impl ltv_media_import {
    /// 1.4 の項目（file_params・list_items）があるか（list_items の終わりまであるか。後ろに項目を足しても変わらない）
    pub fn has_items(&self) -> bool {
        self.struct_size as usize >= std::mem::offset_of!(ltv_media_import, list_items) + std::mem::size_of::<usize>()
    }
}

impl ltv_import_source {
    /// 1.4 の項目（file_values・item_id）があるか（item_id の終わりまであるか。後ろに項目を足しても変わらない）
    pub fn has_items(&self) -> bool {
        self.struct_size as usize >= std::mem::offset_of!(ltv_import_source, item_id) + std::mem::size_of::<usize>()
    }
}

#[repr(C)]
pub struct ltv_plugin_desc {
    pub struct_size: u32,
    pub kind: u32,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    pub params: *const ltv_param_desc,
    pub param_count: u32,
    pub api: *const c_void,
}

#[repr(C)]
pub struct ltv_plugin_list {
    pub struct_size: u32,
    pub api_major: u32,
    pub api_minor: u32,
    pub plugins: *const *const ltv_plugin_desc,
    pub count: u32,
    /// 1.8: 記述の文（名前・説明・値の名前・選択肢・単位）を書いた言語（"ja"・"en" など。NULL 可）
    pub language: *const c_char,
    /// 1.8: 記述の文 `text` を言語 `language` に訳したもの（なければ NULL。NULL 可）。ホストは調べるときに、対応する言語ぶん聞いて覚えておく。
    /// 返す文字列は DLL が読み込まれているあいだずっと有効にしておく
    pub translate: Option<unsafe extern "C" fn(language: *const c_char, text: *const c_char) -> *const c_char>,
}

impl ltv_plugin_list {
    /// 1.0 の形の大きさ（`count` まで）。これより小さい一覧は読まない
    pub const V1_SIZE: usize = std::mem::offset_of!(ltv_plugin_list, language);

    /// `language`・`translate` があるか（1.8 から）
    pub fn has_translate(&self) -> bool {
        self.struct_size as usize >= std::mem::offset_of!(ltv_plugin_list, translate) + std::mem::size_of::<usize>()
    }
}

pub type ltv_plugin_entry_fn = unsafe extern "C" fn(host: *const ltv_host) -> *const ltv_plugin_list;

// 記述は static に置くので Sync にする（中身は読むだけ）
unsafe impl Sync for ltv_param_desc {}
unsafe impl Sync for ltv_plugin_desc {}
unsafe impl Sync for ltv_plugin_list {}
unsafe impl Sync for ltv_video_effect {}
unsafe impl Sync for ltv_audio_output {}
unsafe impl Sync for ltv_post_export {}
unsafe impl Sync for ltv_media_import {}
unsafe impl Sync for ltv_host {}
unsafe impl Send for ltv_host {}

/// 書き込み先の C の文字の枠に UTF-8 を NUL 終端で書く（はみ出す分は切る）
pub unsafe fn write_cstr(dst: *mut c_char, cap: usize, s: &str) {
    if dst.is_null() || cap == 0 {
        return;
    }
    let b = s.as_bytes();
    let n = b.len().min(cap - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(b.as_ptr() as *const c_char, dst, n);
        *dst.add(n) = 0;
    }
}

/// C の文字列（NULL なら空）
pub unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
}
