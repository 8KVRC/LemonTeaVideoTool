//! プラグインの画面（Windows のほかでは、まだ開けない）。

use super::Live;
use crate::Result;
use std::sync::Arc;

pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub fn open(_: &Arc<Live>, _: &str, _: usize, _: bool) -> Result<()> {
    Err(tr!("この OS では開けません").into())
}
pub fn close(_: &Live) {}
pub fn is_open(_: &Live) -> bool {
    false
}
pub fn tick(_: &Live) {}
pub fn stack(_: usize) {}
pub fn shot(_: &Live) -> Option<Shot> {
    None
}
