//! ASIO のドライバーで鳴らす（Windows だけ）。
//!
//! ASIO SDK を使う部分は、GPLv3 の別のプログラム（`asio/`）にある。ここは、それを起動して、標準入出力で音と簡単な言葉をやり取りするだけ
//! （決まりは `asio/README.md`）。ドライバーが落ちても、止まるのはそのプログラムだけで、アプリは残る。
//!
//! 同じドライバーは、いつも 1 つだけ読み込む（2 つ同時には開けないものが多い）: 開くとき（`Stream::open`）は、調べているもの・開いている設定画面を先に
//! やめてもらい、鳴らしている間は、調べるためには起動しない（`side`）。ほかの方式や、ほかのドライバーで開く前には、閉じたばかりのものを離す（`release`）。
//! 使うのは `lemonteavideo_playback` の `output`・`speaker` と、選ぶ画面の `lemonteavideo_ui::asio`。
//!
//! ASIO is a registered trademark of Steinberg Media Technologies GmbH.

use crate::ffmpeg_exe::{edit_setting, read_setting};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const PROGRAM: &str = "lemonteavideo-for-asio.exe";
/// やり取りの決まりの版（始めの行）
const HELLO: &str = "lemonteavideo-for-asio 1";
/// ドライバーを読み込むのを待つ長さ（この間、画面は止まる）
const PATIENCE: Duration = Duration::from_secs(10);
/// 終わるように言ってから、強制的に終わらせるまで。向こうの見張り（返ってこないドライバーなら 6 秒で、できるだけのことをして自分から終わる）より長く
const LAST: Duration = Duration::from_secs(10);
/// 閉じてから、止めるまで。この間に同じ形で開き直せば、そのまま使う（タイムラインを切り替えるたびにドライバーを読み込み直すと、
/// そのたびに画面が 1 秒ほど止まることがある。機器にも、続けて何度も開け閉めしないほうがよい）
const LINGER: Duration = Duration::from_secs(2);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------- プログラムと、登録されたドライバー

/// 出力の設定の、機器の欄の値（`asio:<ドライバーの名前>`）
pub fn device(key: &str) -> String {
    format!("asio:{key}")
}

/// 機器の欄の値から、ドライバーの名前を
pub fn parse(device: &str) -> Option<&str> {
    device.strip_prefix("asio:").filter(|k| !k.is_empty())
}

/// 一緒に配るプログラム（この exe のフォルダの `asio` の中。組み立てた所では、同じフォルダ）。なければ、ASIO は使えない
pub fn program() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            if !cfg!(windows) {
                return None;
            }
            if let Some(p) = std::env::var_os("LEMONTEAVIDEO_FOR_ASIO").filter(|_| cfg!(debug_assertions)) {
                return Some(p.into());
            }
            // 試験の exe は target/debug/build/<名前>/<ハッシュ>/out にあるので、開発用のビルドでは深く探す
            let exe = std::env::current_exe().ok()?;
            let near = exe.ancestors().skip(1).take(if cfg!(debug_assertions) { 6 } else { 1 });
            near.flat_map(|d| [d.join("asio").join(PROGRAM), d.join(PROGRAM)]).find(|p| p.is_file())
        })
        .as_deref()
}

/// ASIO のロゴの絵（PNG。`lemonteavideo_ui::asio` が、選ぶ画面に出す）。プログラムと一緒に配る。開発中は `asio/logo` のもの
pub fn logo() -> Option<PathBuf> {
    const NAME: &str = "ASIO-compatible-logo-Steinberg-TM-BW.png";
    let p = program()?;
    p.ancestors().skip(1).take(5).flat_map(|d| [d.join(NAME), d.join("asio").join("logo").join(NAME)]).find(|p| p.is_file())
}

/// `args` を付けて起動する
fn start(args: &[&str]) -> Result<Child, String> {
    let mut c = Command::new(program().ok_or(tr!("ASIO のドライバーを動かすプログラムがありません"))?);
    c.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c.spawn().map_err(|e| tf!("ASIO のドライバーを動かすプログラムを起動できませんでした: {e}"))
}

/// 終わるまで待って、出した行を受け取る。`limit` を過ぎたらやめてもらう。`to` は、途中でやめてもらうための標準入力の置き場所
fn ask(args: &[&str], limit: Duration, to: &Mutex<Option<ChildStdin>>) -> Result<Vec<String>, String> {
    let mut child = start(args)?;
    *lock(to) = child.stdin.take();
    let from = child.stdout.take().ok_or("stdout")?;
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let l = lines.clone();
    let reader = std::thread::spawn(move || BufReader::new(from).lines().map_while(Result::ok).for_each(|line| lock(&l).push(line)));
    let (begin, mut late) = (Instant::now(), false);
    while matches!(child.try_wait(), Ok(None)) {
        if begin.elapsed() > limit && !late {
            // ドライバーを使っている途中で消さない。返ってこないドライバーなら、向こうが、しばらくして自分から終わる
            late = true;
            quit(to);
        }
        if late && begin.elapsed() > limit + LAST {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(if begin.elapsed().as_secs() < 3 { 3 } else { 50 }));
    }
    if late {
        return Err(explain("hung"));
    }
    // 終わる前に書いた行を、読み終わるまで
    let end = Instant::now();
    while !reader.is_finished() && end.elapsed().as_secs() < 1 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let lines = std::mem::take(&mut *lock(&lines));
    if lines.first().map(String::as_str) != Some(HELLO) {
        return Err(other_version());
    }
    match lines.last().map(|l| l.split_once(' ').unwrap_or((l, ""))) {
        Some(("error", why)) => Err(explain(why)),
        Some(("end", _)) => Ok(lines),
        _ => Err(tr!("ドライバーが落ちました").into()),
    }
}

/// 終わるように言って、標準入力を閉じる
fn quit(to: &Mutex<Option<ChildStdin>>) {
    if let Some(mut to) = lock(to).take() {
        let _ = to.write_all(b"quit\n");
    }
}

fn other_version() -> String {
    tr!("ASIO のドライバーを動かすプログラムの版が違います").into()
}

/// 自動の試験では、使っている人のドライバーを開かない（`LEMONTEAVIDEO_AUDIO_DEVICE` のとき。`output::usual` と同じ）。
/// 偽のドライバー（`asio/src/fake.cpp`）はよい
fn allowed(key: &str) -> Result<(), String> {
    if std::env::var_os("LEMONTEAVIDEO_AUDIO_DEVICE").is_some() && !key.starts_with("fake:") { Err("試験では、本物のドライバーを開きません".into()) } else { Ok(()) }
}

static DRIVERS: Mutex<Option<Vec<(String, String)>>> = Mutex::new(None);

/// 登録されたドライバーの、名前（設定に残すもの）と、画面に出す名前。調べるのは、はじめの 1 回だけ（`refresh` で調べ直す）
pub fn drivers() -> Vec<(String, String)> {
    let mut known = lock(&DRIVERS);
    known
        .get_or_insert_with(|| {
            let fake = std::env::var("LEMONTEAVIDEO_FAKE_ASIO").ok().filter(|_| cfg!(debug_assertions)).map(|k| (k, "Fake Driver".to_string()));
            let found = program().and_then(|_| ask(&["list"], Duration::from_secs(5), &Mutex::default()).ok()).unwrap_or_default();
            found.iter().filter_map(|l| l.strip_prefix("driver ")?.split_once('\t')).map(|(k, n)| (k.to_string(), n.to_string())).chain(fake).collect()
        })
        .clone()
}

/// ドライバーの一覧と、分かっていることを、次に使うときに調べ直す
pub fn refresh() {
    *lock(&DRIVERS) = None;
    lock(&FACTS).clear();
}

/// 画面に出す名前
pub fn name(key: &str) -> String {
    drivers().into_iter().find(|d| d.0 == key).map_or_else(|| key.to_string(), |d| d.1)
}

// ---------------------------------------------------------------- ドライバーごとの設定

/// ドライバーごとの設定（設定ファイルの "audio_asio" に、ドライバーの名前ごと。全機能共通）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    /// バッファの大きさ（フレーム）。0 なら、ドライバーが勧めるもの
    pub buffer: u32,
    /// 使う出力の、最初の番号（0 から）
    pub first: u32,
    /// 使う出力の数（2・6 = 5.1・8 = 7.1）
    pub channels: u32,
    /// サンプリングレートを、タイムラインに合わせずに、ドライバーの今のままにする
    pub own_rate: bool,
}

impl Default for Choice {
    fn default() -> Self {
        Choice { buffer: 0, first: 0, channels: 2, own_rate: false }
    }
}

impl Choice {
    const KEY: &str = "audio_asio";

    pub fn load(key: &str) -> Choice {
        Choice::from_json(&read_setting(Self::KEY).unwrap_or_default()[key])
    }

    fn from_json(v: &Value) -> Choice {
        let n = |k: &str| v[k].as_u64().and_then(|n| u32::try_from(n).ok());
        Choice { buffer: n("buffer").unwrap_or(0).min(65_536), first: n("first").unwrap_or(0).min(1_000), channels: n("channels").filter(|n| [2, 6, 8].contains(n)).unwrap_or(2), own_rate: v["own_rate"].as_bool().unwrap_or(false) }
    }

    fn to_json(self) -> Value {
        json!({"buffer": self.buffer, "first": self.first, "channels": self.channels, "own_rate": self.own_rate})
    }

    pub fn save(self, key: &str) {
        edit_setting(Self::KEY, |all| {
            let mut all = all.filter(Value::is_object).unwrap_or_else(|| json!({}));
            all[key] = self.to_json();
            Some(all)
        });
        forgive(key);
    }
}

// ---------------------------------------------------------------- ドライバーについて分かっていること

/// ドライバーの言うこと
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// 出力の名前
    pub outputs: Vec<String>,
    /// バッファの大きさ（最小・最大・勧めるもの・刻み。刻みの -1 は、2 倍ごと）
    pub sizes: (i64, i64, i64, i64),
    /// 受け付けるサンプリングレート（鳴らしている間に知ったものには、ない）
    pub rates: Vec<u32>,
    /// そのときのサンプリングレート（分からなければ 0）
    pub rate: u32,
}

impl Facts {
    /// 1 行を読む。ドライバーのことでなければ false
    fn read(&mut self, word: &str, rest: &str) -> bool {
        match word {
            "driver" => {}
            "outputs" => self.outputs.clear(),
            "output" => self.outputs.push(rest.split_once(' ').map_or("", |x| x.1).to_string()),
            "buffers" => {
                let v: Vec<i64> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
                if let [a, b, c, d] = v[..] {
                    self.sizes = (a, b, c, d);
                }
            }
            "rate" => self.rate = rest.parse().unwrap_or(0),
            "rates" => self.rates = rest.split(' ').filter_map(|n| n.parse().ok()).collect(),
            _ => return false,
        }
        true
    }

    fn of(lines: &[String]) -> Facts {
        let mut f = Facts::default();
        for l in lines {
            let (word, rest) = l.split_once(' ').unwrap_or((l, ""));
            f.read(word, rest);
        }
        f
    }

    /// 選べるバッファの大きさ（選べないドライバーなら空）
    pub fn buffers(&self) -> Vec<u32> {
        let (min, max, preferred, step) = self.sizes;
        if min <= 0 || min >= max || step == 0 {
            return Vec::new();
        }
        let mut v: Vec<i64> = if step < 0 {
            std::iter::successors(Some(min), |n| Some(n * 2)).take_while(|n| *n <= max).collect()
        } else {
            // 細かく選べるものは、よく使う大きさだけ（刻みの倍数。`asio/src/proto.rs` の `pick_buffer` と同じ）
            [16, 32, 48, 64, 96, 128, 160, 192, 240, 256, 320, 384, 480, 512, 640, 768, 960, 1024, 1536, 2048, 3072, 4096, 8192].into_iter().filter(|n| (min..=max).contains(n) && n % step == 0).chain([preferred]).collect()
        };
        v.sort_unstable();
        v.dedup();
        v.into_iter().filter_map(|n| u32::try_from(n).ok()).collect()
    }
}

/// 分かっていること（None は、調べているところ）
static FACTS: Mutex<Facted> = Mutex::new(Vec::new());
type Facted = Vec<(String, Option<Result<Facts, String>>)>;

fn know(key: &str, f: Option<Result<Facts, String>>) {
    let mut all = lock(&FACTS);
    all.retain(|x| x.0 != key);
    all.push((key.to_string(), f));
}

/// 調べて、だめだったことを忘れる（次の `facts` で、もう一度調べる）
pub fn ask_again(key: &str) {
    lock(&FACTS).retain(|x| x.0 != key || !matches!(x.1, Some(Err(_))));
}

/// ドライバーの設定画面で、バッファの大きさを変えた: 次からも、ドライバーのものを使う
fn follow(key: &str) {
    let c = Choice::load(key);
    if c.buffer != 0 {
        Choice { buffer: 0, ..c }.save(key);
    }
}

/// ドライバーのこと。まだ分かっていなければ、裏で調べて None（分かったら `done`）。できなければ、そのわけ
pub fn facts(key: &str, done: impl FnOnce() + Send + 'static) -> Option<Result<Facts, String>> {
    // 鳴らしている間は、そのプログラムの言ったこと（調べるために、もう 1 つ起動しない）
    if let Some(f) = live(key).map(|s| lock(&s.facts).clone()).filter(|f| !f.outputs.is_empty()) {
        return Some(Ok(f));
    }
    if let Some(f) = lock(&FACTS).iter().find(|x| x.0 == key) {
        return f.1.clone();
    }
    know(key, None);
    let key = key.to_string();
    std::thread::spawn(move || {
        let r = allowed(&key).map_or_else(|e| Some(Err(e)), |_| side(&key, false));
        let r = r.map(|r| r.map(|lines| Facts::of(&lines)));
        // 調べている間に鳴らし始めていれば、そちらで分かったものを残す。鳴らすために途中でやめたなら、分からないままにして、次に聞かれたときに
        let known = lock(&FACTS).iter().any(|x| x.0 == key && x.1.is_some());
        match r {
            _ if known => {}
            Some(r) => know(&key, Some(r)),
            None => lock(&FACTS).retain(|x| x.0 != key),
        }
        done();
    });
    None
}

/// 調べる・設定画面を開くために動かしているもの
#[derive(Default)]
struct Side {
    key: String,
    panel: bool,
    /// やめるように言われた
    stop: AtomicBool,
    to: Mutex<Option<ChildStdin>>,
}

static SIDES: Mutex<Vec<Arc<Side>>> = Mutex::new(Vec::new());
/// ドライバーを読み込む順番待ち（ドライバーごと）
static GATES: Mutex<Vec<(String, Arc<Mutex<()>>)>> = Mutex::new(Vec::new());

fn gate(key: &str) -> Arc<Mutex<()>> {
    let mut all = lock(&GATES);
    if let Some(g) = all.iter().find(|x| x.0 == key) {
        return g.1.clone();
    }
    all.push((key.to_string(), Arc::default()));
    all[all.len() - 1].1.clone()
}

/// ドライバーのことを調べる（`panel` なら、設定画面を開いて、閉じるまで待つ）。鳴らしている・鳴らすためにやめたなら None
fn side(key: &str, panel: bool) -> Option<Result<Vec<String>, String>> {
    let s = Arc::new(Side { key: key.to_string(), panel, ..Default::default() });
    lock(&SIDES).push(s.clone());
    let r = {
        let g = gate(key);
        let _one = lock(&g);
        if live(key).is_some() || s.stop.load(Acquire) {
            None
        } else {
            release(None);
            // （設定画面は、長く開いていてもよい）
            let (word, limit) = if panel { ("panel", Duration::from_secs(24 * 3600)) } else { ("info", PATIENCE) };
            Some(if ended(Some(key), LAST + LINGER) { ask(&[word, "--driver", key], limit, &s.to) } else { Err(explain("hung")) })
        }
    };
    lock(&SIDES).retain(|x| !Arc::ptr_eq(x, &s));
    r.filter(|_| !s.stop.load(Acquire))
}

/// できなかったわけを、画面に出す文にする
fn explain(why: &str) -> String {
    let (word, more) = why.split_once(' ').unwrap_or((why, ""));
    // ドライバーの戻り値の意味と、ドライバーの言う文
    let reason = || {
        let (code, text) = more.split_once(' ').unwrap_or((more, ""));
        let code = match code {
            "not-present" => tr!("機器が見つかりません"),
            "malfunction" => tr!("機器の異常です"),
            "mode" => tr!("今の状態ではできません"),
            "clock" => tr!("機器のクロック (同期の信号) が来ていません。同期の設定を確かめてください"),
            "memory" => tr!("メモリが足りません"),
            "parameter" => tr!("ドライバーが受け付けない値です"),
            "position" => tr!("機器が動いていません"),
            "other" => tr!("理由は分かりません"),
            c => c,
        };
        if text.is_empty() { code.to_string() } else { format!("{code} ({text})") }
    };
    match word {
        "unknown" => tf!("ドライバー「{more}」が登録されていません"),
        "load" => tf!("ドライバーを読み込めませんでした ({more})"),
        "init" if more.is_empty() => tr!("ドライバーを始められませんでした (機器がつながっていない・ほかのアプリが使っているなど)").into(),
        "init" => tf!("ドライバーを始められませんでした (機器がつながっていない・ほかのアプリが使っているなど): {more}"),
        "outputs" => tr!("ドライバーに出力がありません").into(),
        "format" => tf!("ドライバーのサンプルの形式 ({more}) に対応していません"),
        "rate" => tr!("ドライバーのサンプリングレートが分かりません").into(),
        "buffers" => tf!("ドライバーのバッファを作れませんでした: {}", reason()),
        "start" => tf!("ドライバーを動かせませんでした: {}", reason()),
        "changed" => tf!("ドライバーのサンプリングレートが {more} Hz に変わりました"),
        "stalled" => tr!("ドライバーが音を受け取らなくなりました (機器を外したなど)").into(),
        "hung" => tr!("ドライバーから返事がありません").into(),
        "nopanel" => tr!("このドライバーには設定画面がありません").into(),
        _ => why.to_string(),
    }
}

// ---------------------------------------------------------------- 鳴らす

/// 音を書く関数（f32 のインターリーブ。長さは フレーム数 × チャンネル数）
pub type Fill = Box<dyn FnMut(&mut [f32]) + Send + 'static>;

/// 開いて分かったこと
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Opened {
    pub rate: u32,
    pub channels: usize,
    /// ドライバーに渡す形式の、使うビット数と、小数か
    pub bits: u16,
    pub float: bool,
}

/// 鳴らしている間の様子
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    pub rate: u32,
    /// バッファの大きさ（フレーム）
    pub buffer: u32,
    /// 作った音が聞こえるまで（フレーム）
    pub latency: u32,
    /// 間に合わずに途切れた回数
    pub gaps: u64,
    /// 言っているレートと、本当の速さが違うとき、本当の速さ（Hz）
    pub speed: Option<u32>,
    /// ドライバーに渡す形式の、使うビット数
    pub bits: u16,
}

#[derive(Default)]
struct Shared {
    quit: AtomicBool,
    dead: AtomicBool,
    /// 閉じて、止めるのを待っている（`LINGER`）
    idle: AtomicBool,
    /// 閉じた回数
    closed: AtomicU32,
    rate: AtomicU32,
    buffer: AtomicU32,
    latency: AtomicU32,
    gaps: AtomicU64,
    speed: AtomicU32,
    bits: AtomicU32,
    /// ドライバーの言ったこと
    facts: Mutex<Facts>,
    fill: Mutex<Option<Fill>>,
    to: Mutex<Option<ChildStdin>>,
}

impl Shared {
    fn send(&self, b: &[u8]) {
        if let Some(to) = lock(&self.to).as_mut() {
            // 書けないのは、相手が終わったとき。読む方で分かる
            let _ = to.write_all(b);
        }
    }
}

/// 鳴らしているもの。落とすと止まる
pub struct Stream {
    shared: Arc<Shared>,
    running: Option<Running>,
    pub opened: Opened,
}

/// 動いているプログラム
struct Running {
    key: String,
    /// 起動したときの引数
    args: Vec<String>,
    child: Child,
    shared: Arc<Shared>,
    opened: Opened,
}

/// このアプリで鳴らしているもの
static LIVE: Mutex<Vec<(String, Weak<Shared>)>> = Mutex::new(Vec::new());
/// 閉じたばかりで、まだ止めていないもの（ドライバーごとに 1 つまで）
static IDLE: Mutex<Vec<Running>> = Mutex::new(Vec::new());
/// 終わるのを待っているもの（ドライバーごと）
static ENDING: Mutex<Vec<(String, JoinHandle<()>)>> = Mutex::new(Vec::new());
/// 前に開いたときのサンプリングレート
static RATES: Mutex<Vec<(String, u32)>> = Mutex::new(Vec::new());
/// 途中で止まった時刻
static STOPPED: Mutex<Option<HashMap<String, Vec<(Instant, u32)>>>> = Mutex::new(None);

/// 閉じたばかりのものを止めて、機器が離れるまで待つ。ほかの方式や、ほかのドライバーで、同じ機器を開けるように（機器を占有するドライバーが多い）。
/// `keep` は、止めずにおくドライバー（同じ形なら、続けて使える）。返ってこないドライバーでも、待つのは 3 秒まで
pub fn release(keep: Option<&str>) {
    {
        // （`IDLE` から外したものは、`ENDING` に入れてから手を離す。どちらにもない間に、ほかのスレッドが開き始めないように）
        let mut idle = lock(&IDLE);
        while let Some(i) = idle.iter().position(|r| Some(r.key.as_str()) != keep) {
            idle.swap_remove(i).end();
        }
    }
    ended(None, Duration::from_secs(3));
}

/// 止めているもの（`key` があれば、そのドライバーのものだけ）が終わるまで、`limit` まで待つ。終わったら true
fn ended(key: Option<&str>, limit: Duration) -> bool {
    let begin = Instant::now();
    loop {
        {
            let mut all = lock(&ENDING);
            all.retain(|t| !t.1.is_finished());
            if !all.iter().any(|t| key.is_none_or(|k| t.0 == k)) {
                return true;
            }
        }
        if begin.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// 選び直した・設定を変えたとき: 何度も止まったドライバーも、もう一度試す。前に開いたときのレートは忘れる
pub fn forgive(key: &str) {
    lock(&STOPPED).get_or_insert_default().remove(key);
    lock(&RATES).retain(|x| x.0 != key);
}

/// 1 分のうちに 3 回止まったドライバーは、開き直さない（レートや形式が変わっただけなら、6 回まで。ほかのアプリと、レートを取り合っていることがある）
fn trusted(key: &str) -> bool {
    lock(&STOPPED).get_or_insert_default().get(key).is_none_or(|v| v.iter().filter(|t| t.0.elapsed() < Duration::from_secs(60)).map(|t| t.1).sum::<u32>() < 3 * CRASH)
}

fn live(key: &str) -> Option<Arc<Shared>> {
    let mut all = lock(&LIVE);
    all.retain(|x| x.1.strong_count() > 0);
    all.iter().filter(|x| x.0 == key).filter_map(|x| x.1.upgrade()).find(|s| ![&s.quit, &s.dead, &s.idle].iter().any(|b| b.load(Relaxed)))
}

/// このアプリで鳴らしているなら、その様子
pub fn now(key: &str) -> Option<Now> {
    let s = live(key).filter(|s| s.rate.load(Acquire) != 0)?;
    Some(Now { rate: s.rate.load(Relaxed), buffer: s.buffer.load(Relaxed), latency: s.latency.load(Relaxed), gaps: s.gaps.load(Relaxed), speed: Some(s.speed.load(Relaxed)).filter(|n| *n != 0), bits: s.bits.load(Relaxed) as u16 })
}

/// 今か、前に開いたときのサンプリングレート（開かないと、どのレートになるかは分からない）
pub fn known_rate(key: &str) -> Option<u32> {
    now(key).map(|n| n.rate).or_else(|| lock(&RATES).iter().find(|x| x.0 == key).map(|x| x.1))
}

/// 開くのを待っている側への知らせ
enum Step {
    Open(Opened),
    Started,
}

impl Stream {
    /// ドライバー `key` を開いて、鳴らし始める。`rates` は望むサンプリングレート（先のものから試す。どれにもできなければ、ドライバーの今のまま）。
    /// `steady` なら、途切れが続いても遅れを変えない（録音の伴奏。その分、はじめから余裕を多めにする）。
    /// `make` は、サンプリングレートとチャンネルの数を受け取って、音を書く関数を作る
    pub fn open(key: &str, rates: &[u32], steady: bool, make: &dyn Fn(u32, usize) -> Fill) -> Result<Stream, String> {
        allowed(key)?;
        if !trusted(key) {
            return Err(tr!("ドライバーが何度も止まったので、使うのをやめています (出力の設定で選び直すと、もう一度試します)").into());
        }
        let c = Choice::load(key);
        let list = |v: &[u32]| v.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let (buffer, first, channels, rates) = (c.buffer.to_string(), c.first.to_string(), c.channels.to_string(), list(rates));
        let mut args = vec!["play", "--driver", key, "--buffer", &buffer, "--first", &first, "--channels", &channels];
        if !c.own_rate && !rates.is_empty() {
            args.extend(["--rate", &rates]);
        }
        if steady {
            args.extend(["--ahead", "10", "--steady"]);
        }
        let args: Vec<String> = args.into_iter().map(String::from).collect();
        // 調べている・設定画面を開いているなら、やめてもらって、終わるのを待つ
        let (g, begin) = (gate(key), Instant::now());
        let _one = loop {
            for s in lock(&SIDES).iter().filter(|s| s.key == key) {
                s.stop.store(true, Release);
                quit(&s.to);
            }
            match g.try_lock() {
                Ok(one) => break one,
                Err(std::sync::TryLockError::Poisoned(p)) => break p.into_inner(),
                Err(_) if begin.elapsed() > LAST * 2 => return Err(explain("hung")),
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        // （ほかのスレッドが、ちょうど閉じるところかもしれないので、少しだけ待つ）
        let begin = Instant::now();
        while live(key).is_some() {
            if begin.elapsed() > Duration::from_millis(600) {
                return Err(tr!("このドライバーは、このアプリのほかの所で使っています").into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // 閉じたばかりのものと同じ形なら、そのまま続ける
        match take_idle(key) {
            Some(r) if r.args == args && !r.shared.dead.load(Acquire) => {
                let stream = Stream { shared: r.shared.clone(), opened: r.opened, running: Some(r) };
                *lock(&stream.shared.fill) = Some(make(stream.opened.rate, stream.opened.channels));
                stream.shared.idle.store(false, Release);
                return Ok(stream);
            }
            Some(r) => r.end(),
            None => {}
        }
        release(None);
        if !ended(Some(key), LAST + LINGER) {
            return Err(explain("hung"));
        }
        let mut child = start(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
        let shared = Arc::new(Shared::default());
        *lock(&shared.to) = child.stdin.take();
        let from = child.stdout.take().ok_or("stdout")?;
        let (tx, rx) = mpsc::channel();
        let (s, k) = (shared.clone(), key.to_string());
        std::thread::Builder::new().name("asio".into()).spawn(move || run(from, &k, &s, &tx)).map_err(|e| e.to_string())?;
        let mut r = Running { key: key.to_string(), args, child, shared, opened: Opened::default() };
        // （ドライバーを読み込んでいる途中で消さない。向こうは、返ってきたら片付けて、返ってこなければ、しばらくして自分から終わる）
        let hung = |r: Running| {
            r.end();
            stopped(key, CRASH);
            Err(explain("hung"))
        };
        match rx.recv_timeout(PATIENCE) {
            Ok(Ok(Step::Open(o))) => r.opened = o,
            Ok(Err(e)) => {
                r.end();
                return Err(e);
            }
            _ => return hung(r),
        }
        *lock(&r.shared.fill) = Some(make(r.opened.rate, r.opened.channels));
        lock(&LIVE).push((key.to_string(), Arc::downgrade(&r.shared)));
        {
            let mut all = lock(&RATES);
            all.retain(|x| x.0 != key);
            all.push((key.to_string(), r.opened.rate));
        }
        r.shared.send(b"start\n");
        match rx.recv_timeout(PATIENCE) {
            Ok(Ok(Step::Started)) => Ok(Stream { shared: r.shared.clone(), opened: r.opened, running: Some(r) }),
            Ok(Err(e)) => {
                r.end();
                Err(e)
            }
            _ => hung(r),
        }
    }

    /// 作った音が聞こえるまで（フレーム）
    pub fn latency(&self) -> u32 {
        self.shared.latency.load(Relaxed)
    }

    /// バッファの大きさ（フレーム）
    pub fn buffer(&self) -> u32 {
        self.shared.buffer.load(Relaxed)
    }

    /// 鳴らせなくなった（ドライバーが落ちた・機器を外した・レートが変わった）。開き直すまで鳴らない
    pub fn lost(&self) -> bool {
        self.shared.dead.load(Relaxed)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // この先は、音を書く関数を呼ばない
        *lock(&self.shared.fill) = None;
        let Some(r) = self.running.take() else { return };
        if r.shared.dead.load(Acquire) {
            return r.end();
        }
        let (mine, n) = (r.shared.clone(), r.shared.closed.fetch_add(1, AcqRel) + 1);
        {
            // （閉じたことにするのと、`IDLE` に入れるのの間に、ほかのスレッドが開き始めないように）
            let mut idle = lock(&IDLE);
            mine.idle.store(true, Release);
            if let Some(i) = idle.iter().position(|x| x.key == r.key) {
                idle.swap_remove(i).end();
            }
            idle.push(r);
        }
        std::thread::spawn(move || {
            std::thread::sleep(LINGER);
            // 開き直していなければ止める（開き直して、また閉じたものなら、そのときの待ちが止める）
            let mut idle = lock(&IDLE);
            if let Some(i) = idle.iter().position(|r| Arc::ptr_eq(&mine, &r.shared) && mine.closed.load(Acquire) == n) {
                idle.swap_remove(i).end();
            }
        });
    }
}

fn take_idle(key: &str) -> Option<Running> {
    let mut idle = lock(&IDLE);
    let at = idle.iter().position(|r| r.key == key)?;
    Some(idle.swap_remove(at))
}

impl Running {
    /// 止める。ドライバーを止めるのに時間がかかることがあるので、裏で待つ。次に開くときは、終わってから（`release`）
    fn end(mut self) {
        let (s, key) = (self.shared.clone(), self.key.clone());
        s.quit.store(true, Release);
        *lock(&s.fill) = None;
        let t = std::thread::spawn(move || {
            let begin = Instant::now();
            // 終わるように言って、標準入力を閉じる（書いている途中のまま止まっていれば、待たない）
            while begin.elapsed() < Duration::from_secs(1) {
                if let Ok(mut to) = s.to.try_lock() {
                    if let Some(mut to) = to.take() {
                        let _ = to.write_all(b"quit\n");
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            while matches!(self.child.try_wait(), Ok(None)) {
                if begin.elapsed() > LAST {
                    let _ = self.child.kill();
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = self.child.wait();
        });
        lock(&ENDING).push((key, t));
    }
}

/// 止まったことの重さ。レートや形式が変わっただけ（設定画面で変えたなど）なら 1
const CRASH: u32 = 2;

fn stopped(key: &str, weight: u32) {
    let mut all = lock(&STOPPED);
    let v = all.get_or_insert_default().entry(key.to_string()).or_default();
    v.retain(|t| t.0.elapsed() < Duration::from_secs(60));
    v.push((Instant::now(), weight));
}

/// 頼まれた分の音を作って渡し、知らせを受け取る。相手が終わるまで続ける
fn run(from: ChildStdout, key: &str, s: &Shared, tx: &mpsc::Sender<Result<Step, String>>) {
    pro_audio();
    let mut from = BufReader::new(from);
    let (mut line, mut sound, mut bytes) = (String::new(), Vec::<f32>::new(), Vec::<u8>::new());
    let (mut facts, mut now, mut why, mut started, mut calm) = (Facts::default(), Opened::default(), None, false, false);
    loop {
        line.clear();
        if !matches!(from.read_line(&mut line), Ok(1..)) {
            break;
        }
        let l = line.trim_end();
        let (word, rest) = l.split_once(' ').unwrap_or((l, ""));
        let number = |k: &str| rest.split(' ').find_map(|x| x.strip_prefix(k)?.strip_prefix('=')).and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
        match word {
            // 分けて作ると、2 つ目からは「早く頼まれた」ことになる（`speaker::open_told` は、頼まれた時刻から、鳴る時刻を求める）
            "need" => {
                // （1 秒より多いことは、ふつうはない。それでも、頼まれた数だけは返す。足りないと、その先がずっと間に合わなくなる）
                let n = rest.parse::<usize>().unwrap_or(0).min(now.rate as usize * 60);
                sound.clear();
                sound.resize(n * now.channels, 0.0);
                if let Some(f) = lock(&s.fill).as_mut() {
                    f(&mut sound);
                }
                bytes.clear();
                let _ = writeln!(bytes, "pcm {}", sound.len() * 4);
                bytes.extend(sound.iter().flat_map(|x| x.to_le_bytes()));
                s.send(&bytes);
            }
            "open" => {
                let o = Opened { rate: number("rate"), channels: number("channels") as usize, bits: number("bits") as u16, float: number("float") != 0 };
                s.buffer.store(number("buffer"), Relaxed);
                s.latency.store(number("latency"), Relaxed);
                s.bits.store(o.bits.into(), Relaxed);
                // （本当の速さは、作り直すたびに測り直す）
                s.speed.store(0, Relaxed);
                s.rate.store(o.rate, Release);
                facts.rate = o.rate;
                *lock(&s.facts) = facts.clone();
                know(key, Some(Ok(facts.clone())));
                if now == Opened::default() && o.rate > 0 && o.channels > 0 {
                    now = o;
                    let _ = tx.send(Ok(Step::Open(o)));
                }
            }
            "started" => {
                started = true;
                let _ = tx.send(Ok(Step::Started));
            }
            "latency" => s.latency.store(rest.parse().unwrap_or(0), Relaxed),
            "gaps" => s.gaps.store(rest.parse().unwrap_or(0), Relaxed),
            "speed" => s.speed.store(rest.parse().unwrap_or(0), Relaxed),
            // （音を待たせないように、裏で書く）
            "follow" => {
                let key = key.to_string();
                std::thread::spawn(move || follow(&key));
            }
            "nopanel" => *lock(&PANEL) = Some((key.to_string(), explain("nopanel"))),
            // （ドライバーの片付けに時間がかかることがあるので、終わるのは待たない）
            "error" => {
                calm = rest.starts_with("changed");
                why = Some(explain(rest));
                break;
            }
            "lemonteavideo-for-asio" if l != HELLO => {
                why = Some(other_version());
                break;
            }
            _ => _ = facts.read(word, rest),
        }
    }
    let quit = || s.quit.load(Acquire);
    if !quit() {
        s.dead.store(true, Release);
        if started {
            stopped(key, if calm { 1 } else { CRASH });
        }
    }
    let _ = tx.send(Err(why.unwrap_or_else(|| tr!("ドライバーが落ちました").into())));
    // アプリの時計が止まらないように、開き直すまで、音を捨てながら同じ速さで進める
    let block = (now.rate as usize / 100).max(1);
    let mut next = Instant::now();
    while started && !quit() {
        sound.clear();
        sound.resize(block * now.channels, 0.0);
        if let Some(f) = lock(&s.fill).as_mut() {
            f(&mut sound);
        }
        next += Duration::from_secs_f64(block as f64 / now.rate as f64);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}

/// このスレッドを、音のために優先してもらう
fn pro_audio() {
    #[cfg(windows)]
    {
        let mut task = 0;
        // SAFETY: task は書き込める
        unsafe { windows_sys::Win32::System::Threading::AvSetMmThreadCharacteristicsW(windows_sys::core::w!("Pro Audio"), &mut task) };
    }
}

// ---------------------------------------------------------------- ドライバーの設定画面

/// 設定画面を開けなかったドライバーと、そのわけ
static PANEL: Mutex<Option<(String, String)>> = Mutex::new(None);

/// ドライバーの設定画面を開く。鳴らしている間は、鳴らしているプログラムに開いてもらう（同じドライバーを、2 つ同時には開けないことが多い）。
/// 閉じたら（すぐ返ってくるものでは、開いたら）`done`
pub fn panel(key: &str, done: impl FnOnce() + Send + 'static) {
    *lock(&PANEL) = None;
    forgive(key);
    // 相手の窓が、前に出られるように
    #[cfg(windows)]
    // SAFETY: 引数は、決まった値
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY);
    }
    // もう開いている
    if lock(&SIDES).iter().any(|s| s.panel && s.key == key) {
        return;
    }
    let (key, live) = (key.to_string(), live(key));
    std::thread::spawn(move || {
        match live {
            Some(s) => s.send(b"panel\n"),
            None => {
                let before = lock(&FACTS).iter().find(|x| x.0 == key).and_then(|x| x.1.clone()?.ok());
                if let Some(Err(e)) = allowed(&key).map_or_else(|e| Some(Err(e)), |_| side(&key, true)) {
                    *lock(&PANEL) = Some((key.clone(), e));
                }
                let forget = || lock(&FACTS).retain(|x| x.0 != key);
                // 変えたかもしれないので、調べ直す。本体で大きさを選んでいれば、ここで調べて、変えたものに従う（レートも変わったときは、そのせいかもしれないので、従わない）
                match before.filter(|_| Choice::load(&key).buffer != 0) {
                    Some(b) => {
                        know(&key, None);
                        match side(&key, false) {
                            Some(r) => {
                                let r = r.map(|l| Facts::of(&l));
                                if r.as_ref().is_ok_and(|f| f.rate == b.rate && f.sizes.2 != b.sizes.2) {
                                    follow(&key);
                                }
                                know(&key, Some(r));
                            }
                            None => forget(),
                        }
                    }
                    None => forget(),
                }
            }
        }
        done();
    });
}

/// 設定画面を開けなかったわけ
pub fn panel_error(key: &str) -> Option<String> {
    lock(&PANEL).as_ref().filter(|p| p.0 == key).map(|p| p.1.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_values() {
        assert_eq!(parse(&device("Xonar の例 (64)")), Some("Xonar の例 (64)"));
        for other in ["", "asio:", "{0.0.0.00000000}.{abc}", "ltv:jp.x|y"] {
            assert_eq!(parse(other), None, "{other}");
        }
    }

    #[test]
    fn choices_are_kept() {
        let c = Choice { buffer: 256, first: 2, channels: 6, own_rate: true };
        assert_eq!(Choice::from_json(&c.to_json()), c);
        assert_eq!(Choice::from_json(&Value::Null), Choice::default());
        // 読めない値は、はじめのものに
        assert_eq!(Choice::from_json(&json!({"buffer": -1, "first": "x", "channels": 3, "own_rate": 1})), Choice::default());
    }

    #[test]
    fn sizes_to_choose() {
        let of = |a, b, c, d| Facts { sizes: (a, b, c, d), ..Default::default() }.buffers();
        assert_eq!(of(64, 1024, 256, -1), [64, 128, 256, 512, 1024]);
        assert_eq!(of(48, 200, 96, -1), [48, 96, 192]);
        assert_eq!(of(48, 480, 144, 48), [48, 96, 144, 192, 240, 384, 480]);
        assert_eq!(of(4, 300, 100, 32), [32, 64, 96, 100, 128, 160, 192, 256]);
        // 本物のドライバーの言う値
        assert_eq!(of(4, 15360, 480, 64), [64, 128, 192, 256, 320, 384, 480, 512, 640, 768, 960, 1024, 1536, 2048, 3072, 4096, 8192]);
        for fixed in [of(512, 512, 512, 0), of(64, 2048, 256, 0), of(0, 0, 0, 0)] {
            assert!(fixed.is_empty());
        }
    }

    #[test]
    fn facts_are_read() {
        let mut f = Facts::default();
        for l in ["driver Some Driver", "outputs 2", "output 0 Analog Out 1", "output 1 ", "buffers 64 2048 256 -1", "rates 44100 48000", "rate 44100"] {
            let (w, r) = l.split_once(' ').unwrap();
            assert!(f.read(w, r), "{l}");
        }
        assert_eq!(f, Facts { outputs: vec!["Analog Out 1".into(), "".into()], sizes: (64, 2048, 256, -1), rates: vec![44100, 48000], rate: 44100 });
        assert!(!f.read("something", "new"));
    }

    #[test]
    fn reasons_are_told() {
        assert_eq!(explain("init the driver says"), "ドライバーを始められませんでした (機器がつながっていない・ほかのアプリが使っているなど): the driver says");
        assert_eq!(explain("start malfunction broken wire"), "ドライバーを動かせませんでした: 機器の異常です (broken wire)");
        assert_eq!(explain("buffers memory"), "ドライバーのバッファを作れませんでした: メモリが足りません");
        assert_eq!(explain("changed 44100"), "ドライバーのサンプリングレートが 44100 Hz に変わりました");
        assert_eq!(explain("something new"), "something new");
    }
}
