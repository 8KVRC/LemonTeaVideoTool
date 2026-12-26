//! 見つからない素材に当てるファイルを調べて、場所を変える命令（`Command::RelinkMedia`）を作る。画面と MCP で共通。
//! フォルダの中から探すのは `lemonteavideo_core::relink::search`。

use lemonteavideo_core::command::Command;
use lemonteavideo_core::{Fingerprint, Media, MediaInfo, ProxyOrigin, ProxyRef, Rational, io, relink};
use std::path::{Path, PathBuf};

/// 素材の代わりに使うファイルを調べた結果
#[derive(Clone, Debug)]
pub struct Checked {
    pub path: PathBuf,
    pub info: MediaInfo,
    pub fingerprint: Option<Fingerprint>,
    /// 前の素材と中身が同じか（指紋）。前の記録がなければ None
    pub same: Option<bool>,
    /// 前の素材と違う所（画面に出す文）。中身が違っても、長さ・大きさ・音声の数などがそろっていれば空
    pub differences: Vec<String>,
}

impl Checked {
    /// 前と同じ素材とみなせるか（利用者に確かめずに当ててよい）
    pub fn matches(&self) -> bool {
        self.same.unwrap_or(self.differences.is_empty())
    }
}

/// 素材 `m` の代わりに `file` を使えるかを調べる。使えなければ理由
pub fn check(m: &Media, file: &Path) -> Result<Checked, String> {
    let path = std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf());
    let fingerprint = io::fingerprint(&path).map_err(|e| tf!("{} を読めません: {e}", path.display()))?;
    // 素材の読み込みのプラグインで変換した中間ファイルは、作り直すと中身が変わりうるので、長さなどで比べる
    let same = m.fingerprint.as_ref().filter(|_| io::imported_original(m).is_none()).map(|f| *f == fingerprint);
    let fingerprint = Some(fingerprint);
    // 中身が同じなら、情報は今のまま（素材の映像の確認で選んだ映像トラックなども）
    if let (Some(true), Some(info)) = (same, &m.info) {
        return Ok(Checked { path, info: info.clone(), fingerprint, same, differences: Vec::new() });
    }
    let info = crate::probe::probe(&path).map_err(|e| tf!("{} を読めません: {e}", path.display()))?;
    crate::large::check_media(&path, &info)?;
    let differences = match &m.info {
        Some(old) if !relink::same_kind(old, &info) => return Err(tr!("種類 (動画・画像・音声) の違うファイルには変えられません").into()),
        Some(old) => differences(old, &info),
        None => Vec::new(),
    };
    Ok(Checked { path, info, fingerprint, same, differences })
}

/// 場所を変える命令。前のプロキシが使えなければ（一緒に移った・中身が変わった）、新しい場所のプロキシに替える
pub fn command(m: &Media, c: &Checked) -> Command {
    let keep = c.matches() && m.proxy.as_ref().is_some_and(|px| Path::new(&px.path).exists());
    let proxy = if keep { None } else { proxy_near(m, c) };
    Command::RelinkMedia {
        media_id: m.id.clone(),
        path: c.path.to_string_lossy().into_owned(),
        info: (c.same != Some(true)).then(|| c.info.clone()),
        fingerprint: c.fingerprint.clone(),
        // 中身が違うなら、前のプロキシは使えない。同じなら、見つからなくても残す（あとで戻ってくるかもしれない）
        clear_proxy: proxy.is_none() && !c.matches(),
        proxy,
    }
}

/// 新しい場所にあるプロキシ: 素材の隣の規約の場所。中身が同じ素材なら、前のプロキシと同じ名前のものも（手で選んだものなど）
fn proxy_near(m: &Media, c: &Checked) -> Option<ProxyRef> {
    let sig = m.fx_signature();
    let auto = match &sig {
        None => io::find_conventional_proxy(&c.path),
        // 映像の処理を焼き込んだものは、同じ処理のものだけ
        Some(_) => Some(io::proxy_output_path(&c.path, sig.as_deref())).filter(|p| p.is_file()).or_else(|| io::find_spare_proxy(&c.path, sig.as_deref())),
    };
    let (path, origin, source_fx) = match auto {
        Some(p) => (p, ProxyOrigin::Auto, sig),
        None => {
            let old = m.proxy.as_ref().filter(|_| c.matches())?;
            let (name, dir) = (Path::new(&old.path).file_name()?, c.path.parent()?);
            let p = [dir.join("Proxies").join(name), dir.join(name)].into_iter().find(|p| p.is_file())?;
            (p, old.origin, old.source_fx.clone())
        }
    };
    let alpha = crate::proxy::carries_alpha(Some(&c.info), &path);
    Some(ProxyRef { path: path.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin, source_fx, alpha })
}

/// 前の素材 `old` と新しいファイル `new` の違い。長さは 2 フレームまでの違いは同じとみなす（作り方による端の違い）
fn differences(old: &MediaInfo, new: &MediaInfo) -> Vec<String> {
    let mut out = Vec::new();
    let clock = |d: Rational| {
        let s = (d.as_f64() * 100.0).round() / 100.0;
        format!("{}:{:02}:{:05.2}", (s / 3600.0) as u64, (s / 60.0) as u64 % 60, s % 60.0)
    };
    let still = new.video.as_ref().is_some_and(|v| v.still);
    let frame = old.video.as_ref().map(|v| v.frame_rate.as_f64()).filter(|r| *r > 0.0).map_or(1.0 / 30.0, |r| 1.0 / r);
    if !still && (old.duration.as_f64() - new.duration.as_f64()).abs() > frame * 2.5 {
        out.push(tf!("長さ: {} → {}", clock(old.duration), clock(new.duration)));
    }
    if let (Some(a), Some(b)) = (&old.video, &new.video) {
        if (a.width, a.height) != (b.width, b.height) {
            out.push(tf!("映像の大きさ: {} → {}", format!("{}x{}", a.width, a.height), format!("{}x{}", b.width, b.height)));
        }
        if !still && a.frame_rate != b.frame_rate {
            let fps = |r: Rational| format!("{}", (r.as_f64() * 1000.0).round() / 1000.0);
            out.push(tf!("フレームレート: {} → {}", fps(a.frame_rate), fps(b.frame_rate)));
        }
    }
    let videos = |i: &MediaInfo| if i.video_tracks.is_empty() { usize::from(i.video.is_some()) } else { i.video_tracks.len() };
    if videos(old) != videos(new) {
        out.push(tf!("映像のトラック: {} 本 → {} 本", videos(old), videos(new)));
    }
    if old.audio.len() != new.audio.len() {
        out.push(tf!("音声: {} 本 → {} 本", old.audio.len(), new.audio.len()));
    } else if let Some((a, b)) = old.audio.iter().zip(&new.audio).find(|(a, b)| (a.sample_rate, a.channels) != (b.sample_rate, b.channels)) {
        let form = |x: &lemonteavideo_core::AudioInfo| format!("{} Hz {} ch", x.sample_rate, x.channels);
        out.push(tf!("音声の形式: {} → {}", form(a), form(b)));
    }
    out
}
