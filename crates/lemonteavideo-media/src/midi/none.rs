//! ほかの OS: MIDI の機器は使えない。

use super::Sink;

pub fn list() -> Vec<String> {
    Vec::new()
}

pub struct Port;

impl Port {
    pub fn open(_: &str, _: Sink) -> Result<Port, String> {
        Err(tr!("この OS では、まだ使えません").into())
    }

    pub fn alive(&self) -> bool {
        false
    }
}
