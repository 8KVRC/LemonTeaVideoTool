//! 環境設定（%APPDATA%\lemonteavideo\settings.json に保存）と、マウスホイールの扱い。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Prefs {
    /// 無段階（高解像度）ホイールの細かい回転をそのまま使う。オフなら 1 ノッチ単位にそろえる
    pub fine_wheel: bool,
    /// 同じ素材の映像と音声をリンクして一緒に動かす（新しく開いたプロジェクトの初期値）
    pub link_av: bool,
    /// スナップ（初期値）
    pub snapping: bool,
    /// ホイールでのズームの速さ（1 ノッチあたりの倍率）
    pub wheel_zoom_step: f32,
    /// タイムライン・グループの画面で、ホイールを上下の移動・Shift+ホイールを左右の移動にする（オフ (既定) なら逆）
    pub wheel_vertical: bool,
    /// 新しいタイムラインの色拡張（色補正）をオンにする
    pub new_color_extended: bool,
    /// 新しいタイムラインの編集拡張（キーフレーム）をオンにする
    pub new_edit_extended: bool,
    /// 最近開いた・保存したプロジェクト（新しい順）
    pub recent: Vec<String>,
    /// 書き出し・プロキシ・切り出しに使う ffmpeg.exe（空なら自動: 同梱 → PATH）。高速編集も同じ設定を読む
    pub ffmpeg_path: String,
    /// プレビューとマルチカメラ画面の境界（左のプレビューの幅の割合）
    pub monitor_split: f32,
    /// プロキシ OFF (またはプロキシがない) とき、マルチカメラのタイルを表示の画素数 (2K まで) で元素材から読む。オフなら 640x360
    pub multicam_full_quality: bool,
    /// 再生していないときのアングルの切り替えでもカットを入れる（前の動き）。オフ（既定）なら再生位置のクリップ全体を切り替える
    pub multicam_cut_when_stopped: bool,
    /// 素材を最後まで読む処理（波形・同期・ラウドネス・文字起こし）の読み方（`drive_queue::ReadMode::as_str`）。
    /// media も同じ設定ファイルから読むので、コマンドライン版・AI 操作でも同じ
    pub read_mode: String,
    /// AI (MCP サーバー) からの操作を受け付ける（このパソコンの中だけ）
    pub allow_ai: bool,
    /// マーカーをフレーム単位で置く（オフなら秒の区切り）
    pub marker_frames: bool,
    /// 音声トラックのクリップをサンプル単位 (タイムラインのサンプリングレートの 1 サンプル) で動かせるようにする（オフ (既定) ならフレーム単位）
    pub audio_sample_edit: bool,
    /// クリップの端を伸ばして接している隣のクリップにぶつかったら、伸ばした分だけ隣を削る（境目を動かす）。オフ (既定) なら隣の手前で止まる
    pub roll_edit: bool,
    /// `roll_edit` のとき、接している境目で縮める向きにドラッグしたら隣を伸ばさずに離す（間を空ける）。通常のクリップ
    pub roll_gap_clip: bool,
    /// 同じく、マルチカメラのカット（マルチカメラのクリップ）
    pub roll_gap_multicam: bool,
    /// 再生の音量（dB。タイムラインの右の音量のバー。プレビューだけで、書き出しには影響しない）
    pub monitor_volume_db: f32,
    /// タイムラインの右のゲージをラウドネスメーターにする（オフ (既定) ならチャンネルごとのピーク）
    pub meter_loudness: bool,
    /// 自動保存する
    pub autosave: bool,
    /// 自動保存の間隔（分）
    pub autosave_minutes: u32,
    /// 文字起こしを元素材から読む（オフ（既定）なら、同じ並びの音声があるプロキシから読む）
    pub transcribe_from_original: bool,
    /// 文字起こしで選んだ、話している言葉（`lemonteavideo_transcribe::language` の名前か "auto"。空（既定）ならまだ選んでいない: 画面の言語と同じ）
    pub transcribe_language: String,
    /// プレビューと書き出しを GPU で合成する（既定）。オフなら CPU で合成する。GPU で合成できないときは自動で CPU で合成する
    pub gpu_compose: bool,
    /// 起動時に新しい版を確かめる（6 時間に 1 回まで。`update_check`）
    pub update_check: bool,
    /// 映像のデコードの経路（`lemonteavideo_media::hw::DecodePath::as_str`。全機能共通の設定ファイルの "decode_path"）
    pub decode_path: String,
    /// タイムライン設定で解像度を変えたら、クリップの拡大・位置（文字の大きさ・位置）を合わせる
    pub layout_adjust: bool,
    /// そのときの合わせ方（縦横比が変わるときの倍率の決め方）
    pub layout_adjust_mode: lemonteavideo_core::command::LayoutAdjust,
    /// プレビューの音の読み先（`lemonteavideo_playback::audio::PreviewAudioSource::as_str`。全機能共通。高速編集も読む）
    pub preview_audio_source: String,
    /// 音声の出力の方式（`lemonteavideo_playback::output::OutputMode::as_str`。全機能共通の設定ファイルの "audio_output_mode"。既定は WASAPI 共有モード）
    pub audio_output_mode: String,
    /// 音声の出力デバイス（WASAPI のエンドポイントの ID。空なら Windows の既定のデバイス。"audio_output_device"）
    pub audio_output_device: String,
    /// プロキシの解像度（`lemonteavideo_media::proxy::ProxyResolution::as_str`: 240 / 360 / 480 / 720。全機能共通の設定ファイルの "proxy_resolution"）
    pub proxy_resolution: String,
    /// プロキシの音声（`ProxyAudio::as_str`: compressed / lossless。"proxy_audio"）
    pub proxy_audio: String,
    /// 素材の隣の Proxies フォルダに書けないとき、別のフォルダにプロキシを作る（"proxy_spare"。既定はオン）
    pub proxy_spare: bool,
    /// そのフォルダ（空なら既定の `lemonteavideo_media::proxy::default_spare_dir`。"proxy_spare_dir"）
    pub proxy_spare_dir: String,
    /// 「+」・右クリックで足す映像のトランジション（エフェクトの一覧の「既定にする」）
    pub default_video_transition: lemonteavideo_core::TransitionKind,
    /// 同じく音声のトランジション
    pub default_audio_transition: lemonteavideo_core::TransitionKind,
    /// エフェクトの一覧のお気に入り（`fx_ui` の項目の名前）
    pub fx_favorites: Vec<String>,
    /// 文字のフォントのお気に入り（ファミリーの英語の名前。`lemonteavideo_render::fonts::FontFamily::key`）
    pub font_favorites: Vec<String>,
    /// 書き出しの保存先として記憶したフォルダ（既定から変えて書き出したフォルダ。空なら記憶なしで、ユーザーのビデオフォルダ）
    pub export_dir: String,
    /// タイムラインの映像のクリップにサムネイル (素材のフレーム) を表示する
    pub timeline_thumbs: bool,
    /// 読み込んだインターレースの素材は、確認画面を出さずにおすすめの設定 (高品質) で解除する（既定はオン）
    pub auto_deinterlace: bool,
    /// プロジェクトのパネルの並び（タイムライン・グループ・素材）
    pub panel_sort: [crate::media_ui::Sort; 3],
    /// プレビューの背景（透明な所・クリップのない所）を市松模様にする。オフは黒。タイムライン（既定は黒）と、グループ・マルチカメラを開いているとき（既定は市松模様）で別々
    pub checker_timeline: bool,
    pub checker_group: bool,
    /// プレビューを、タイムライン設定の解像度を超えて、表示の大きさまで細かく描く（オフ (既定) なら、タイムライン設定の解像度まで = 書き出した動画と同じ細かさ）
    pub preview_over_timeline: bool,
    /// プレビューをドットバイドットで表示する（動画の 1 画素をモニターの 1 画素に。オフ (既定) なら、全体が入る大きさに）
    pub preview_dots: bool,
    /// ドットバイドットの解像度の制限を緩和する（オフ (既定) なら、8192 を超える動画は縮め、高速編集の再生中は粗めに読む。`lemonteavideo_ui::dots::UNLIMITED`）
    pub dots_unlimited: bool,
    /// 16K・32K の動画と、その解像度のものがあるプロジェクトを読み込む（ベータ。既定はどちらもオフ。`lemonteavideo_media::large` が設定ファイルから読む）
    pub load_16k: bool,
    pub load_32k: bool,
    /// 書き出しの画面を開いたとき、動画サイト向けの画面を出す（オフ (既定) なら通常の画面）
    pub export_site_first: bool,
    /// 追加した動画の素材に使えるプロキシがなければ、自動でプロキシを作り始める（動画編集だけ。既定はオン）
    pub auto_proxy: bool,
    /// `auto_proxy` のとき、インターレースの素材も作る（インターレース解除の設定が決まってから。既定はオフ）
    pub auto_proxy_interlaced: bool,
    /// アニメーションの作画の、線・色などの設定
    pub draw: crate::draw::Settings,
    /// 初めて起動したときに選んだ使い方（`Experience::as_str`。空ならまだ選んでいない: 起動時に選ぶ画面を出す。環境設定の初期化で空に戻る）
    pub experience: String,
    /// ほかの機能（変換など）が同じファイルに書いた項目。保存しても消さない
    #[serde(flatten)]
    pub others: serde_json::Map<String, serde_json::Value>,
    /// 設定ファイルにあったが読めなかった項目（型が違う・この版が知らない値。別の版で書いたものなど）。既定の値で動き、
    /// 変えるまではファイルの値を書き換えない（`load`・`merged_file`）
    #[serde(skip)]
    pub unread: Vec<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { preview_over_timeline: false, preview_dots: false, dots_unlimited: false, proxy_spare: true, proxy_spare_dir: String::new(), fine_wheel: true, link_av: true, snapping: true, wheel_zoom_step: 1.25, wheel_vertical: false, new_color_extended: false, new_edit_extended: false, recent: Vec::new(), ffmpeg_path: String::new(), monitor_split: 0.48, multicam_full_quality: false, multicam_cut_when_stopped: false, read_mode: "auto".into(), allow_ai: true, marker_frames: false, roll_edit: false, roll_gap_clip: false, roll_gap_multicam: false, audio_sample_edit: false, monitor_volume_db: 0.0, meter_loudness: false, autosave: true, autosave_minutes: 5, transcribe_from_original: false, transcribe_language: String::new(), gpu_compose: true, update_check: true, decode_path: "auto".into(), layout_adjust: true, layout_adjust_mode: Default::default(), preview_audio_source: "follow_proxy".into(), audio_output_mode: "wasapi_shared".into(), audio_output_device: String::new(), proxy_resolution: lemonteavideo_media::proxy::ProxyResolution::default().as_str().into(), proxy_audio: lemonteavideo_media::proxy::ProxyAudio::default().as_str().into(), default_video_transition: lemonteavideo_core::TransitionKind::CrossDissolve, default_audio_transition: lemonteavideo_core::TransitionKind::ConstantPower, fx_favorites: Vec::new(), font_favorites: Vec::new(), export_dir: String::new(), timeline_thumbs: true, unread: Vec::new(), auto_deinterlace: true, panel_sort: Default::default(), checker_timeline: false, checker_group: true, load_16k: false, load_32k: false, export_site_first: false, auto_proxy: true, auto_proxy_interlaced: false, experience: String::new(), draw: Default::default(), others: Default::default() }
    }
}

/// 初めて起動したときに選ぶ使い方（初心者・一般・ベテラン）。選ぶと環境設定のいくつかを合わせる（`Prefs::apply_experience`）
pub use lemonteavideo_ui::experience::Experience;

fn path() -> Option<PathBuf> {
    lemonteavideo_media::ffmpeg_exe::settings_file()
}

impl Prefs {
    pub fn load() -> Self {
        let mut p = path().and_then(|p| std::fs::read_to_string(p).ok()).map(|s| Prefs::from_text(&s)).unwrap_or_default();
        p.set_load_32k(p.load_32k);
        // GPU で合成する部品のない版
        p.gpu_compose &= lemonteavideo_core::edition::GPU;
        p
    }

    /// 16K の読み込みの ON / OFF。オフにすると 32K もオフ
    pub fn set_load_16k(&mut self, on: bool) {
        self.load_16k = on;
        self.load_32k &= on;
    }

    /// 32K の読み込みの ON / OFF。オンにすると 16K もオン
    pub fn set_load_32k(&mut self, on: bool) {
        self.load_32k = on;
        self.load_16k |= on;
    }

    /// 設定ファイルの中身から読む。読めない項目 (型が違う・知らない値) があっても全体を既定に戻さず、その項目だけを既定にする
    /// (`unread` に残す)。JSON として読めなければ既定 (保存するときに写しを残す)
    pub fn from_text(text: &str) -> Prefs {
        use serde_json::Value;
        let Ok(Value::Object(file)) = serde_json::from_str::<Value>(text) else { return Prefs::default() };
        if let Ok(p) = serde_json::from_value::<Prefs>(Value::Object(file.clone())) {
            return p;
        }
        let Ok(Value::Object(mut ok)) = serde_json::to_value(Prefs::default()) else { return Prefs::default() };
        let mut unread = Vec::new();
        for (k, v) in file {
            let prev = ok.insert(k.clone(), v);
            if serde_json::from_value::<Prefs>(Value::Object(ok.clone())).is_err() {
                match prev {
                    Some(p) => ok.insert(k.clone(), p),
                    None => ok.remove(&k),
                };
                unread.push(k);
            }
        }
        let mut p: Prefs = serde_json::from_value(Value::Object(ok)).unwrap_or_default();
        p.unread = unread;
        p
    }

    /// 選んだ使い方に合わせる（環境設定の項目だけ。レイアウト (ロック・スコープとカラーのパネル) は呼ぶ側で）。
    /// 書き出しの画面の初めの画面は 3 つとも決める。ベテランの項目はベテランのときだけ変える (ほかは今の値のまま)
    pub fn apply_experience(&mut self, e: Experience) {
        self.experience = e.as_str().to_string();
        self.export_site_first = e == Experience::Beginner;
        if e == Experience::Veteran {
            self.new_color_extended = true;
            self.new_edit_extended = true;
            self.auto_deinterlace = false;
            self.audio_sample_edit = true;
            self.proxy_audio = lemonteavideo_media::proxy::ProxyAudio::Lossless.as_str().to_string();
        }
    }

    /// 変換で先に選んだ使い方 (`lemonteavideo_ui::experience`)。1 度だけ返し、設定ファイルからも消す
    pub fn take_convert_experience(&mut self) -> Option<Experience> {
        let v = self.others.remove(lemonteavideo_ui::experience::CONVERT_KEY)?;
        if let Some(p) = path() {
            let _one = lemonteavideo_media::ffmpeg_exe::settings_lock();
            if let Some(mut all) = std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&s).ok()) {
                all.remove(lemonteavideo_ui::experience::CONVERT_KEY);
                let _ = lemonteavideo_media::ffmpeg_exe::write_whole(&p, &serde_json::to_string_pretty(&all).unwrap_or_default());
            }
        }
        Experience::parse(v.as_str()?)
    }

    /// 環境設定の初期化: 既定の値に戻す（使い方もまだ選んでいないことにする）。最近のプロジェクト (履歴) と、
    /// ほかの機能が同じファイルに書いた項目は残す
    pub fn initialized(&self) -> Prefs {
        Prefs { recent: self.recent.clone(), others: self.others.clone(), ..Default::default() }
    }

    /// 最近のプロジェクトに加えて保存する
    pub fn remember(&mut self, project: &std::path::Path) {
        let p = std::path::absolute(project).unwrap_or_else(|_| project.to_path_buf()).to_string_lossy().into_owned();
        self.recent.retain(|x| !x.eq_ignore_ascii_case(&p));
        self.recent.insert(0, p);
        self.recent.truncate(12);
        self.save();
    }

    /// 環境設定の画面で `base` から `edited` へ変えた項目だけを自分に写す（「適用」のとき。画面を開いている間に
    /// ほかの操作で変わった項目 (最近のプロジェクト・プレビューの幅・音量など) は今の値を残す）
    pub fn merge_changes(&mut self, base: &Prefs, edited: &Prefs) {
        use serde_json::Value;
        let (Ok(Value::Object(b)), Ok(Value::Object(e)), Ok(Value::Object(mut cur))) = (serde_json::to_value(base), serde_json::to_value(edited), serde_json::to_value(&*self)) else {
            return;
        };
        // （音声の出力の方式と機器は、組で 1 つの設定。片方だけを写すと、開いている間に音声編集で変えていたとき、合わない組になる）
        let output = Self::OUTPUT.iter().any(|k| b.get(*k) != e.get(*k));
        for (k, v) in e {
            if b.get(&k) != Some(&v) || output && Self::OUTPUT.contains(&k.as_str()) {
                cur.insert(k, v);
            }
        }
        if let Ok(mut p) = serde_json::from_value::<Prefs>(Value::Object(cur)) {
            p.unread = std::mem::take(&mut self.unread);
            *self = p;
        }
    }

    /// 音声編集でも変えられる項目。読み込んだあとに、音声編集で変えていることがあるので、`save` では書かず、ここで変えたときだけ書く（`save_shared`）
    const SHARED: [&str; 3] = ["audio_output_mode", "audio_output_device", "allow_ai"];
    /// 音声の出力の方式と機器（いつも組で）
    const OUTPUT: [&str; 2] = ["audio_output_mode", "audio_output_device"];

    /// 音声編集でも変えられる項目のうち、`before`（ファイルの今の値。`take_shared` のあとのもの）から変えたものを保存する
    pub fn save_shared(&self, before: &Prefs) {
        let v = |p: &Prefs| serde_json::to_value(p).unwrap_or_default();
        let (a, b) = (v(before), v(self));
        let changed = |k: &str| a[k] != b[k];
        let output = Self::OUTPUT.iter().any(|k| changed(k));
        for k in Self::SHARED.iter().filter(|k| if Self::OUTPUT.contains(k) { output } else { changed(k) }) {
            lemonteavideo_media::ffmpeg_exe::write_setting(k, b[*k].clone());
        }
    }

    /// 音声編集でも変えられる項目を、ファイルにある今の値にする
    pub fn take_shared(&mut self) {
        let get = |k: &str| lemonteavideo_media::ffmpeg_exe::read_setting(k);
        let text = |k: &str| get(k).and_then(|v| v.as_str().map(String::from));
        if let Some(v) = text(Self::SHARED[0]) {
            self.audio_output_mode = v;
        }
        if let Some(v) = text(Self::SHARED[1]) {
            self.audio_output_device = v;
        }
        if let Some(v) = get(Self::SHARED[2]).and_then(|v| v.as_bool()) {
            self.allow_ai = v;
        }
    }

    /// 保存する。ほかの機能（変換・テーマの切り替えなど）が読み込んだあとに書いた項目は、ファイルにある今の値を残す
    pub fn save(&self) {
        if let Some(p) = path() {
            let _one = lemonteavideo_media::ffmpeg_exe::settings_lock();
            let text = std::fs::read_to_string(&p).ok();
            let (out, broken) = self.merged_file(text.as_deref());
            if broken {
                // JSON として読めない設定ファイルは、置き換える前に写しを残す
                lemonteavideo_media::ffmpeg_exe::keep_broken(&p);
            }
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            let _ = lemonteavideo_media::ffmpeg_exe::write_whole(&p, &out);
        }
    }

    /// 保存する中身（今のファイルの中身 `existing` に自分の項目を重ねたもの）と、今のファイルが JSON の項目の集まりとして
    /// 読めなかったか。読めなかった項目 (`unread`) は、既定の値のまま (変えていない) ならファイルの値を残す
    pub fn merged_file(&self, existing: Option<&str>) -> (String, bool) {
        use serde_json::{Map, Value};
        let parsed = existing.and_then(|s| serde_json::from_str::<Map<String, Value>>(s).ok());
        let broken = existing.is_some_and(|s| !s.trim().is_empty()) && parsed.is_none();
        let mut all = parsed.unwrap_or_else(|| self.others.clone());
        let mut me = self.clone();
        me.others.clear();
        let defaults = serde_json::to_value(Prefs::default()).ok();
        if let Ok(Value::Object(mine)) = serde_json::to_value(&me) {
            for (k, v) in mine {
                let untouched = self.unread.contains(&k) && defaults.as_ref().and_then(|d| d.get(&k)) == Some(&v) && all.contains_key(&k);
                let shared = Self::SHARED.contains(&k.as_str()) && all.contains_key(&k);
                if !untouched && !shared {
                    all.insert(k, v);
                }
            }
        }
        (serde_json::to_string_pretty(&all).unwrap_or_default(), broken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 音声編集で変えた出力と MCP の設定を、読み込んだときの古い値で書き戻さない
    #[test]
    fn shared_items_are_left_alone() {
        let p = Prefs { snapping: false, ..Default::default() };
        let (out, broken) = p.merged_file(Some(r#"{"audio_output_mode": "asio", "audio_output_device": "asio:x", "allow_ai": false, "snapping": true}"#));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!((v["audio_output_mode"].as_str(), v["audio_output_device"].as_str(), v["allow_ai"].as_bool(), v["snapping"].as_bool(), broken), (Some("asio"), Some("asio:x"), Some(false), Some(false), false));
        // まだ書かれていなければ、書く
        let v: serde_json::Value = serde_json::from_str(&p.merged_file(None).0).unwrap();
        assert_eq!((v["audio_output_mode"].as_str(), v["allow_ai"].as_bool()), (Some("wasapi_shared"), Some(true)));
        assert!(Prefs::SHARED.iter().all(|k| v.get(k).is_some()));
    }

    #[test]
    fn merge_changes_keeps_other_updates() {
        let base = Prefs::default();
        let mut edited = base.clone();
        edited.wheel_vertical = true;
        edited.new_color_extended = true;
        // 画面を開いている間に、ほかの操作で変わった項目
        let mut live = base.clone();
        live.monitor_split = 0.3;
        live.recent = vec!["a.ltvproj".into()];
        live.merge_changes(&base, &edited);
        assert!(live.wheel_vertical && live.new_color_extended && !live.new_edit_extended);
        assert_eq!(live.monitor_split, 0.3);
        assert_eq!(live.recent, vec!["a.ltvproj".to_string()]);
        // 音声の出力は、機器だけを変えても、方式と組で写す
        let out = |m: &str, d: &str| Prefs { audio_output_mode: m.into(), audio_output_device: d.into(), ..base.clone() };
        let mut live = out("asio", "asio:x");
        live.merge_changes(&out("wasapi_shared", "a"), &out("wasapi_shared", "b"));
        assert_eq!((live.audio_output_mode.as_str(), live.audio_output_device.as_str()), ("wasapi_shared", "b"));
        // 変えていない項目は写さない
        let mut live2 = Prefs { snapping: false, ..base.clone() };
        live2.merge_changes(&base, &edited);
        assert!(!live2.snapping);
    }

    #[test]
    fn experience_presets() {
        let mut p = Prefs::default();
        assert!(p.experience.is_empty() && !p.export_site_first && p.auto_deinterlace);
        // 16K・32K の読み込みは既定でオフ。32K をオンにすると 16K もオン、16K をオフにすると 32K もオフ
        assert!(!p.load_16k && !p.load_32k);
        let mut l = p.clone();
        l.set_load_32k(true);
        assert!(l.load_16k && l.load_32k);
        l.set_load_32k(false);
        assert!(l.load_16k && !l.load_32k);
        l.set_load_32k(true);
        l.set_load_16k(false);
        assert!(!l.load_16k && !l.load_32k);
        l.set_load_16k(true);
        assert!(l.load_16k && !l.load_32k);
        p.apply_experience(Experience::Beginner);
        assert_eq!(p.experience, "beginner");
        assert!(p.export_site_first);
        // 書き出しの画面のほかは一般 (既定) と同じ
        assert_eq!(Prefs { experience: String::new(), export_site_first: false, ..p.clone() }, Prefs::default());
        let mut s = Prefs::default();
        s.apply_experience(Experience::Standard);
        assert_eq!(Prefs { experience: String::new(), ..s.clone() }, Prefs::default());
        let mut v = Prefs::default();
        v.apply_experience(Experience::Veteran);
        assert!(v.new_color_extended && v.new_edit_extended && !v.auto_deinterlace && v.audio_sample_edit && !v.export_site_first);
        assert_eq!(v.proxy_audio, "lossless");
        assert_eq!(v.experience, Experience::Veteran.as_str());
        // 初期化: 既定に戻して選び直せるように。最近のプロジェクトは残す
        v.recent = vec!["a.ltvproj".into()];
        let i = v.initialized();
        assert!(i.experience.is_empty() && !i.new_color_extended && i.auto_deinterlace);
        assert_eq!(i.recent, v.recent);
    }

    /// 1 つの項目が読めなくても (別の版の値など) ほかの項目は残し、読めなかった項目のファイルの値は変えるまで書き換えない
    #[test]
    fn unreadable_item_keeps_others() {
        let text = r#"{"fine_wheel": false, "default_video_transition": "未来のトランジション", "snapping": "はい", "convert_x": 1}"#;
        let p = Prefs::from_text(text);
        assert!(!p.fine_wheel, "読める項目は残す");
        assert_eq!(p.default_video_transition, Prefs::default().default_video_transition);
        assert!(p.snapping);
        let mut unread = p.unread.clone();
        unread.sort();
        assert_eq!(unread, vec!["default_video_transition".to_string(), "snapping".to_string()]);
        let (out, broken) = p.merged_file(Some(text));
        assert!(!broken);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["default_video_transition"], "未来のトランジション");
        assert_eq!(v["snapping"], "はい");
        assert_eq!(v["fine_wheel"], false);
        assert_eq!(v["convert_x"], 1);
        // 変えた項目は書く
        let mut q = p.clone();
        q.snapping = false;
        let (out, _) = q.merged_file(Some(text));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&out).unwrap()["snapping"], false);
        // 適用 (merge_changes) しても読めなかった項目を覚えている
        let mut live = p.clone();
        let mut edited = p.clone();
        edited.wheel_vertical = true;
        live.merge_changes(&p, &edited);
        assert_eq!(live.unread.len(), 2);
        // JSON として読めないファイルは既定で読み、保存のときに写しを残す印
        let bad = Prefs::from_text("{ 壊れた");
        assert_eq!(bad, Prefs::default());
        assert!(bad.merged_file(Some("{ 壊れた")).1);
        assert!(!bad.merged_file(None).1);
    }

    #[test]
    fn old_settings_file_uses_defaults() {
        let p: Prefs = serde_json::from_str(r#"{"fine_wheel": false}"#).unwrap();
        assert!(!p.fine_wheel && !p.wheel_vertical && !p.new_color_extended && !p.new_edit_extended);
        // 前の設定ファイルにない項目は既定の値
        assert!(p.auto_deinterlace);
    }
}
