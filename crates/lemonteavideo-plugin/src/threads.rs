//! プラグインが作るスレッド・子プロセスを、CPU の載せ分け（`lemonteavideo_media::cpu`）に合わせるための差し込み口。
//!
//! この crate は media に依存しないので、載せ分けの関数は使う側（render の `init_threads`）が `set_hooks` で渡す。
//! 渡されていなければ何もしない（スレッドの数は全部の論理プロセッサ）。
//! - OpenFX の並列の関数（`multiThread`）が作るスレッド: 呼んだスレッドと同じ集合に載せる
//! - LTV のホストの関数（API 1.2 の `thread_placement`・`enter_thread_placement`）: プラグインが自分で作るスレッドを載せる
//! - プラグインを調べる別のプロセス: 裏の仕事に載せる

use std::sync::OnceLock;

/// 載せ分けの関数。`token` は「今のスレッドの載せ先」を表す数（0 = 指定なし）
#[derive(Clone, Copy)]
pub struct Hooks {
    /// 今のスレッドの載せ先
    pub current: fn() -> u64,
    /// 今のスレッドを `token` の載せ先に載せる
    pub enter: fn(u64),
    /// `token` の載せ先で並列に処理するときのスレッドの数
    pub count: fn(u64) -> usize,
    /// 子プロセスを裏の仕事の集合に載せる
    pub place_child_background: fn(&std::process::Child),
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// 載せ分けの関数を渡す（最初の 1 回だけ効く）
pub fn set_hooks(h: Hooks) {
    let _ = HOOKS.set(h);
}

/// 今のスレッドの載せ先（渡されていなければ 0）
pub fn current() -> u64 {
    HOOKS.get().map(|h| (h.current)()).unwrap_or(0)
}

/// 今のスレッドを `token` の載せ先に載せる（0・渡されていなければ何もしない）
pub fn enter(token: u64) {
    if token != 0 {
        if let Some(h) = HOOKS.get() {
            (h.enter)(token);
        }
    }
}

/// `token` の載せ先で並列に処理するときのスレッドの数（渡されていなければ全部の論理プロセッサ）
pub fn count(token: u64) -> usize {
    HOOKS.get().map(|h| (h.count)(token)).unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)).max(1)
}

/// 子プロセスを裏の仕事の集合に載せる（渡されていなければ何もしない）
pub fn place_child_background(c: &std::process::Child) {
    if let Some(h) = HOOKS.get() {
        (h.place_child_background)(c);
    }
}
