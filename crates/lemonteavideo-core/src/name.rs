//! 写しても軽い名前（`Copy`）。アニメーションの ID など、`Copy` の値（`TransitionKind`）の中に持つ短い文字に使う。
//!
//! 同じ文字は 1 つだけ持ち、消さない（使うのは、開いたプロジェクトの ID と自作のトランジションの名前くらいなので、増え続けない）。
//! 画面に出す名前も一緒に覚えられる（`set_label`。アニメーションの名前など、プロジェクトを見ないと分からないもの）

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(&'static str);

/// 名前 → 画面に出す名前
fn table() -> &'static RwLock<HashMap<&'static str, Option<&'static str>>> {
    static T: OnceLock<RwLock<HashMap<&'static str, Option<&'static str>>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn keep(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

impl Name {
    pub fn new(s: &str) -> Name {
        if let Some((k, _)) = table().read().unwrap_or_else(|e| e.into_inner()).get_key_value(s) {
            return Name(k);
        }
        let mut t = table().write().unwrap_or_else(|e| e.into_inner());
        if let Some((k, _)) = t.get_key_value(s) {
            return Name(k);
        }
        let k = keep(s);
        t.insert(k, None);
        Name(k)
    }

    pub fn as_str(self) -> &'static str {
        self.0
    }

    /// 画面に出す名前（`set_label` で決めたもの）
    pub fn label(self) -> Option<&'static str> {
        table().read().unwrap_or_else(|e| e.into_inner()).get(self.0).copied().flatten()
    }

    pub fn set_label(self, label: &str) {
        if self.label() != Some(label) {
            table().write().unwrap_or_else(|e| e.into_inner()).insert(self.0, Some(keep(label)));
        }
    }
}

impl std::fmt::Debug for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl Serialize for Name {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.0)
    }
}

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(|s| Name::new(&s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_text_is_the_same_name() {
        let (a, b) = (Name::new("an1"), Name::new(&format!("an{}", 1)));
        assert!(a == b && std::ptr::eq(a.as_str(), b.as_str()) && a != Name::new("an2"));
        assert_eq!(serde_json::to_string(&a).unwrap(), "\"an1\"");
        assert_eq!(serde_json::from_str::<Name>("\"an1\"").unwrap(), a);
        a.set_label("レモンの窓");
        assert_eq!((b.label(), Name::new("an2").label()), (Some("レモンの窓"), None));
    }
}
