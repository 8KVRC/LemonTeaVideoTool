//! 16K・32K の動画とプロジェクトの読み込みの ON / OFF（環境設定の「16K動画読み込み(ベータ)」「32K動画読み込み(ベータ)」。既定はどちらも OFF）。
//!
//! 長い辺が 8192 を超える映像は GPU のデコーダー・エンコーダー 1 つで扱えず、タイルに分けて読み書きする（資料 HIGH_RES_16K_32K.md）。
//! 負荷が大きいベータの機能なので、OFF の間は、その解像度の動画と、その解像度のもの（動画・タイムライン）があるプロジェクトを読み込まない。
//! 動画編集・高速編集・変換・MCP からの操作で共通（設定ファイルの "load_16k"・"load_32k"）。静止画は止めない。

use lemonteavideo_core::{MediaInfo, Project};
use std::path::{Path, PathBuf};

/// 解像度の段階（長い辺で分ける）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// 8192 を超えて 16384 まで
    K16,
    /// 16384 を超える
    K32,
}

impl Tier {
    pub fn of(w: u32, h: u32) -> Option<Tier> {
        match w.max(h) {
            0..=8192 => None,
            8193..=16384 => Some(Tier::K16),
            _ => Some(Tier::K32),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tier::K16 => "16K",
            Tier::K32 => "32K",
        }
    }

    /// この段階の大きさ `w` x `h` の呼び名（10K・12K も 16K の段階。呼び名のない大きさは段階の名前）
    fn name(self, w: u32, h: u32) -> &'static str {
        lemonteavideo_core::sizes::size_name(w, h).filter(|n| ["10K", "12K", "16K", "32K"].contains(n)).unwrap_or(self.label())
    }

    /// 環境設定の項目の名前
    pub fn setting(self) -> &'static str {
        match self {
            Tier::K16 => tr!("16K動画読み込み(ベータ)"),
            Tier::K32 => tr!("32K動画読み込み(ベータ)"),
        }
    }

    /// 読み込むにはどうするか
    pub fn hint(self) -> String {
        tf!("動画編集の環境設定の「素材の読み込み」で「{}」をオンにすると読み込めます", self.setting())
    }

    /// タイムラインの解像度に使うにはどうするか
    pub fn enable_hint(self) -> String {
        tf!("動画編集の環境設定の「素材の読み込み」で「{}」をオンにすると使えます", self.setting())
    }
}

/// 読み込んでよい段階
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Allowed {
    pub k16: bool,
    pub k32: bool,
}

impl Allowed {
    /// 設定ファイルから（なければ OFF）
    pub fn load() -> Allowed {
        let on = |k: &str| crate::ffmpeg_exe::read_setting(k).and_then(|v| v.as_bool()).unwrap_or(false);
        Allowed { k16: on("load_16k"), k32: on("load_32k") }
    }

    pub fn has(self, t: Tier) -> bool {
        match t {
            // 32K がオンなら 16K もオン (画面のチェックも連動する)
            Tier::K16 => self.k16 || self.k32,
            Tier::K32 => self.k32,
        }
    }

    /// 大きさ `w` x `h` が OFF の段階なら、その段階
    pub fn blocks(self, w: u32, h: u32) -> Option<Tier> {
        Tier::of(w, h).filter(|t| !self.has(*t))
    }

    /// 動画（静止画でない映像）が OFF の段階なら (段階, 幅, 高さ)
    fn blocks_info(self, info: &MediaInfo) -> Option<(Tier, u32, u32)> {
        let v = info.video.as_ref().filter(|v| !v.still)?;
        self.blocks(v.width, v.height).map(|t| (t, v.width, v.height))
    }

    /// 動画 `path` を読み込んでよいか。だめなら理由
    pub fn check_media(self, path: &Path, info: &MediaInfo) -> Result<(), String> {
        match self.blocks_info(info) {
            Some((t, w, h)) => Err(tf!("「{}」は {} ({w}x{h}) の動画なので読み込みません。{}", name(path), t.name(w, h), t.hint())),
            None => Ok(()),
        }
    }

    /// プロジェクトを読み込んでよいか。だめなら理由（OFF の段階の動画・タイムラインの一覧）
    pub fn check_project(self, p: &Project) -> Result<(), String> {
        explain(tr!("読み込みをオフにしている解像度のものがあるので、プロジェクトを読み込みません"), &self.found(p))
    }

    /// プロジェクトの中の、OFF の段階の動画・タイムライン
    fn found(self, p: &Project) -> Vec<(Tier, String)> {
        let mut found: Vec<(Tier, String)> = Vec::new();
        for s in &p.sequences {
            let (w, h) = (s.settings.width, s.settings.height);
            if let Some(t) = self.blocks(w, h) {
                found.push((t, tf!("「{}」の解像度: {} ({w}x{h})", s.name, t.name(w, h))));
            }
        }
        for m in &p.media {
            found.extend(m.info.as_ref().and_then(|i| self.media_line(Path::new(&m.path), i)));
        }
        found
    }

    fn media_line(self, path: &Path, info: &MediaInfo) -> Option<(Tier, String)> {
        self.blocks_info(info).map(|(t, w, h)| (t, tf!("動画「{}」: {} ({w}x{h})", name(path), t.name(w, h))))
    }

    /// 調べたファイルを、読み込んでよいものと、止めた理由に分ける
    pub fn split(self, probed: Vec<(PathBuf, MediaInfo)>) -> (Vec<(PathBuf, MediaInfo)>, Option<String>) {
        let mut found = Vec::new();
        let mut ok = Vec::new();
        for (p, i) in probed {
            match self.media_line(&p, &i) {
                Some(l) => found.push(l),
                None => ok.push((p, i)),
            }
        }
        (ok, explain(tr!("読み込みをオフにしている解像度なので、次の動画は読み込みませんでした"), &found).err())
    }
}

/// 止めた理由の文 (何もなければ Ok)
fn explain(lead: &str, found: &[(Tier, String)]) -> Result<(), String> {
    if found.is_empty() {
        return Ok(());
    }
    const SHOW: usize = 6;
    let mut text = lead.to_string();
    for (_, l) in found.iter().take(SHOW) {
        text += &tf!("\n・{l}");
    }
    if found.len() > SHOW {
        text += &tf!("\n…ほか {} 件", found.len() - SHOW);
    }
    // 32K をオンにすると 16K もオンになるので、案内は大きいほうだけ
    let t = if found.iter().any(|f| f.0 == Tier::K32) { Tier::K32 } else { Tier::K16 };
    text += &format!("\n{}", t.hint());
    Err(text)
}

fn name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// 今の設定で、動画を読み込んでよいか（`Allowed::check_media`）
pub fn check_media(path: &Path, info: &MediaInfo) -> Result<(), String> {
    // ふつうの大きさなら設定ファイルを読まない
    Allowed::default().check_media(path, info).or_else(|_| Allowed::load().check_media(path, info))
}

/// 今の設定で、プロジェクトを読み込んでよいか（`Allowed::check_project`）
pub fn check_project(p: &Project) -> Result<(), String> {
    Allowed::default().check_project(p).or_else(|_| Allowed::load().check_project(p))
}

/// 編集で、OFF の段階の動画・タイムラインが新しくできていれば、その理由（`before` は編集の前。AI からの編集用。画面ではタイムライン設定の窓で止める）
pub fn check_edit(before: &Project, after: &Project) -> Result<(), String> {
    if Allowed::default().found(after).is_empty() {
        return Ok(());
    }
    let a = Allowed::load();
    let old = a.found(before);
    let new: Vec<_> = a.found(after).into_iter().filter(|f| !old.contains(f)).collect();
    explain(tr!("読み込みをオフにしている解像度のものができるので、この編集はしません"), &new)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFF: Allowed = Allowed { k16: false, k32: false };
    const K16: Allowed = Allowed { k16: true, k32: false };
    const K32: Allowed = Allowed { k16: false, k32: true };

    #[test]
    fn tiers() {
        assert_eq!(Tier::of(7680, 4320), None);
        assert_eq!(Tier::of(8192, 8192), None);
        assert_eq!(Tier::of(8194, 4320), Some(Tier::K16));
        // 10K・12K は 16K の段階。境目は 16384 まで
        for (w, h, name) in [(10240, 5760, "10K"), (12288, 6912, "12K"), (12288, 6144, "12K"), (16384, 8192, "16K"), (8194, 4320, "16K"), (10240, 4320, "16K"), (12000, 5000, "16K")] {
            assert_eq!((Tier::of(w, h), Tier::K16.name(w, h)), (Some(Tier::K16), name), "{w}x{h}");
        }
        assert_eq!((Tier::of(8193, 100), Tier::of(16385, 100)), (Some(Tier::K16), Some(Tier::K32)));
        assert_eq!(Tier::of(8640, 15360), Some(Tier::K16));
        assert_eq!(Tier::of(16384, 12288), Some(Tier::K16));
        assert_eq!(Tier::of(32768, 16384), Some(Tier::K32));
        assert_eq!(Tier::of(17280, 30720), Some(Tier::K32));
        assert_eq!(Tier::of(0, 0), None);
    }

    fn info(w: u32, h: u32, still: bool) -> MediaInfo {
        serde_json::from_value(serde_json::json!({"duration": "3", "video": {"stream_index": 0, "codec": "hevc", "width": w, "height": h, "frame_rate": "30", "pix_fmt": "yuv420p", "still": still}, "audio": []})).unwrap()
    }

    /// 32K がオンなら 16K も読み込む。静止画と 8K までは止めない
    #[test]
    fn media_by_setting() {
        let p = Path::new("C:/v/a.mkv");
        for a in [OFF, K16, K32] {
            assert!(a.check_media(p, &info(8192, 4320, false)).is_ok());
            assert!(a.check_media(p, &info(20000, 10000, true)).is_ok(), "静止画");
            assert_eq!(a.check_media(p, &info(15360, 8640, false)).is_ok(), a.k16 || a.k32);
            assert_eq!(a.check_media(p, &info(30720, 17280, false)).is_ok(), a.k32);
        }
        let e = OFF.check_media(p, &info(15360, 8640, false)).unwrap_err();
        let (ok, why) = K16.split(vec![(p.into(), info(1920, 1080, false)), ("C:/v/b.mkv".into(), info(15360, 8640, false)), ("C:/v/c.mkv".into(), info(30720, 17280, false))]);
        assert_eq!(ok.len(), 2);
        assert!(why.is_some_and(|w| w.contains("c.mkv") && !w.contains("b.mkv")));
        assert!(e.contains("a.mkv") && e.contains("16K (15360x8640)") && e.contains("「16K動画読み込み(ベータ)」"), "{e}");
    }

    /// 動画かタイムラインのどちらかが OFF の段階なら、プロジェクトを止める
    #[test]
    fn project_by_setting() {
        let mut p = Project::new("t", Default::default());
        assert!(OFF.check_project(&p).is_ok());
        lemonteavideo_core::command::apply(&mut p, &lemonteavideo_core::Command::AddMedia { path: "C:/v/big.mkv".into(), info: Some(info(32768, 16384, false)), proxy: None, fingerprint: None }).unwrap();
        assert!(OFF.check_project(&p).unwrap_err().contains("big.mkv") && K16.check_project(&p).is_err() && K32.check_project(&p).is_ok());
        let settings = lemonteavideo_core::SequenceSettings { width: 15360, height: 8640, ..Default::default() };
        lemonteavideo_core::command::apply(&mut p, &lemonteavideo_core::Command::CreateTimeline { name: "大".into(), settings: Some(settings) }).unwrap();
        let e = OFF.check_project(&p).unwrap_err();
        assert!(e.contains("「大」の解像度: 16K") && !e.contains(Tier::K16.setting()) && e.contains(Tier::K32.setting()), "{e}");
        assert!(K16.check_project(&p).is_err() && K32.check_project(&p).is_ok());
        assert!(Allowed { k16: true, k32: true }.check_project(&p).is_ok());
    }
}
