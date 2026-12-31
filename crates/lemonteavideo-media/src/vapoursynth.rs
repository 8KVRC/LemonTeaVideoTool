//! インターレース解除 高品質の QTGMC（利用者がこの PC に入れた VapourSynth と havsfunc）。
//!
//! - VapourSynth・QTGMC は同梱しない（GPL・ライセンスの無いものを含むため）。入っていれば `vspipe.exe` を呼んで使う
//! - 調べる（`status`。1 回だけ）: `vspipe.exe`（環境変数 `LEMONTEAVIDEO_VSPIPE` → PATH → 既定の入れる場所）→ `vspipe --version` →
//!   小さなスクリプトで havsfunc・QTGMC が使うプラグイン・素材を読むプラグイン（L-SMASH Works / BestSource / ffms2）を確かめる
//! - 読む: 素材ごとのスクリプト（`script`）を一時フォルダに書き、`vspipe -c y4m <スクリプト> - --start <フレーム>` の標準出力の
//!   y4m を読む（`Y4mReader`）。シークは開き直す。出るフレームレートは 2 倍（1 フィールドを 1 フレームに。bwdif の高品質と同じ）
//! - プロキシは bwdif で作る（QTGMC は元素材を読むとき＝書き出しと、プロキシを使わないプレビューだけ）

use crate::{MediaError, Result};
use ffmpeg_next as ff;
use lemonteavideo_core::{Deinterlace, FieldOrder, QualityMethod, SourceFx};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

/// この PC の VapourSynth の状態
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// vspipe.exe がない・動かない
    Missing(String),
    /// VapourSynth はあるが QTGMC を使えない（havsfunc・プラグインが足りない）
    NoQtgmc { vspipe: PathBuf, version: String, reason: String },
    /// QTGMC を使える。`source` は素材を読むプラグイン（lsmas / bs / ffms2）
    Ready { vspipe: PathBuf, version: String, source: String },
}

impl Status {
    pub fn ready(&self) -> bool {
        matches!(self, Status::Ready { .. })
    }

    /// 画面に出す短い説明
    pub fn describe(&self) -> String {
        match self {
            Status::Missing(r) => tf!("VapourSynth が見つかりません ({r})"),
            Status::NoQtgmc { version, reason, .. } => tf!("VapourSynth {version} はありますが、QTGMC を使えません ({reason})"),
            Status::Ready { version, source, .. } => tf!("VapourSynth {version} と QTGMC を使えます (素材は {source} で読みます)"),
        }
    }
}

static STATUS: OnceLock<Status> = OnceLock::new();

/// この PC の VapourSynth の状態（最初に呼んだときに 1 回だけ調べる。数秒かかることがある）
pub fn status() -> &'static Status {
    STATUS.get_or_init(detect)
}

/// 調べ終わっていれば状態（画面のスレッドで待たないため）
pub fn status_if_known() -> Option<&'static Status> {
    STATUS.get()
}

/// 裏のスレッドで調べ始める
pub fn detect_in_background() {
    if STATUS.get().is_none() {
        std::thread::spawn(|| {
            status();
        });
    }
}

/// vspipe.exe の場所
pub fn find_vspipe() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("LEMONTEAVIDEO_VSPIPE").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            let p = d.join(format!("vspipe{}", std::env::consts::EXE_SUFFIX));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut cands = Vec::new();
    if let Some(p) = env("ProgramFiles") {
        cands.push(p.join("VapourSynth").join("core").join("vspipe.exe"));
        cands.push(p.join("VapourSynth").join("vspipe.exe"));
    }
    if let Some(p) = env("LOCALAPPDATA") {
        cands.push(p.join("Programs").join("VapourSynth").join("core").join("vspipe.exe"));
    }
    if let Some(p) = env("APPDATA") {
        cands.push(p.join("Python").join("Scripts").join("vspipe.exe"));
    }
    cands.into_iter().find(|p| p.is_file())
}

pub(crate) fn no_window(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

/// 確かめるスクリプト（結果は標準エラーに印を付けて書く）
const CHECK_SCRIPT: &str = r#"import sys
import vapoursynth as vs
core = vs.core
srcs = [n for n in ("lsmas", "bs", "ffms2") if hasattr(core, n)]
print("LTV-VS-SOURCES:" + ",".join(srcs), file=sys.stderr)
try:
    import havsfunc
    print("LTV-VS-HAVSFUNC:ok", file=sys.stderr)
except Exception as e:
    print("LTV-VS-HAVSFUNC:" + str(e).replace("\n", " "), file=sys.stderr)
missing = []
if not hasattr(core, "mv"):
    missing.append("mvtools")
if not any(hasattr(core, n) for n in ("nnedi3", "znedi3", "nnedi3cl")):
    missing.append("nnedi3")
print("LTV-VS-MISSING:" + ",".join(missing), file=sys.stderr)
core.std.BlankClip(length=1).set_output()
"#;

fn detect() -> Status {
    let Some(vspipe) = find_vspipe() else { return Status::Missing(tr!("vspipe.exe がありません").into()) };
    let out = match no_window(Command::new(&vspipe).arg("--version").stdin(Stdio::null())).output() {
        Ok(o) => o,
        Err(e) => return Status::Missing(tf!("{} を起動できません: {e}", vspipe.display())),
    };
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    let version = text.lines().find_map(|l| l.trim().strip_prefix("Core ")).map(|v| v.split_whitespace().next().unwrap_or(v).to_string()).unwrap_or_else(|| "?".into());
    let dir = std::env::temp_dir().join("lemonteavideo_vapoursynth");
    let _ = std::fs::create_dir_all(&dir);
    let script = dir.join("check.vpy");
    if let Err(e) = std::fs::write(&script, CHECK_SCRIPT) {
        return Status::NoQtgmc { vspipe, version, reason: tf!("確かめるスクリプトを書けません: {e}") };
    }
    let o = no_window(Command::new(&vspipe).arg("--info").arg(&script).arg("-").stdin(Stdio::null())).output();
    let err = match o {
        Ok(o) => String::from_utf8_lossy(&o.stderr).to_string() + &String::from_utf8_lossy(&o.stdout),
        Err(e) => return Status::NoQtgmc { vspipe, version, reason: tf!("スクリプトを実行できません: {e}") },
    };
    let get = |k: &str| err.lines().find_map(|l| l.trim().strip_prefix(k)).map(str::to_string);
    let sources = get("LTV-VS-SOURCES:").unwrap_or_default();
    let hav = get("LTV-VS-HAVSFUNC:");
    let missing = get("LTV-VS-MISSING:").unwrap_or_default();
    let mut reasons = Vec::new();
    match hav.as_deref() {
        Some("ok") => {}
        Some(e) => reasons.push(tf!("havsfunc を読み込めません: {e}")),
        None => reasons.push(tf!("Python の VapourSynth を使えません: {}", err.lines().last().unwrap_or("").trim())),
    }
    if !missing.is_empty() {
        reasons.push(tf!("QTGMC が使うプラグインがありません: {missing}"));
    }
    let source = sources.split(',').find(|s| !s.is_empty()).map(str::to_string);
    if source.is_none() && hav.is_some() {
        reasons.push(tr!("素材を読むプラグイン (L-SMASH Works / BestSource / ffms2) がありません").into());
    }
    match (reasons.is_empty(), source) {
        (true, Some(source)) => Status::Ready { vspipe, version, source },
        _ => Status::NoQtgmc { vspipe, version, reason: reasons.join(tr!("。")) },
    }
}

/// 高品質で実際に使う方式（`fx` が高品質でなければ None）
pub fn method(fx: &SourceFx) -> Option<QualityMethod> {
    if fx.deinterlace != Deinterlace::Quality {
        return None;
    }
    Some(match fx.quality_method {
        QualityMethod::Bwdif => QualityMethod::Bwdif,
        QualityMethod::Auto | QualityMethod::Qtgmc => {
            if status().ready() {
                QualityMethod::Qtgmc
            } else {
                QualityMethod::Bwdif
            }
        }
    })
}

/// 今の方式の説明（画面に出す。調べ終わっていなければ「調べています」）
pub fn method_label(fx: &SourceFx) -> String {
    let Some(st) = status_if_known() else { return tr!("VapourSynth を調べています...").into() };
    match (fx.quality_method, st.ready()) {
        (QualityMethod::Bwdif, _) => tr!("今の方式: bwdif (動き適応・同梱)").into(),
        (_, true) => tr!("今の方式: QTGMC (VapourSynth)").into(),
        (QualityMethod::Qtgmc, false) => tr!("今の方式: bwdif (動き適応・同梱)。QTGMC を選んでいますが、この PC では使えないため bwdif で読みます").into(),
        (QualityMethod::Auto, false) => tr!("今の方式: bwdif (動き適応・同梱)").into(),
    }
}

/// QTGMC を使うための案内（画面の文言）
pub const INSTALL_GUIDE: &str = nt!("QTGMC を使うには、この PC に次のものを入れてから、このアプリを開き直してください (どれも別のライセンスのソフトなので、このアプリには入っていません)。
1. VapourSynth (64-bit、R63 以降) と、それが使う Python
2. VapourSynth のプラグインの管理 (vsrepo) で、havsfunc と、QTGMC が使うプラグイン (mvtools・znedi3 か nnedi3・fmtconv など) と、素材を読むプラグイン (L-SMASH Works・BestSource・ffms2 のどれか) を入れる。
   例: vsrepo install havsfunc mvtools znedi3 fmtc lsmas
3. vspipe.exe が PATH にあるか、VapourSynth の既定の場所に入っていることを確かめる (違う場所なら環境変数 LEMONTEAVIDEO_VSPIPE に vspipe.exe の場所を書く)
入っていれば、インターレース解除 高品質の「自動」で QTGMC を使います。プロキシは bwdif で作ります (QTGMC は元素材を読むとき = 書き出しなど)");

/// 素材 `src` の映像トラック `stream`（ファイルの中のストリームの番号）を QTGMC で解除するスクリプト（出すのは 1 フィールド 1 フレーム）。
/// `crop` は解除のあとのクロップ（x, y, 幅, 高さ）。`index` は読み込みのプラグインが作る索引の置き場所（ファイル。None なら
/// プラグインの既定 = 素材の隣。素材のフォルダを汚し、書き込めない場所では毎回作り直す）。置き場所を選べない版のプラグインでは既定にする
/// トラックはどの読み込みのプラグインでもファイルの中の番号で指定する（lsmas の stream_index、bs と ffms2 の track）。
/// 指定しないとファイルの最初の映像トラックを読み、別の映像トラックを選んだ素材でも 1 本目の絵になっていた
pub fn script(src: &Path, stream: usize, order: FieldOrder, source: &str, crop: Option<(u32, u32, u32, u32)>, index: Option<&Path>) -> String {
    let quote = |p: &Path| p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    let p = quote(src);
    let open = match source {
        "lsmas" => format!("core.lsmas.LWLibavSource(\"{p}\", stream_index={stream})"),
        "bs" => format!("core.bs.VideoSource(\"{p}\", track={stream})"),
        _ => format!("core.ffms2.Source(\"{p}\", track={stream})"),
    };
    let open = match index {
        Some(i) => {
            let arg = if source == "bs" { "cachepath" } else { "cachefile" };
            format!("None\ntry:\n    clip = {}, {arg}=\"{}\")\nexcept Exception:\n    clip = {open}", &open[..open.len() - 1], quote(i))
        }
        None => open,
    };
    let tff = if order == FieldOrder::Tff { "True" } else { "False" };
    let mut s = format!("import vapoursynth as vs\nimport havsfunc as haf\ncore = vs.core\nclip = {open}\nclip = haf.QTGMC(clip, Preset=\"Slower\", TFF={tff})\n");
    if let Some((x, y, w, h)) = crop {
        s += &format!("clip = core.std.CropAbs(clip, width={w}, height={h}, left={x}, top={y})\n");
    }
    s += "clip.set_output()\n";
    s
}

/// スクリプトを一時フォルダに書く（素材と設定ごとに 1 つ）
pub fn write_script(src: &Path, text: &str) -> Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    src.hash(&mut h);
    text.hash(&mut h);
    let dir = std::env::temp_dir().join("lemonteavideo_vapoursynth");
    std::fs::create_dir_all(&dir).map_err(|e| MediaError::Other(tf!("一時フォルダを作れません: {e}")))?;
    let p = dir.join(format!("qtgmc_{:016x}.vpy", h.finish()));
    std::fs::write(&p, text).map_err(|e| MediaError::Other(tf!("スクリプトを書けません: {e}")))?;
    Ok(p)
}

// ---------------------------------------------------------------------------
// y4m を出す外部のプロセスから読む
// ---------------------------------------------------------------------------

/// y4m（YUV4MPEG2）を標準出力に出すプロセスからフレームを読む。落とすとプロセスを止める（自分で起動したものだけ）
pub struct Y4mReader {
    child: Child,
    out: BufReader<std::process::ChildStdout>,
    pub width: u32,
    pub height: u32,
    pub format: ff::format::Pixel,
    /// フレームレート（分子, 分母）
    pub rate: (u32, u32),
    /// 読んだフレームの数
    pub frames: u64,
    plane: Vec<u8>,
    /// 標準エラーの最後の方（読み続けるスレッド）
    err: Option<std::thread::JoinHandle<String>>,
}

/// 標準エラーを最後まで読むスレッド（読まないと、たくさん書くプロセスが止まる）。返すのは最後の方の行
fn drain(e: std::process::ChildStderr) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut last: std::collections::VecDeque<String> = Default::default();
        for l in BufReader::new(e).split(b'\n').map_while(|l| l.ok()) {
            let l = String::from_utf8_lossy(&l).trim().to_string();
            // 進み具合の行は残さない
            if l.is_empty() || l.starts_with("Frame: ") {
                continue;
            }
            last.push_back(l);
            if last.len() > 6 {
                last.pop_front();
            }
        }
        last.into_iter().collect::<Vec<_>>().join(" / ")
    })
}

impl Y4mReader {
    /// `cmd` を起動して頭を読む
    pub fn spawn(cmd: Command) -> Result<Y4mReader> {
        Self::spawn_opt(cmd)?.map_err(|why| MediaError::Other(tf!("y4m の頭が読めません (外部のプロセスが何も出さずに終わりました) {why}")))
    }

    /// `spawn` の、プロセスが何も出さずに終わったら、その理由（標準エラー）を Err で（範囲の外の --start など）
    pub fn spawn_opt(mut cmd: Command) -> Result<std::result::Result<Y4mReader, String>> {
        let mut child = no_window(cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null())).spawn().map_err(|e| MediaError::Other(tf!("外部のプロセスを起動できません: {e}")))?;
        crate::child::tie(&child);
        // QTGMC（vspipe）は読むスレッドと同じ集合に（プレビューの合成なら前面。載せ分けをするときだけ）。
        // VapourSynth のスレッドの数は vspipe の既定（論理プロセッサの数）のまま
        if let Some(w) = crate::cpu::current_work() {
            crate::cpu::place_child(&child, w);
        }
        let mut out = BufReader::with_capacity(1 << 20, child.stdout.take().unwrap());
        let err = child.stderr.take().map(drain);
        let mut head = String::new();
        out.read_line(&mut head).map_err(|e| MediaError::Other(tf!("y4m の頭を読めません: {e}")))?;
        if head.is_empty() {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Err(err.and_then(|h| h.join().ok()).unwrap_or_default()));
        }
        let (w, h, fmt, rate) = match parse_header(&head) {
            Some(x) => x,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(MediaError::Other(tf!("y4m の頭が読めません: {:?}", head.trim())));
            }
        };
        Ok(Ok(Y4mReader { child, out, width: w, height: h, format: fmt, rate, frames: 0, plane: Vec::new(), err }))
    }

    /// 次のフレームを `f` に読む（終わりなら false）
    pub fn read(&mut self, f: &mut ff::frame::Video) -> Result<bool> {
        let mut line = String::new();
        if self.out.read_line(&mut line).map_err(|e| MediaError::Other(e.to_string()))? == 0 {
            // 終わり。途中で落ちた（失敗で終わった）のを素材の終わりと取り違えない
            let st = self.child.wait().map_err(|e| MediaError::Other(e.to_string()))?;
            if !st.success() {
                let why = self.reason();
                return Err(MediaError::Other(tf!("外部のプロセスが {} フレームを出したところで失敗しました ({st}): {why}", self.frames)));
            }
            return Ok(false);
        }
        if !line.starts_with("FRAME") {
            return Err(MediaError::Other(tr!("y4m のフレームの区切りが読めません").into()));
        }
        if f.format() != self.format || f.width() != self.width || f.height() != self.height {
            *f = ff::frame::Video::new(self.format, self.width, self.height);
        }
        use ff::format::Pixel as P;
        let bytes = if matches!(self.format, P::YUV420P | P::YUV422P | P::YUV444P | P::GRAY8) { 1 } else { 2 };
        for p in 0..f.planes() {
            let (pw, ph) = (f.plane_width(p) as usize, f.plane_height(p) as usize);
            let row = pw * bytes;
            self.plane.resize(row * ph, 0);
            if let Err(e) = self.out.read_exact(&mut self.plane) {
                return Err(MediaError::Other(tf!("y4m のフレームが途中で終わりました: {e} {}", self.reason())));
            }
            let stride = f.stride(p);
            let data = f.data_mut(p);
            for y in 0..ph {
                data[y * stride..y * stride + row].copy_from_slice(&self.plane[y * row..(y + 1) * row]);
            }
        }
        self.frames += 1;
        Ok(true)
    }

    /// 止まった理由（標準エラーの最後の方）。プロセスを止めてから読む
    fn reason(&mut self) -> String {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.err.take().and_then(|h| h.join().ok()).unwrap_or_default()
    }
}

impl Drop for Y4mReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// y4m の頭（`YUV4MPEG2 W.. H.. F.. C..`）
fn parse_header(s: &str) -> Option<(u32, u32, ff::format::Pixel, (u32, u32))> {
    let mut it = s.split_whitespace();
    if it.next()? != "YUV4MPEG2" {
        return None;
    }
    let (mut w, mut h, mut rate, mut c) = (0, 0, (30, 1), "420jpeg".to_string());
    for t in it {
        let (k, v) = t.split_at(1);
        match k {
            "W" => w = v.parse().ok()?,
            "H" => h = v.parse().ok()?,
            "F" => {
                let (a, b) = v.split_once(':')?;
                rate = (a.parse().ok()?, b.parse().ok()?);
            }
            "C" => c = v.to_string(),
            _ => {}
        }
    }
    use ff::format::Pixel as P;
    let fmt = match c.as_str() {
        "420jpeg" | "420paldv" | "420mpeg2" | "420" => P::YUV420P,
        "422" => P::YUV422P,
        "444" => P::YUV444P,
        "420p10" => P::YUV420P10LE,
        "422p10" => P::YUV422P10LE,
        "444p10" => P::YUV444P10LE,
        "420p12" => P::YUV420P12LE,
        "422p12" => P::YUV422P12LE,
        "444p12" => P::YUV444P12LE,
        "420p14" => P::YUV420P14LE,
        "422p14" => P::YUV422P14LE,
        "444p14" => P::YUV444P14LE,
        "420p16" => P::YUV420P16LE,
        "422p16" => P::YUV422P16LE,
        "444p16" => P::YUV444P16LE,
        "mono" => P::GRAY8,
        _ => return None,
    };
    (w > 0 && h > 0).then_some((w, h, fmt, rate))
}

/// デコーダーの QTGMC の読み込み（`VideoDecoder` が持つ）: スクリプトと vspipe、今の読み込み、次のフレームの番号
pub struct VsSource {
    pub vspipe: PathBuf,
    pub script: PathBuf,
    /// フレームレート（最初は素材の情報から決めた値。読み始めたら y4m の頭の値にする）
    pub fps: f64,
    /// VapourSynth のフレーム 0 の時刻（素材の中の時刻 = コンテナの開始からの秒）。映像がコンテナの開始より遅れて始まる
    /// ファイル（放送の録画の .ts など）では 0 より大きい（ほかの経路の `pts × tb − コンテナの開始` と合わせる）
    pub origin: f64,
    /// フレームの数の見込み（映像トラックの長さから。分からなければ None）。終わりの近くで vspipe が何も出さないときの判定に使う
    pub frames: Option<u64>,
    pub reader: Option<Y4mReader>,
    /// 次に読むフレームの番号（シークで変える。読み込みは次に読むときに開き直す）
    pub next: u64,
    /// `vspipe` の代わりに使うコマンド（試験用: y4m を出す任意のコマンド。`{start}` をフレームの番号に置き換える）
    pub test_cmd: Option<Vec<String>>,
}

impl VsSource {
    /// フレーム `n` の時刻（素材の中の秒）
    pub fn time_of(&self, n: u64) -> f64 {
        self.origin + n as f64 / self.fps
    }

    /// 素材の中の時刻 `secs` のフレームの番号
    fn frame_of(&self, secs: f64) -> u64 {
        // コマの選び方は、ほかの読み方と同じ (`cursor::eps`: 始まりが少しだけ後ろのコマまで)
        ((secs - self.origin).max(0.0) * self.fps + crate::cursor::eps(1.0 / self.fps) * self.fps).floor() as u64
    }

    pub fn seek(&mut self, secs: f64) {
        let n = self.frame_of(secs);
        if self.reader.is_some() && n == self.next {
            return;
        }
        self.reader = None;
        self.next = n;
    }

    fn command(&self) -> Command {
        match &self.test_cmd {
            Some(args) => {
                let mut c = Command::new(&args[0]);
                c.args(args[1..].iter().map(|a| a.replace("{start}", &self.next.to_string()).replace("{start_secs}", &format!("{:.6}", self.next as f64 / self.fps))));
                c
            }
            None => {
                let mut c = Command::new(&self.vspipe);
                c.arg("-c").arg("y4m").arg(&self.script).arg("-").arg("--start").arg(self.next.to_string());
                c
            }
        }
    }

    /// 次のフレーム（その番号と一緒に）。終わりなら None
    pub fn read(&mut self, f: &mut ff::frame::Video) -> Result<Option<u64>> {
        if self.reader.is_none() {
            let r = match Y4mReader::spawn_opt(self.command())? {
                Ok(r) => r,
                Err(why) => {
                // 何も出さずに終わった: 終わりの近く（--start がフレームの数を超えた）なら終わり。頭からでも出ないのは失敗
                let near_end = self.frames.is_none_or(|n| self.next + self.fps.ceil() as u64 >= n);
                if self.next > 0 && near_end {
                    return Ok(None);
                }
                return Err(MediaError::Other(tf!("QTGMC (vspipe) がフレーム {} から何も出しませんでした: {why}", self.next)));
                }
            };
            // フレームレートは y4m の頭の値（素材の情報から決めた値と違えば、同じ時刻のフレームから読み直す）
            let (a, b) = r.rate;
            let hdr = if a > 0 && b > 0 { a as f64 / b as f64 } else { self.fps };
            if (hdr - self.fps).abs() > 1e-6 {
                let secs = self.time_of(self.next);
                self.fps = hdr;
                let n = self.frame_of(secs);
                if n != self.next {
                    self.next = n;
                    return self.read(f);
                }
            }
            self.reader = Some(r);
        }
        let r = self.reader.as_mut().unwrap();
        if r.read(f)? {
            let n = self.next;
            self.next += 1;
            Ok(Some(n))
        } else {
            Ok(None)
        }
    }
}

/// QTGMC で読むときの、素材の映像トラックの時刻の決まり（`VsSource` の `origin` と `frames`）。
/// `origin` は映像トラックの開始 − コンテナの開始（秒）、`frames` は出すフレームレート `fps` でのフレームの数の見込み
pub fn timing(ictx: &ff::format::context::Input, st: &ff::format::stream::Stream, fps: f64) -> (f64, Option<u64>) {
    let tb = st.time_base();
    let tbf = tb.numerator() as f64 / tb.denominator().max(1) as f64;
    let container = crate::container_origin(ictx);
    let start = st.start_time();
    let origin = if start == ff::ffi::AV_NOPTS_VALUE { 0.0 } else { (start as f64 * tbf - container).max(0.0) };
    let dur = st.duration();
    let secs = if dur > 0 && dur != ff::ffi::AV_NOPTS_VALUE {
        dur as f64 * tbf
    } else {
        // SAFETY: Input が有効な AVFormatContext を保持している間だけ読む
        let d = unsafe { (*ictx.as_ptr()).duration };
        if d > 0 && d != ff::ffi::AV_NOPTS_VALUE { d as f64 / ff::ffi::AV_TIME_BASE as f64 - origin } else { 0.0 }
    };
    (origin, (secs > 0.0).then(|| (secs * fps).round() as u64))
}

/// QTGMC で読めなかった素材（このアプリを開いている間は bwdif で読む）
static GAVE_UP: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// 素材 `path` を QTGMC で読むのをやめる
pub(crate) fn give_up(path: &Path) {
    let mut v = GAVE_UP.lock().unwrap();
    if !v.iter().any(|p| p == path) {
        v.push(path.to_path_buf());
    }
}

/// QTGMC（mvtools）と y4m で扱える画素の形式か: 4:2:0・4:2:2・4:4:4 の 8〜16 ビットの YUV。NTSC の DV の 4:1:1 などは扱えない
fn supported(pf: ff::format::Pixel) -> bool {
    let Some(d) = pf.descriptor() else { return false };
    // SAFETY: FFmpeg の静的な表を読むだけ
    let (flags, depth) = unsafe { ((*d.as_ptr()).flags, (*d.as_ptr()).comp[0].depth) };
    let yuv = flags & ff::ffi::AV_PIX_FMT_FLAG_RGB as u64 == 0 && d.nb_components() == 3;
    yuv && matches!((d.log2_chroma_w(), d.log2_chroma_h()), (1, 1) | (1, 0) | (0, 0)) && matches!(depth, 8 | 10 | 12 | 14 | 16)
}

/// 読み込みのプラグインの索引の置き場所（素材の場所・大きさ・更新日時ごと）。作れなければ None（プラグインの既定の場所）
fn index_file(path: &Path) -> Option<PathBuf> {
    let dir = lemonteavideo_core::dirs::local()?.join("lemonteavideo").join("vsindex");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(format!("{}.idx", crate::timemap::identity(path)?)))
}

/// 素材を QTGMC で読むか。読むなら読み込みを作る（`fx` は素材の処理、`stream` は映像トラックの番号（ファイルの中）、`pf` はその画素の形式、
/// `order` は使うフィールドの順、`fps` は出すフレームレート、`origin`・`frames` は `timing`）
#[allow(clippy::too_many_arguments)]
pub fn source_for(path: &Path, stream: usize, pf: ff::format::Pixel, fx: &SourceFx, order: FieldOrder, crop: Option<(u32, u32, u32, u32)>, fps: f64, origin: f64, frames: Option<u64>) -> Option<VsSource> {
    if method(fx) != Some(QualityMethod::Qtgmc) || !supported(pf) || GAVE_UP.lock().unwrap().iter().any(|p| p == path) {
        return None;
    }
    let Status::Ready { vspipe, source, .. } = status() else { return None };
    let text = script(path, stream, order, source, crop, index_file(path).as_deref());
    match write_script(path, &text) {
        Ok(script) => Some(VsSource { vspipe: vspipe.clone(), script, fps, origin, frames, reader: None, next: 0, test_cmd: None }),
        Err(e) => {
            eprintln!("QTGMC のスクリプトを書けないので bwdif で読みます: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_and_script() {
        let (w, h, f, r) = parse_header("YUV4MPEG2 W1920 H1080 F60000:1001 Ip A1:1 C420p10 XYSCSS=420P10\n").unwrap();
        assert_eq!((w, h, f, r), (1920, 1080, ff::format::Pixel::YUV420P10LE, (60000, 1001)));
        assert!(parse_header("YUV4MPEG2 W2 H2 Cfoo").is_none());
        let s = script(Path::new(r#"C:\v\a"b.ts"#), 2, FieldOrder::Bff, "lsmas", Some((8, 0, 704, 480)), None);
        assert!(s.contains(r#"core.lsmas.LWLibavSource("C:\\v\\a\"b.ts", stream_index=2)"#), "{s}");
        // 映像トラックは、どの読み込みのプラグインでもファイルの中の番号で指定する（A30 / A45）
        assert!(script(Path::new("a.ts"), 3, FieldOrder::Tff, "bs", None, None).contains(r#"core.bs.VideoSource("a.ts", track=3)"#));
        assert!(script(Path::new("a.ts"), 1, FieldOrder::Tff, "ffms2", None, None).contains(r#"core.ffms2.Source("a.ts", track=1)"#));
        // 索引の置き場所を選べればそこに、選べない版では既定に
        let i = script(Path::new("a.ts"), 1, FieldOrder::Tff, "bs", None, Some(Path::new(r"C:\i\1.idx")));
        assert!(i.contains("clip = None\ntry:\n    clip = core.bs.VideoSource(\"a.ts\", track=1, cachepath=\"C:\\\\i\\\\1.idx\")\nexcept Exception:\n    clip = core.bs.VideoSource(\"a.ts\", track=1)\n"), "{i}");
        // 4:1:1 (NTSC の DV) と RGB は bwdif で
        use ff::format::Pixel as P;
        assert!(supported(P::YUV420P) && supported(P::YUV422P10LE) && supported(P::YUV420P12LE) && supported(P::YUVJ420P));
        assert!(!supported(P::YUV411P) && !supported(P::YUV410P) && !supported(P::GBRP) && !supported(P::None));
        assert!(s.contains("TFF=False"));
        assert!(s.contains("CropAbs(clip, width=704, height=480, left=8, top=0)"));
        // 高品質でなければ使わない
        assert_eq!(method(&SourceFx::default()), None);
        let bw = SourceFx { deinterlace: Deinterlace::Quality, quality_method: QualityMethod::Bwdif, ..Default::default() };
        assert_eq!(method(&bw), Some(QualityMethod::Bwdif));
        assert!(method_label(&bw).contains("bwdif") || method_label(&bw).contains("調べています"));
    }

    /// y4m を出す外部のプロセス（同梱の ffmpeg.exe で代わりに）から読む: 頭・フレーム・シーク（開き直し）
    #[test]
    fn y4m_process_reader() {
        let ff = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !ff.is_file() {
            return;
        }
        crate::init();
        let args: Vec<String> = [ff.to_string_lossy().as_ref(), "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=60,format=yuv420p", "-ss", "{start_secs}", "-t", "1", "-f", "yuv4mpegpipe", "-"].iter().map(|s| s.to_string()).collect();
        let mut src = VsSource { vspipe: PathBuf::new(), script: PathBuf::new(), fps: 60.0, origin: 0.0, frames: Some(60), reader: None, next: 0, test_cmd: Some(args) };
        let mut f = ff::frame::Video::empty();
        assert_eq!(src.read(&mut f).unwrap(), Some(0));
        assert_eq!((f.width(), f.height(), f.format()), (320, 240, ff::format::Pixel::YUV420P));
        let first = f.data(0).to_vec();
        assert_eq!(src.read(&mut f).unwrap(), Some(1));
        assert!(f.data(0) != &first[..], "フレームが進んでいない");
        // シーク: 30 フレーム目から読み直す
        src.seek(0.5);
        assert_eq!(src.read(&mut f).unwrap(), Some(30));
        // 終わり
        src.seek(0.0);
        let mut n = 0;
        while src.read(&mut f).unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, 60);
    }

    /// 途中で落ちたのを素材の終わりとみなさない（理由も伝える）
    #[test]
    fn crash_is_not_the_end() {
        let ff = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !ff.is_file() {
            return;
        }
        crate::init();
        // 5 フレームを出してから、理由を書いて失敗で終わる
        let line = format!("\"{}\" -hide_banner -loglevel error -f lavfi -i testsrc2=size=64x48:rate=50,format=yuv420p -frames:v 5 -f yuv4mpegpipe - & echo broken packet 1>&2 & exit {}3", ff.display(), if cfg!(windows) { "/b " } else { "" });
        let bat = std::env::temp_dir().join(format!("ltv_y4m_crash_{}.{}", std::process::id(), if cfg!(windows) { "bat" } else { "sh" }));
        std::fs::write(&bat, if cfg!(windows) { format!("@echo off\r\n{}\r\n", line.replace(" & ", "\r\n")) } else { line.replace(" & ", "\n") }).unwrap();
        let args = if cfg!(windows) { vec!["cmd".to_string(), "/c".into(), bat.to_string_lossy().into_owned()] } else { vec!["sh".to_string(), bat.to_string_lossy().into_owned()] };
        let mut src = VsSource { vspipe: PathBuf::new(), script: PathBuf::new(), fps: 50.0, origin: 0.0, frames: Some(100), reader: None, next: 0, test_cmd: Some(args) };
        let mut f = ff::frame::Video::empty();
        for n in 0..5 {
            assert_eq!(src.read(&mut f).unwrap(), Some(n));
        }
        let e = src.read(&mut f).unwrap_err().to_string();
        assert!(e.contains("5 フレーム") && e.contains("broken packet"), "{e}");
        let _ = std::fs::remove_file(&bat);
    }

    /// 時刻の原点（映像がコンテナの開始より遅れて始まる）: フレームの時刻とシークのフレームの番号に原点を入れる（A7）
    #[test]
    fn origin_and_end() {
        let mut src = VsSource { vspipe: PathBuf::new(), script: PathBuf::new(), fps: 60.0, origin: 0.3, frames: Some(120), reader: None, next: 0, test_cmd: None };
        src.seek(0.8);
        assert_eq!(src.next, 30);
        assert!((src.time_of(30) - 0.8).abs() < 1e-9);
        // 原点より前は頭
        src.seek(0.1);
        assert_eq!(src.next, 0);
        // 何も出さずに終わるプロセス: 終わりの近くなら終わり（GPU の失敗にもエラーにもしない。A46）、頭からなら失敗
        let quiet: Vec<String> = if cfg!(windows) { &["cmd", "/c", "rem"][..] } else { &["true"] }.iter().map(|s| s.to_string()).collect();
        src.test_cmd = Some(quiet);
        let mut f = ff::frame::Video::empty();
        src.next = 119;
        assert_eq!(src.read(&mut f).unwrap(), None);
        src.next = 0;
        assert!(src.read(&mut f).is_err());
    }

    /// y4m の頭のフレームレートが見込みと違えば、頭の値にして同じ時刻から読む（A7）
    #[test]
    fn header_rate_wins() {
        let ff = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !ff.is_file() {
            return;
        }
        crate::init();
        // 本当は 50 コマ/秒なのに、60 と見込んでいる
        let args: Vec<String> = [ff.to_string_lossy().as_ref(), "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=50,format=yuv420p", "-ss", "{start_secs}", "-t", "1", "-f", "yuv4mpegpipe", "-"].iter().map(|s| s.to_string()).collect();
        let mut src = VsSource { vspipe: PathBuf::new(), script: PathBuf::new(), fps: 60.0, origin: 0.0, frames: None, reader: None, next: 0, test_cmd: Some(args) };
        src.seek(0.5);
        let mut f = ff::frame::Video::empty();
        let n = src.read(&mut f).unwrap().unwrap();
        assert_eq!(src.fps, 50.0);
        assert_eq!(n, 25);
        assert!((src.time_of(n) - 0.5).abs() < 1e-9);
    }
}
