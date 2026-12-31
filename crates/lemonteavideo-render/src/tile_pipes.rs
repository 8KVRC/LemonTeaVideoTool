//! タイルに分けた書き出し（`export_tile_grid`）で、タイルごとに別の名前付きパイプで FFmpeg にフレームを送る。
//!
//! 16K（yuv420p で 1 枚 302 MB）を 1 本のパイプ（標準入力）で送ると、約 3 コマ/秒で詰まる（2026-12-17、RTX 5090 の PC）。
//! タイル（8192x6144 で 75 MB）ごとに 4 本のパイプで同時に送ると約 17 コマ/秒出る。FFmpeg には、タイルの数だけの
//! 生の映像の入力（`\\.\pipe\...`）として渡し、タイルごとにエンコーダーを付けて 1 本の MKV に書く（`tile_pipe_args`）。
//! 全体のフレームは 1 つを分け合い（`Arc`）、タイルごとのスレッドが自分の範囲を写して送る。

use lemonteavideo_media::child::Killer;
use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::{Sender, SyncSender};

/// 生のフレームの面ごとの (横の間引き, 縦の間引き)。RGB の形式は扱わない（書き出しは YUV）
fn planes_of(pix_fmt: &str) -> (Vec<(u32, u32)>, usize) {
    let sb = if pix_fmt.ends_with("le") || pix_fmt.ends_with("be") { 2 } else { 1 };
    let d = if pix_fmt.starts_with("yuv444") {
        (1, 1)
    } else if pix_fmt.starts_with("yuv422") {
        (2, 1)
    } else {
        (2, 2)
    };
    (vec![(1, 1), d, d], sb)
}

/// パイプの名前（このプロセス・この書き出しで重ならない）。Windows は `\\.\pipe\…`、ほかの OS は一時フォルダの中の FIFO
pub fn pipe_names(n: usize) -> Vec<String> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let name = |k| format!("lemonteavideo-{}-{nanos}-tile{k}", std::process::id());
    if cfg!(windows) { (0..n).map(|k| format!(r"\\.\pipe\{}", name(k))).collect() } else { (0..n).map(|k| std::env::temp_dir().join(name(k)).to_string_lossy().into_owned()).collect() }
}

/// `ffmpeg_args`（色のタグを入れたあと）の映像の入力（標準入力の生の映像 1 本）を、タイルごとの名前付きパイプの入力にする。
/// 音声・チャプターの入力の番号をずらし、映像はタイルごとの映像トラック（title は `tile_title`）にする
pub fn tile_pipe_args(args: &mut Vec<String>, w: u32, h: u32, cols: u32, rows: u32, names: &[String]) -> bool {
    let n = (cols * rows) as usize;
    let Some(i_in) = args.windows(2).position(|a| a[0] == "-i" && a[1] == "-") else { return false };
    let Some(s) = args[..i_in].iter().position(|a| a == "-f") else { return false };
    let section: Vec<String> = args[s..i_in + 2].to_vec();
    let (tw, th) = (w / cols, h / rows);
    let mut inputs = Vec::new();
    for name in names.iter().take(n) {
        let mut sec = section.clone();
        if let Some(k) = sec.iter().position(|a| a == "-s") {
            sec[k + 1] = format!("{tw}x{th}");
        }
        let last = sec.len() - 1;
        sec[last] = name.clone();
        inputs.extend(sec);
    }
    args.splice(s..i_in + 2, inputs);
    // 後ろの入力の番号をずらす（音声 1 → n、チャプター 2 → n + 1）
    for k in 0..args.len().saturating_sub(1) {
        if args[k] == "-map" {
            if let Some(rest) = args[k + 1].strip_prefix("1:") {
                args[k + 1] = format!("{n}:{rest}");
            }
        }
        if args[k] == "-map_chapters" && args[k + 1] == "2" {
            args[k + 1] = (n + 1).to_string();
        }
    }
    let Some(m) = args.windows(2).position(|a| a[0] == "-map" && a[1] == "0:v") else { return false };
    let maps: Vec<String> = (0..n).flat_map(|k| ["-map".to_string(), format!("{k}:v")]).collect();
    args.splice(m..m + 2, maps);
    let out = args.pop().unwrap();
    for r in 0..rows {
        for c in 0..cols {
            let k = r * cols + c;
            args.extend([format!("-metadata:s:v:{k}"), format!("title={}", crate::tile_title(w, h, cols, rows, c, r))]);
        }
    }
    args.push(out);
    true
}

/// これより画素の多い映像（32K）は、タイルごとの NVENC のメモリを減らす（`fit_vram`）
const LEAN_ABOVE: u64 = 16384 * 16384;

/// 32K をタイルごとの NVENC（ffmpeg.exe）で書くとき、GPU のメモリに収まるように、フレームを何枚も抱える設定（マルチパス・先読み・
/// B フレーム）を使わない。30720x17280 の AV1（タイル 12 枚）は、web のプリセットのままでは 32 GB の GPU でも開けず、これで 22.5 GB
/// （docs/HIGH_RES_16K_32K.md の 6.14）。変えたら true。`args` の最後は出力のファイル
pub fn fit_vram(args: &mut Vec<String>, w: u32, h: u32) -> bool {
    let nvenc = args.windows(2).any(|a| matches!(a[0].as_str(), "-c:v" | "-codec:v" | "-vcodec") && a[1].ends_with("_nvenc"));
    if !nvenc || w as u64 * h as u64 <= LEAN_ABOVE {
        return false;
    }
    let Some(out) = args.pop() else { return false };
    for (k, v) in [("-multipass", "disabled"), ("-rc-lookahead", "0"), ("-bf", "0"), ("-surfaces", "4"), ("-delay", "0")] {
        while let Some(i) = args.iter().position(|a| a == k || a.strip_prefix(k).is_some_and(|r| r.starts_with(":v"))) {
            args.drain(i..(i + 2).min(args.len()));
        }
        args.extend([k.to_string(), v.to_string()]);
    }
    args.push(out);
    true
}

/// パイプへ 1 度に書く大きさ（パイプのバッファと同じ）
const WRITE_PART: usize = 4 << 20;

/// FFmpeg の標準エラーを終わりまで読む。`killer` があれば（タイルごとのパイプのとき）、FFmpeg の中のどれかの処理が失敗した時点で
/// FFmpeg を止める。1 つのタイルのエンコーダーを開けないと、FFmpeg はそのタイルのパイプだけ読むのをやめて、ほかのタイルの続きを待つ。
/// こちらはそのパイプに送り終えるのを待つので、止めないと、どちらも待ったままになる
pub fn read_errors(stderr: impl std::io::Read, killer: Option<Killer>) -> String {
    use std::io::BufRead;
    let mut r = std::io::BufReader::new(stderr);
    let (mut all, mut line) = (Vec::new(), Vec::new());
    while r.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        if let Some(k) = &killer {
            // 版によって「with error code: …」か「with error: …」
            if String::from_utf8_lossy(&line).contains("Task finished with error") {
                k.kill();
            }
        }
        all.append(&mut line);
    }
    String::from_utf8_lossy(&all).into_owned()
}

/// タイルごとのパイプと送るスレッド
pub struct TilePipes {
    names: Vec<String>,
    txs: Vec<SyncSender<Arc<Vec<u8>>>>,
    threads: Vec<std::thread::JoinHandle<std::io::Result<()>>>,
}

impl TilePipes {
    /// パイプを作る（FFmpeg を起動する前に）。フレームは `pix_fmt` の `w` x `h`。写し終えた全体のフレームは `recycle` へ返す
    pub fn start(names: Vec<String>, w: u32, h: u32, cols: u32, rows: u32, pix_fmt: &str, recycle: Sender<Vec<u8>>) -> std::io::Result<TilePipes> {
        let (planes, sb) = planes_of(pix_fmt);
        let (tw, th) = (w / cols, h / rows);
        // 途中で失敗して抜けても、作ったスレッドは Drop が終わらせる
        let mut me = TilePipes { names, txs: Vec::new(), threads: Vec::new() };
        for k in 0..me.names.len() {
            let pipe = create_pipe(&me.names[k])?;
            let (tx, rx) = std::sync::mpsc::sync_channel::<Arc<Vec<u8>>>(1);
            me.txs.push(tx);
            let (c, r) = (k as u32 % cols, k as u32 / cols);
            let planes = planes.clone();
            let recycle = recycle.clone();
            me.threads.push(std::thread::Builder::new().name(format!("tile-send-{k}")).spawn(move || -> std::io::Result<()> {
                let mut f = connect(pipe)?;
                let mut tile: Vec<u8> = Vec::new();
                for full in rx {
                    tile.clear();
                    let mut off = 0usize;
                    for &(dx, dy) in &planes {
                        let (pw, ph) = ((w / dx) as usize * sb, (h / dy) as usize);
                        let (rw, x0, y0, rh) = ((tw / dx) as usize * sb, (c * tw / dx) as usize * sb, (r * th / dy) as usize, (th / dy) as usize);
                        for y in y0..y0 + rh {
                            let p = off + y * pw + x0;
                            tile.extend_from_slice(&full[p..p + rw]);
                        }
                        off += pw * ph;
                    }
                    // 全部のタイルが写し終えたら、全体のフレームを合成へ返す（最後に放したスレッドが返す）
                    if let Ok(v) = Arc::try_unwrap(full) {
                        let _ = recycle.send(v);
                    }
                    // 小分けに書く（1 度に 66 MB を 12 本のパイプへ書くと、Windows の資源不足のエラー 1450 になった）
                    for part in tile.chunks(WRITE_PART) {
                        f.write_all(part)?;
                    }
                }
                Ok(())
            })?);
        }
        Ok(me)
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// 全体のフレームを 1 枚送る（FFmpeg が終わっていたら false）
    pub fn send(&self, buf: Vec<u8>) -> bool {
        let a = Arc::new(buf);
        self.txs.iter().all(|t| t.send(a.clone()).is_ok())
    }

    /// 送り終える（パイプを閉じる）
    pub fn finish(mut self) -> std::io::Result<()> {
        self.txs.clear();
        let mut r = Ok(());
        for t in std::mem::take(&mut self.threads) {
            match t.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => r = r.and(Err(e)),
                Err(_) => r = r.and(Err(std::io::Error::other(tr!("タイルを送るスレッドが異常終了しました")))),
            }
        }
        r
    }
}

/// FFmpeg を起動できなかったなどで `finish` まで行かなかったとき: まだつながれていないパイプを自分でつないで閉じ、
/// 待っている送るスレッドを終わらせる
impl Drop for TilePipes {
    fn drop(&mut self) {
        self.txs.clear();
        if !self.threads.is_empty() {
            self.names.iter().for_each(|n| release(n));
        }
    }
}

/// FFmpeg（`pid`）が終わったら、まだつながれていないパイプを自分でつないで閉じ、待っている送るスレッドを止める
/// （FFmpeg が途中で失敗すると、開かれないパイプのスレッドが待ち続けるため）
pub fn watch(pid: u32, names: Vec<String>) {
    std::thread::spawn(move || {
        wait_process(pid);
        names.iter().for_each(|n| release(n));
    });
}

#[cfg(windows)]
mod sys {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_OUTBOUND;
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT};
    use windows_sys::Win32::System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

    pub fn create_pipe(name: &str) -> std::io::Result<OwnedHandle> {
        let w: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: 名前は 0 で終わる UTF-16。返したハンドルは OwnedHandle が閉じる
        let h = unsafe { CreateNamedPipeW(w.as_ptr(), PIPE_ACCESS_OUTBOUND, PIPE_TYPE_BYTE | PIPE_WAIT, 1, 4 << 20, 0, 0, std::ptr::null()) };
        if h == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(h as _) })
    }

    pub fn connect(h: OwnedHandle) -> std::io::Result<std::fs::File> {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: h は有効なパイプのハンドル
        let ok = unsafe { ConnectNamedPipe(h.as_raw_handle() as _, std::ptr::null_mut()) };
        if ok == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
            return Err(std::io::Error::last_os_error());
        }
        Ok(std::fs::File::from(h))
    }

    /// つながれるのを待っているスレッドを、自分でつないで放す（待っていなければ、開けないだけ）
    pub fn release(name: &str) {
        let _ = std::fs::OpenOptions::new().read(true).open(name);
    }

    pub fn wait_process(pid: u32) {
        // SAFETY: 開けなければ何もしない。開いたハンドルは OwnedHandle が閉じる
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return;
            }
            let h = OwnedHandle::from_raw_handle(h as _);
            use std::os::windows::io::AsRawHandle;
            WaitForSingleObject(h.as_raw_handle() as _, INFINITE);
        }
    }
}

#[cfg(unix)]
mod sys {
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::PathBuf;

    /// FIFO を作る（つなぐときに消す。つなぐ前に落ちると、大きさのないファイルが一時フォルダに残る）
    pub fn create_pipe(name: &str) -> std::io::Result<PathBuf> {
        let c = std::ffi::CString::new(name)?;
        // SAFETY: c は 0 で終わる文字列
        if unsafe { libc::mkfifo(c.as_ptr(), 0o600) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(name.into())
    }

    /// 読む側（ffmpeg）が開くまで待つ（その間に `release` されたら失敗）。開いたあとは、名前は要らない
    pub fn connect(p: PathBuf) -> std::io::Result<std::fs::File> {
        let f = loop {
            // ふつうに開くと、だれも読まないときに待ち続けて、放せない
            match std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(&p) {
                Err(e) if e.raw_os_error() == Some(libc::ENXIO) => std::thread::sleep(std::time::Duration::from_millis(2)),
                r => break r?,
            }
        };
        let _ = std::fs::remove_file(&p);
        // 書くときは、空くまで待つ形に戻す
        // SAFETY: 開いているファイルの設定を読んで、書くだけ
        unsafe {
            let fd = std::os::fd::AsRawFd::as_raw_fd(&f);
            let now = libc::fcntl(fd, libc::F_GETFL);
            if now < 0 || libc::fcntl(fd, libc::F_SETFL, now & !libc::O_NONBLOCK) < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(f)
    }

    /// つながれるのを待っているスレッドを放す（つながったあとなら、何も起きない）
    pub fn release(name: &str) {
        let _ = std::fs::remove_file(name);
    }

    /// 子のプロセスが終わるまで待つ（終わりは受け取らない。受け取るのは `Child::wait`）
    pub fn wait_process(pid: u32) {
        // SAFETY: info は書き込める siginfo_t
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            while libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) != 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {}
        }
    }
}

use sys::{connect, create_pipe, release, wait_process};

#[cfg(test)]
mod tests {
    use super::*;

    /// 32K の NVENC だけ、メモリを使う設定を外す（ほかの設定と出力の位置はそのまま）
    #[test]
    fn fit_vram_only_for_32k_nvenc() {
        let base: Vec<String> = "-i - -c:v av1_nvenc -preset p7 -multipass fullres -rc-lookahead 29 -bf:v 2 -cq 35 out.mkv".split(' ').map(String::from).collect();
        let mut a = base.clone();
        assert!(!fit_vram(&mut a, 16384, 16384) && a == base);
        assert!(fit_vram(&mut a, 30720, 17280));
        assert_eq!(a.join(" "), "-i - -c:v av1_nvenc -preset p7 -cq 35 -multipass disabled -rc-lookahead 0 -bf 0 -surfaces 4 -delay 0 out.mkv");
        let cpu: Vec<String> = ["-i", "-", "-c:v", "libsvtav1", "-bf", "2", "out.mkv"].map(String::from).to_vec();
        let mut b = cpu.clone();
        assert!(!fit_vram(&mut b, 30720, 17280) && b == cpu);
    }

    /// ffmpeg を起動できなかったとき: だれもつながないまま捨てても、送るスレッドが残らない
    #[test]
    fn dropping_unconnected_pipes_ends_threads() {
        let mut p = TilePipes::start(pipe_names(4), 64, 64, 2, 2, "yuv420p", std::sync::mpsc::channel().0).unwrap();
        let threads = std::mem::take(&mut p.threads);
        // Drop と同じことを、スレッドを手元に残して確かめる
        p.txs.clear();
        p.names.iter().for_each(|n| release(n));
        let t0 = std::time::Instant::now();
        while !threads.iter().all(|t| t.is_finished()) {
            assert!(t0.elapsed().as_secs() < 10, "送るスレッドが残った");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// FFmpeg の中の処理が失敗した行（版によって文言が違う）を読んだら、FFmpeg を止める。ほかのエラーの行では止めない
    #[test]
    fn stops_ffmpeg_when_a_task_fails() {
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            return;
        }
        let run = |text: &str| {
            let mut child = std::process::Command::new(&ff).args(["-loglevel", "quiet", "-re", "-f", "lavfi", "-i", "color=s=16x16:r=10", "-t", "20", "-f", "null", "-"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
            let s = read_errors(std::io::Cursor::new(text.as_bytes().to_vec()), Killer::new(&child));
            assert_eq!(s, text);
            std::thread::sleep(std::time::Duration::from_millis(300));
            let ended = child.try_wait().unwrap().is_some();
            let _ = child.kill();
            let _ = child.wait();
            ended
        };
        assert!(run("[vost#0:6/hevc_nvenc @ 0] Task finished with error: Invalid argument\nあと\n"));
        assert!(run("[vost#0:6/hevc_nvenc @ 0] Task finished with error code: -22 (Invalid argument)\n"));
        assert!(!run("[hevc_nvenc @ 0] ほかのエラー\n"));
    }

    #[test]
    fn pipe_args() {
        let mut a: Vec<String> = [
            "-hide_banner", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", "320x240", "-framerate", "30", "-colorspace", "bt709", "-i", "-",
            "-f", "s16le", "-i", "a.raw", "-f", "ffmetadata", "-i", "c.txt", "-map", "0:v", "-map", "1:a", "-map_chapters", "2", "-c:v", "x", "out.mkv",
        ]
        .map(String::from)
        .to_vec();
        let names: Vec<String> = (0..4).map(|k| format!("P{k}")).collect();
        assert!(tile_pipe_args(&mut a, 320, 240, 2, 2, &names));
        let s = a.join(" ");
        assert!(s.contains("-f rawvideo -pix_fmt yuv420p -s 160x120 -framerate 30 -colorspace bt709 -i P0 -f rawvideo"), "{s}");
        assert!(s.contains("-i P3 -f s16le -i a.raw"), "{s}");
        assert!(s.contains("-map 0:v -map 1:v -map 2:v -map 3:v -map 4:a -map_chapters 5"), "{s}");
        assert!(s.ends_with("-metadata:s:v:3 title=BR 2x2 320x240 160x120+160+120 out.mkv"), "{s}");
    }
}
