//! WMV 9・VC-1 のエンコーダーのない OS (`super::available` が false になる)

use super::{Packet, Settings};

pub struct Encoder;

impl Encoder {
    pub fn open(_: &Settings) -> Result<Encoder, String> {
        Err("この OS にはありません".into())
    }

    pub fn header(&self) -> &[u8] {
        &[]
    }

    pub fn push(&mut self, _: &[u8], _: &mut Vec<Packet>) -> Result<(), String> {
        Ok(())
    }

    pub fn finish(self, _: &mut Vec<Packet>) -> Result<(), String> {
        Ok(())
    }
}
