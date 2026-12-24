//! LTV の一覧・記述・値の記述の struct_size をホストが確かめること (RELEASE_CHECK の「高」)。
//! - 値の記述の配列は 1 つ目の struct_size の間隔で読む: あとの版で末尾に項目を足したプラグインも、今のホストで読める
//! - 1.0 の形に足りない記述は出さない・一覧の大きさが足りなければ読まない

use lemonteavideo_plugin::ltv_abi::*;
use lemonteavideo_plugin::*;
use std::ffi::{c_char, c_void};
use std::path::Path;

/// あとの版を真似た値の記述 (末尾に 1 つ多い)
#[repr(C)]
struct FutureParam {
    base: ltv_param_desc,
    extra: f64,
}

fn s(t: &'static [u8]) -> *const c_char {
    t.as_ptr() as *const c_char
}

fn param(id: &'static [u8], def: f64, size: usize) -> ltv_param_desc {
    ltv_param_desc {
        struct_size: size as u32,
        id: s(id),
        name: s(id),
        ty: LTV_PARAM_FLOAT,
        min_value: 0.0,
        max_value: 10.0,
        default_value: def,
        choices: std::ptr::null(),
        choice_count: 0,
        default_text: std::ptr::null(),
        unit: std::ptr::null(),
    }
}

fn desc(id: &'static [u8], size: usize, params: *const ltv_param_desc, count: u32) -> ltv_plugin_desc {
    ltv_plugin_desc {
        struct_size: size as u32,
        kind: LTV_KIND_POST_EXPORT,
        id: s(id),
        name: s(id),
        vendor: s(b"t\0"),
        version: s(b"1\0"),
        description: s(b"\0"),
        params,
        param_count: count,
        api: std::ptr::null::<c_void>(),
    }
}

fn leak<T>(v: T) -> *const T {
    Box::leak(Box::new(v))
}

fn list(size: usize, descs: Vec<*const ltv_plugin_desc>) -> *const ltv_plugin_list {
    let n = descs.len() as u32;
    let p = Box::leak(descs.into_boxed_slice()).as_ptr();
    leak(ltv_plugin_list { struct_size: size as u32, api_major: LTV_API_MAJOR, api_minor: LTV_API_MINOR, plugins: p, count: n, language: std::ptr::null(), translate: None })
}

static mut GOOD: *const ltv_plugin_list = std::ptr::null();
static mut SMALL: *const ltv_plugin_list = std::ptr::null();

unsafe extern "C" fn good_entry(_: *const ltv_host) -> *const ltv_plugin_list {
    unsafe { GOOD }
}
unsafe extern "C" fn small_entry(_: *const ltv_host) -> *const ltv_plugin_list {
    unsafe { SMALL }
}

#[test]
fn host_checks_struct_size() {
    let fs = std::mem::size_of::<FutureParam>();
    let future: *const FutureParam = Box::leak(
        vec![FutureParam { base: param(b"a\0", 1.0, fs), extra: 9.0 }, FutureParam { base: param(b"b\0", 2.0, fs), extra: 9.0 }].into_boxed_slice(),
    )
    .as_ptr();
    let small_param = leak(param(b"c\0", 3.0, std::mem::size_of::<ltv_param_desc>() - 8));
    let ds = std::mem::size_of::<ltv_plugin_desc>();
    unsafe {
        GOOD = list(
            // 一覧は 1.0 の形 (1.7 まで) でも読む
            ltv_plugin_list::V1_SIZE,
            vec![
                leak(desc(b"future\0", ds + 16, future as *const ltv_param_desc, 2)),
                leak(desc(b"small_desc\0", ds - 8, std::ptr::null(), 0)),
                leak(desc(b"small_param\0", ds, small_param, 1)),
            ],
        );
        SMALL = list(ltv_plugin_list::V1_SIZE - 8, vec![]);
    }
    let good = Path::new("ltv_struct_size_good.ltvplugin");
    ltv::register_entry(good, good_entry).unwrap();
    let got = ltv::inspect(good).unwrap();
    let ids: Vec<&str> = got.iter().map(|p| p.id.as_str()).collect();
    // 大きさの足りない記述・値の記述のものは出さない
    assert_eq!(ids, ["ltv:future"]);
    // 末尾に項目を足した値の記述も、間隔どおりに 2 つとも読める
    let ps: Vec<(String, f64)> = got[0].params.iter().map(|p| (p.key.clone(), p.default)).collect();
    assert_eq!(ps, [("a".to_string(), 1.0), ("b".to_string(), 2.0)]);
    // 一覧の大きさが足りなければ読まない
    let e = ltv::register_entry(Path::new("ltv_struct_size_small.ltvplugin"), small_entry).unwrap_err();
    assert!(e.contains("struct_size"), "{e}");
}
