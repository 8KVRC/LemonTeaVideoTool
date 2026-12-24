//! LTV プラグインの見本（Unlicense）。1 つの DLL に 3 つのプラグインを入れている。
//!
//! - 映像のエフェクト「反転と明るさ」(`jp.lemonkaju.sample.invert`): 色を反転する・明るさを足す
//! - 音声の出力「WAV ファイルに書く」(`jp.lemonkaju.sample.wav_output`): 鳴らす音を実時間の速さで WAV ファイルに書く
//!   （音声の出力を作るときの形の見本。プラグインのスレッドから、ホストのコールバックを呼んで音をもらう）
//! - 書き出しのあと「小さい版を作る」(`jp.lemonkaju.sample.variants`): ホストの ffmpeg.exe で、縦の大きさを変えた版を作る
//!   （進み具合の報告・止める合図・作ったファイルの報告）
//!
//! ビルド: `cargo build --release -p ltv-samples` → `target/release/ltv_samples.dll` を `ltv_samples.ltvplugin` に名前を変えて、
//! `%LOCALAPPDATA%\lemonteavideo\plugins` に置く（またはプラグインの画面で、置いたフォルダを足す）。
//! C の型は `sdk/ltv_plugin.h` と同じ（`ltv_abi.rs` を共有している）。文は 5 つの言語で出す（`TEXTS`。`ltv_lang.rs`）

#[path = "../../../crates/lemonteavideo-plugin/src/ltv_abi.rs"]
pub mod ltv_abi;
#[path = "../../../crates/lemonteavideo-plugin/src/ltv_lang.rs"]
pub mod ltv_lang;

pub mod post_export;
pub mod video;
pub mod wav_output;

use ltv_abi::*;

struct List(ltv_plugin_list);
unsafe impl Sync for List {}
struct Ptrs([*const ltv_plugin_desc; 3]);
unsafe impl Sync for Ptrs {}

static PTRS: Ptrs = Ptrs([&video::DESC, &wav_output::DESC, &post_export::DESC]);
static LIST: List = List(ltv_plugin_list { struct_size: std::mem::size_of::<ltv_plugin_list>() as u32, api_major: LTV_API_MAJOR, api_minor: LTV_API_MINOR, plugins: &PTRS.0 as *const [*const ltv_plugin_desc; 3] as *const *const ltv_plugin_desc, count: 3, language: ltv_lang::SOURCE, translate: Some(ltv_lang::translate) });

/// DLL が公開する唯一の関数
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ltv_plugin_entry(host: *const ltv_host) -> *const ltv_plugin_list {
    // ホストの API の major が違えば使えない
    if host.is_null() || unsafe { (*host).api_major } != LTV_API_MAJOR {
        return std::ptr::null();
    }
    ltv_lang::init(host, TEXTS);
    &LIST.0
}

/// 画面に出す文の訳（日本語 = 原文・英語・簡体中国語・繁体中国語・韓国語）
static TEXTS: &[ltv_lang::Row] = &[
    // 映像のエフェクト
    ["反転と明るさ (見本)", "Invert and brightness (sample)", "反转与亮度 (示例)", "反轉與亮度 (範例)", "반전과 밝기 (샘플)"],
    ["色を反転し、明るさを足す。LTV の映像のエフェクトの見本", "Inverts colors and adds brightness. A sample LTV video effect", "反转颜色并增加亮度。LTV 视频效果的示例", "反轉顏色並增加亮度。LTV 視訊效果的範例", "색을 반전하고 밝기를 더합니다. LTV 영상 효과 샘플"],
    ["反転", "Invert", "反转", "反轉", "반전"],
    ["明るさ", "Brightness", "亮度", "亮度", "밝기"],
    // 音声の出力
    ["WAV ファイルに書く (見本)", "Write to a WAV file (sample)", "写入 WAV 文件 (示例)", "寫入 WAV 檔案 (範例)", "WAV 파일에 쓰기 (샘플)"],
    ["WAV ファイル (見本)", "WAV file (sample)", "WAV 文件 (示例)", "WAV 檔案 (範例)", "WAV 파일 (샘플)"],
    ["WAV ファイル (32-bit float)", "WAV file (32-bit float)", "WAV 文件 (32-bit float)", "WAV 檔案 (32-bit float)", "WAV 파일 (32-bit float)"],
    ["再生する音を WAV ファイルに書く。LTV の音声の出力の見本 (ほかの出力を作るときの形)", "Writes the audio being played to a WAV file. A sample LTV audio output (a starting point for other outputs)", "将播放的声音写入 WAV 文件。LTV 音频输出的示例 (可作为制作其他输出的模板)", "將播放的聲音寫入 WAV 檔案。LTV 音訊輸出的範例 (可作為製作其他輸出的範本)", "재생하는 소리를 WAV 파일에 씁니다. LTV 오디오 출력 샘플 (다른 출력을 만들 때의 기본 형태)"],
    ["書き出す WAV ファイル (空なら一時フォルダの ltv_output.wav)", "WAV file to write (if empty, ltv_output.wav in the temporary folder)", "要写入的 WAV 文件 (留空则为临时文件夹中的 ltv_output.wav)", "要寫入的 WAV 檔案 (留空則為暫存資料夾中的 ltv_output.wav)", "쓸 WAV 파일 (비워 두면 임시 폴더의 ltv_output.wav)"],
    ["{path} に書けません: {e}", "Cannot write to {path}: {e}", "无法写入 {path}: {e}", "無法寫入 {path}: {e}", "{path}에 쓸 수 없습니다: {e}"],
    ["WAV の出力を開きました: {path} ({rate} Hz / {ch}ch)", "Opened WAV output: {path} ({rate} Hz / {ch}ch)", "已打开 WAV 输出: {path} ({rate} Hz / {ch}ch)", "已開啟 WAV 輸出: {path} ({rate} Hz / {ch}ch)", "WAV 출력을 열었습니다: {path} ({rate} Hz / {ch}ch)"],
    // 書き出しのあと
    ["小さい版を作る (見本)", "Make a smaller version (sample)", "制作小尺寸版本 (示例)", "製作小尺寸版本 (範例)", "작은 버전 만들기 (샘플)"],
    ["書き出した動画から、縦の大きさを変えた版を作る。LTV の書き出しのあとの見本", "Makes a version of the exported video with a different height. A sample LTV post-export plugin", "用导出的视频制作不同高度的版本。LTV 导出后处理的示例", "用匯出的影片製作不同高度的版本。LTV 匯出後處理的範例", "내보낸 동영상으로 세로 크기를 바꾼 버전을 만듭니다. LTV 내보내기 후 처리 샘플"],
    ["縦の大きさ", "Height", "高度", "高度", "세로 크기"],
    ["ファイル名の後ろに付ける文字", "Text to add to the end of the file name", "添加到文件名末尾的文字", "加在檔名後面的文字", "파일 이름 뒤에 붙일 문자"],
    ["ffmpeg.exe がありません", "ffmpeg.exe was not found", "找不到 ffmpeg.exe", "找不到 ffmpeg.exe", "ffmpeg.exe가 없습니다"],
    ["{height} の版を作っています", "Making the {height} version", "正在制作 {height} 版本", "正在製作 {height} 版本", "{height} 버전을 만드는 중"],
    ["ffmpeg を起動できません: {e}", "Cannot start ffmpeg: {e}", "无法启动 ffmpeg: {e}", "無法啟動 ffmpeg: {e}", "ffmpeg를 시작할 수 없습니다: {e}"],
    ["ffmpeg が失敗しました", "ffmpeg failed", "ffmpeg 失败", "ffmpeg 失敗", "ffmpeg가 실패했습니다"],
    ["できました", "Done", "已完成", "已完成", "완료했습니다"],
];

#[cfg(test)]
mod tests {
    #[test]
    fn every_text_is_translated() {
        let p = crate::ltv_lang::problems(crate::TEXTS, &[include_str!("video.rs"), include_str!("wav_output.rs"), include_str!("post_export.rs")]);
        assert!(p.is_empty(), "{p:#?}");
    }
}

/// 値の一覧から数値を探す（なければ既定）
pub(crate) fn number(v: *const ltv_values, id: &str, def: f64) -> f64 {
    let Some(v) = (unsafe { v.as_ref() }) else { return def };
    (0..v.count as usize).map(|i| unsafe { &*v.items.add(i) }).find(|x| unsafe { cstr(x.id) } == id).map(|x| x.number).unwrap_or(def)
}

/// 値の一覧から文字を探す（なければ空）
pub(crate) fn text(v: *const ltv_values, id: &str) -> String {
    let Some(v) = (unsafe { v.as_ref() }) else { return String::new() };
    (0..v.count as usize).map(|i| unsafe { &*v.items.add(i) }).find(|x| unsafe { cstr(x.id) } == id).map(|x| unsafe { cstr(x.text) }).unwrap_or_default()
}

pub(crate) fn log(host: *const ltv_host, level: i32, msg: &str) {
    if let Some(h) = unsafe { host.as_ref() }
        && let Some(f) = h.log
    {
        let m = std::ffi::CString::new(msg).unwrap_or_default();
        unsafe { f(host, level, m.as_ptr()) };
    }
}
