// SPDX-License-Identifier: GPL-3.0-only
//! 本体から来る f32 を、ドライバーの形式にする。整数の素材を f32 にしたもの (÷ 2 の累乗) は、そのまま元の値に戻る

/// ドライバーの出力の、サンプルの形式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    /// 1 サンプルのバイト数
    pub bytes: usize,
    /// 使うビット数 (整数で、`bytes` より少なければ、下の方のビットに入れる)
    pub bits: u32,
    pub float: bool,
    pub big_endian: bool,
}

impl Format {
    /// `src` (`stride` 個ずつの並び) の `ch` 番目を、`out` に順に書く
    pub fn write(self, src: &[f32], stride: usize, ch: usize, out: &mut [u8]) {
        for (o, s) in out.chunks_exact_mut(self.bytes).zip(src.iter().skip(ch).step_by(stride)) {
            // 異常な値 (NaN・無限大) は無音に。はみ出しは切る
            let x = if s.is_finite() { s.clamp(-1.0, 1.0) as f64 } else { 0.0 };
            let b = match (self.float, self.bytes) {
                (true, 4) => ((x as f32).to_bits() as u64).to_le_bytes(),
                (true, _) => x.to_bits().to_le_bytes(),
                (false, _) => {
                    let full = (1u64 << (self.bits - 1)) as f64;
                    ((x * full).round().min(full - 1.0) as i64).to_le_bytes()
                }
            };
            o.copy_from_slice(&b[..self.bytes]);
            if self.big_endian {
                o.reverse();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(bytes: usize, bits: u32) -> Format {
        Format { bytes, bits, float: false, big_endian: false }
    }

    fn one(f: Format, x: f32) -> Vec<u8> {
        let mut o = vec![0xEE; f.bytes];
        f.write(&[x], 1, 0, &mut o);
        o
    }

    #[test]
    fn integers_come_back() {
        for k in [-8_388_608i32, -8_388_607, -1, 0, 1, 1_234_567, 8_388_607] {
            let x = k as f32 / 8_388_608.0;
            assert_eq!(one(int(3, 24), x), k.to_le_bytes()[..3]);
            assert_eq!(one(int(4, 24), x), k.to_le_bytes());
            assert_eq!(one(int(4, 32), x), (k << 8).to_le_bytes());
        }
        for k in [-32768i32, -1, 0, 1, 32767] {
            let x = k as f32 / 32768.0;
            assert_eq!(one(int(2, 16), x), (k as i16).to_le_bytes());
            assert_eq!(one(int(4, 16), x), k.to_le_bytes());
            assert_eq!(one(int(4, 20), x), (k << 4).to_le_bytes());
            assert_eq!(one(int(4, 18), x), (k << 2).to_le_bytes());
        }
    }

    #[test]
    fn edges() {
        assert_eq!(one(int(2, 16), 1.0), 32767i16.to_le_bytes());
        assert_eq!(one(int(3, 24), -2.0), (-8_388_608i32).to_le_bytes()[..3]);
        assert_eq!(one(int(4, 32), 1.0), i32::MAX.to_le_bytes());
        assert_eq!(one(int(4, 32), -1.0), i32::MIN.to_le_bytes());
        assert_eq!(one(int(4, 32), f32::NAN), [0; 4]);
        let f = |bytes, big_endian| Format { bytes, bits: bytes as u32 * 8, float: true, big_endian };
        assert_eq!(one(f(4, false), 0.1), 0.1f32.to_le_bytes());
        assert_eq!(one(f(8, false), 0.1), (0.1f32 as f64).to_le_bytes());
        assert_eq!(one(f(4, false), f32::INFINITY), [0; 4]);
        assert_eq!(one(f(4, true), -0.3), (-0.3f32).to_be_bytes());
        assert_eq!(one(Format { big_endian: true, ..int(3, 24) }, 0.5), [0x40, 0, 0]);
    }

    #[test]
    fn takes_its_own_channel() {
        let src = [0.5, -0.5, 0.25, -0.25];
        let mut o = [0; 4];
        int(2, 16).write(&src, 2, 1, &mut o);
        assert_eq!(o, [0x00, 0xC0, 0x00, 0xE0]);
    }
}
