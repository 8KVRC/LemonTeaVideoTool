//! 試験用の、偽の機器。つなぐ・抜く・送るを、試験や自己テストから決める

use super::{Sink, lock};
use crate::clock::ticks as now;
use std::sync::{Arc, Mutex, Weak};

/// 差し込まれている機器の名前と、開いている相手
static ALL: Mutex<Vec<(String, Vec<Weak<Sink>>)>> = Mutex::new(Vec::new());

/// つなぐ
pub fn plug(name: &str) {
    let mut all = lock(&ALL);
    if !all.iter().any(|a| a.0 == name) {
        all.push((name.into(), Vec::new()));
    }
}

/// 抜く
pub fn unplug(name: &str) {
    lock(&ALL).retain(|a| a.0 != name);
}

/// 機器から、3 バイトを送る。開いている相手がいれば true
pub fn send(name: &str, bytes: [u8; 3]) -> bool {
    let to: Vec<Arc<Sink>> = lock(&ALL).iter().filter(|a| a.0 == name).flat_map(|a| &a.1).filter_map(Weak::upgrade).collect();
    to.iter().for_each(|t| t(now(), bytes));
    !to.is_empty()
}

pub fn list() -> Vec<String> {
    lock(&ALL).iter().map(|a| a.0.clone()).collect()
}

pub fn open(id: &str, to: &Sink) -> Option<Arc<Sink>> {
    let mut all = lock(&ALL);
    let a = all.iter_mut().find(|a| a.0 == id)?;
    let s = Arc::new(to.clone());
    a.1.push(Arc::downgrade(&s));
    Some(s)
}
