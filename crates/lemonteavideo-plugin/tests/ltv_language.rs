//! LTV の多言語（API 1.8）: 記述の文の訳を調べるときに聞いて覚え、画面の言語に合わせて出す。
//! 言語は全体で 1 つなので、試験も 1 つにまとめる

use lemonteavideo_i18n::Lang;
use lemonteavideo_plugin::ltv_abi::*;
use lemonteavideo_plugin::*;
use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicPtr, Ordering};

static HOST: AtomicPtr<ltv_host> = AtomicPtr::new(std::ptr::null_mut());

/// 英語（全部）と韓国語（名前だけ）の訳がある
unsafe extern "C" fn translate(language: *const c_char, text: *const c_char) -> *const c_char {
    let (l, t) = unsafe { (cstr(language), cstr(text)) };
    let r: &CStr = match (l.as_str(), t.as_str()) {
        ("en", "名前") => c"Name",
        ("en", "説明") => c"Description",
        ("en", "値") => c"Value",
        ("en", "選択 1") => c"Choice 1",
        ("en", "秒") => c"s",
        ("ko", "名前") => c"이름",
        _ => return std::ptr::null(),
    };
    r.as_ptr()
}

fn leak<T>(v: T) -> &'static T {
    Box::leak(Box::new(v))
}

fn list(id: &'static CStr, size: usize, language: *const c_char) -> *const ltv_plugin_list {
    let choices = leak([c"選択 1".as_ptr(), c"2".as_ptr()]);
    let param = leak(ltv_param_desc {
        struct_size: std::mem::size_of::<ltv_param_desc>() as u32,
        id: c"v".as_ptr(),
        name: c"値".as_ptr(),
        ty: LTV_PARAM_CHOICE,
        min_value: 0.0,
        max_value: 1.0,
        default_value: 0.0,
        choices: choices.as_ptr(),
        choice_count: 2,
        default_text: std::ptr::null(),
        unit: c"秒".as_ptr(),
    });
    let desc = leak(ltv_plugin_desc {
        struct_size: std::mem::size_of::<ltv_plugin_desc>() as u32,
        kind: LTV_KIND_POST_EXPORT,
        id: id.as_ptr(),
        name: c"名前".as_ptr(),
        vendor: c"t".as_ptr(),
        version: c"1".as_ptr(),
        description: c"説明".as_ptr(),
        params: param,
        param_count: 1,
        api: std::ptr::null::<c_void>(),
    });
    let ptrs = leak([desc as *const ltv_plugin_desc]);
    leak(ltv_plugin_list { struct_size: size as u32, api_major: 1, api_minor: 8, plugins: ptrs.as_ptr(), count: 1, language, translate: Some(translate) })
}

unsafe extern "C" fn new_entry(h: *const ltv_host) -> *const ltv_plugin_list {
    HOST.store(h.cast_mut(), Ordering::Release);
    list(c"t.new", std::mem::size_of::<ltv_plugin_list>(), c"ja".as_ptr())
}
unsafe extern "C" fn unknown_entry(_: *const ltv_host) -> *const ltv_plugin_list {
    list(c"t.unknown", std::mem::size_of::<ltv_plugin_list>(), std::ptr::null())
}
/// 1.7 までの形（末尾の 2 つがない）
unsafe extern "C" fn old_entry(_: *const ltv_host) -> *const ltv_plugin_list {
    list(c"t.old", ltv_plugin_list::V1_SIZE, c"ja".as_ptr())
}

fn shown(id: &str) -> [String; 5] {
    let p = registry::find(id).unwrap();
    let v = &p.params[0];
    [p.name.clone(), p.description.clone(), v.name.clone(), v.choices[0].clone(), v.unit.clone()]
}

#[test]
fn texts_follow_the_ui_language() {
    for (path, entry) in [("new.ltvplugin", new_entry as ltv_plugin_entry_fn), ("unknown.ltvplugin", unknown_entry), ("old.ltvplugin", old_entry)] {
        ltv::register_entry(Path::new(path), entry).unwrap();
        registry::register(ltv::inspect(Path::new(path)).unwrap());
    }
    let ja = ["名前", "説明", "値", "選択 1", "秒"];
    let en = ["Name", "Description", "Value", "Choice 1", "s"];
    let ko = ["이름", "Description", "Value", "Choice 1", "s"];
    // 元の言語が分からなければ、英語は代わりに使わない
    let ko_only = ["이름", "説明", "値", "選択 1", "秒"];
    for (lang, new, unknown) in [(Lang::Ja, ja, ja), (Lang::En, en, en), (Lang::Ko, ko, ko_only), (Lang::ZhHant, en, ja), (Lang::Th, en, ja)] {
        lemonteavideo_i18n::set(lang);
        assert_eq!(shown("ltv:t.new"), new, "{lang:?}");
        assert_eq!(shown("ltv:t.unknown"), unknown, "{lang:?}");
        assert_eq!(shown("ltv:t.old"), ja, "{lang:?}");
        // プラグインが聞く今の言語
        let h = HOST.load(Ordering::Acquire).cast_const();
        let host = unsafe { &*h };
        assert!(host.has_language());
        assert_eq!(unsafe { cstr(host.language.unwrap()(h)) }, lang.code());
        // 画面に出す一覧も同じ。保存する一覧は原文のまま
        assert_eq!(registry::catalog_shown().find("ltv:t.new").unwrap().name, new[0]);
        assert_eq!(registry::catalog().find("ltv:t.new").unwrap().name, "名前");
    }
    lemonteavideo_i18n::set(Lang::En);
    // エフェクトの名前: 一覧にあれば画面の言語、なければ保存した名前
    assert_eq!(registry::name_of(&lemonteavideo_core::PluginEffect::new("ltv:t.new", "名前")), "Name");
    assert_eq!(registry::name_of(&lemonteavideo_core::PluginEffect::new("ltv:none", "保存した名前")), "保存した名前");
    // 調べた結果は JSON で渡す・残す
    let info = ltv::inspect(Path::new("new.ltvplugin")).unwrap().remove(0);
    let back: PluginInfo = serde_json::from_str(&serde_json::to_string(&info).unwrap()).unwrap();
    assert_eq!(back, info);
    assert_eq!(back.localized().name, "Name");
}
