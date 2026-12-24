//! エフェクトの一覧（左の区画の「エフェクト」）。映像・音声のトランジションとエフェクトを並べ、
//! 名前で探す・お気に入り・トランジションの既定（タイムラインの「+」で足すもの）を決める。
//! タイムラインへドラッグすると、トランジションはクリップの端（切れ目）に、エフェクトはクリップに付く。
//!
//! 色を変えるもの（`Fx::changes_color`）は、今のタイムラインの「色拡張」がオンのときだけ使える。オフのときは灰色で出し
//! (ドラッグできない)、「色拡張をオンにすると使えます」と添える。
//! エフェクト・トランジションを足すときは、色を変えるものならそこで true を返すだけで出し分けられる
//! （トランジションは core の `TransitionKind::changes_color`、映像のエフェクトは `EffectKind::changes_color`。置くときの確かめもそちらで行う）。

use crate::prefs::Prefs;
use eframe::egui::{self, RichText};
use lemonteavideo_core::TransitionKind;
use lemonteavideo_core::effects::{EffectKind, KINDS};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;

/// 一覧の 1 項目
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fx {
    Transition(TransitionKind),
    /// 手ブレ補正（映像）
    Stabilize,
    /// 色補正（基本補正。映像。タイムラインの「色拡張」がオンのときだけ）
    Color,
    /// クロマキー（映像。指定の色を透明にする。色は変えないので色拡張がオフでも使える）
    ChromaKey,
    /// ラウドネスを揃える（音声）
    Loudness,
    /// インターレース解除（エフェクトとしては付けない。クリップへドロップすると、その素材の映像の設定の画面を開く。
    /// 解除は素材ごとの処理 `core::source::SourceFx` で、フレームレートが変わり、キーフレームを打つ値もないため）
    Deinterlace,
    /// 映像のエフェクト（ブラー・グロー・ノイズ・マスク・文字のアニメーションなど。`lemonteavideo_core::effects`）
    Video(EffectKind),
}

impl Fx {
    /// 映像のトラックに置くものか（false は音声のトラック）
    pub fn is_video(self) -> bool {
        match self {
            Fx::Transition(k) => k.is_video(),
            Fx::Stabilize | Fx::Color | Fx::ChromaKey | Fx::Deinterlace | Fx::Video(_) => true,
            Fx::Loudness => false,
        }
    }

    /// 色を変えるもの（色の計算が要るもの）。タイムラインの「色拡張」がオンのときだけ使える (オフなら灰色)
    pub fn changes_color(self) -> bool {
        match self {
            Fx::Transition(k) => k.changes_color(),
            Fx::Color => true,
            // 映像のエフェクトは、色を変えるのが目的のもの (反転・グラデーションマップ・グローなど) だけ。
            // ノイズ・走査線・ブラーなど質感・形を変えるものは色拡張がオフでも使える
            Fx::Video(k) => k.changes_color(),
            // クロマキーは透明にするだけ（スピル除去は色拡張がオンのときだけインスペクターに出す）
            Fx::Stabilize | Fx::ChromaKey | Fx::Loudness | Fx::Deinterlace => false,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Fx::Transition(k) => k.label(),
            Fx::Stabilize => tr!("手ブレ補正"),
            Fx::Color => tr!("色補正 (基本補正)"),
            Fx::ChromaKey => tr!("クロマキー"),
            Fx::Loudness => tr!("ラウドネスを揃える"),
            Fx::Deinterlace => tr!("インターレース解除"),
            Fx::Video(k) => k.label(),
        }
    }

    /// お気に入りに保存する名前
    pub fn key(self) -> String {
        match self {
            Fx::Transition(k) => format!("transition:{}", serde_json::to_value(k).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()),
            Fx::Stabilize => "effect:stabilize".into(),
            Fx::Color => "effect:color".into(),
            Fx::ChromaKey => "effect:chroma_key".into(),
            Fx::Loudness => "effect:loudness".into(),
            Fx::Deinterlace => "source:deinterlace".into(),
            Fx::Video(k) => format!("video:{}", k.key()),
        }
    }

    /// 探すときに名前のほかに当てる言葉
    fn words(self) -> &'static str {
        match self {
            Fx::Transition(TransitionKind::CrossDissolve) => tr!("ディゾルブ フェード 重ねる dissolve fade"),
            Fx::Transition(TransitionKind::DipToBlack) => tr!("フェード 黒 暗転 fade black"),
            Fx::Transition(TransitionKind::DipToWhite) => tr!("フェード 白 ホワイトアウト fade white"),
            Fx::Transition(TransitionKind::WipeRight | TransitionKind::WipeLeft | TransitionKind::WipeDown | TransitionKind::WipeUp) => tr!("ワイプ 拭う wipe"),
            Fx::Transition(TransitionKind::PushLeft | TransitionKind::PushRight) => tr!("プッシュ 押す スライド push slide"),
            Fx::Transition(TransitionKind::GlassShatter) => tr!("ガラス 割れる 破片 粉砕 アニメーション glass shatter break"),
            Fx::Transition(TransitionKind::ConstantPower) => tr!("クロスフェード フェード 音 crossfade fade"),
            Fx::Transition(TransitionKind::ConstantGain) => tr!("クロスフェード フェード 直線 音 crossfade fade linear"),
            Fx::Stabilize => tr!("スタビライザー 揺れ ブレ 補正 stabilize"),
            Fx::Color => tr!("カラー コレクション グレーディング 露出 明るさ コントラスト 彩度 色温度 ホワイトバランス 色かぶり color correction grading exposure"),
            Fx::ChromaKey => tr!("キー 合成 グリーンバック ブルーバック 緑 青 背景 透明 抜く スピル chroma key green screen"),
            Fx::Loudness => tr!("音量 ラウドネス LUFS 揃える 正規化 loudness normalize"),
            Fx::Deinterlace => tr!("インターレース 解除 横じま くし フィールド TFF BFF IVTC Bob 縦横比 比率 クロップ deinterlace interlace field"),
            Fx::Video(k) => video_words(k),
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Fx::Transition(TransitionKind::GlassShatter) => tr!("殴られたようにガラスが割れ、破片が前の映像ごと落ちて、後ろから次の映像が現れます\nクリップの端 (前後にクリップがない所) では、黒い画面が割れて現れる / 映像が割れて消える"),
            Fx::Transition(k) if k.is_video() => tr!("クリップの切れ目か端へドラッグして置きます (端ではフェードイン・フェードアウト)"),
            Fx::Transition(_) => tr!("音声のクリップの切れ目か端へドラッグして置きます"),
            Fx::Stabilize => tr!("映像のクリップへドラッグして付けます。最初に動きの解析が必要です"),
            Fx::Color => tr!("映像のクリップへドラッグして付けます (露出・コントラスト・彩度・色温度・色かぶり)。タイムライン設定の「色拡張」がオンのときだけ使えます"),
            Fx::ChromaKey => tr!("映像のクリップへドラッグして付けます。緑・青・任意の色を透明にして、下のトラックの映像と重ねます (許容の幅・境界のぼかし。スピル除去は「色拡張」がオンのとき)"),
            Fx::Loudness => tr!("音声のクリップへドラッグして付けます (目標 -14 LUFS。インスペクターで変えられます)"),
            Fx::Deinterlace => tr!("動画の素材のクリップへドラッグすると、その素材の映像の設定 (インターレース解除・フィールドの順・比率・クロップ) を開きます\nエフェクトとしては付かず、その素材を使うすべてのクリップに効きます (フレームレートが変わることがあります)\n文字・画像・グループのクリップには使えません"),
            Fx::Video(k) if k.is_text() => tr!("文字のクリップへドラッグして付けます。インスペクターの「エフェクト」で調整し、値にキーフレームを打てます"),
            Fx::Video(_) => tr!("映像のクリップへドラッグして付けます。インスペクターの「エフェクト」で調整し、値にキーフレームを打てます (上から順に掛けます)"),
        }
    }
}

/// 「インターレース解除」をクリップへドロップしたときに開く素材（動画の素材のクリップだけ）。使えなければ理由
pub fn deinterlace_media(p: &lemonteavideo_core::Project, c: &lemonteavideo_core::Clip) -> Result<String, &'static str> {
    match &c.source {
        lemonteavideo_core::ClipSource::Media { media_id, .. } => match p.media(media_id).and_then(|m| m.info.as_ref()).and_then(|i| i.video.as_ref()) {
            Some(v) if !v.still => Ok(media_id.clone()),
            Some(_) => Err(tr!("画像のクリップ")),
            None => Err(tr!("映像のない素材のクリップ")),
        },
        lemonteavideo_core::ClipSource::Text { .. } => Err(tr!("文字のクリップ")),
        lemonteavideo_core::ClipSource::Sequence { .. } => Err(tr!("グループ・タイムラインのクリップ")),
    }
}

/// エフェクトの一覧からタイムラインへドラッグするときの中身
#[derive(Clone, Copy, Debug)]
pub struct FxDrag(pub Fx);

/// 一覧の見出し 1 つ。`items` は見出しの直下に並ぶもの、`subs` はその下にさらに開く分類 (名前と中身。最初は閉じている)
#[derive(Clone, Debug, PartialEq)]
pub struct Group<T> {
    pub name: &'static str,
    pub items: Vec<T>,
    pub subs: Vec<(&'static str, Vec<T>)>,
}

impl<T> Group<T> {
    fn plain(name: &'static str, items: Vec<T>) -> Self {
        Group { name, items, subs: Vec::new() }
    }

    /// 中身をすべて (直下のもの → 分類の順)
    pub fn all(self) -> impl Iterator<Item = T> {
        self.items.into_iter().chain(self.subs.into_iter().flat_map(|(_, i)| i))
    }

    /// 中身を絞る (当てはまるものがない分類は外す)
    fn filter(self, mut keep: impl FnMut(&T) -> bool) -> Self {
        let items = self.items.into_iter().filter(|t| keep(t)).collect();
        let subs = self.subs.into_iter().map(|(n, i)| (n, i.into_iter().filter(|t| keep(t)).collect::<Vec<_>>())).filter(|(_, i)| !i.is_empty()).collect();
        Group { name: self.name, items, subs }
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty() && self.subs.is_empty()
    }
}

/// ビデオエフェクトの中に開く分類 (`lemonteavideo_core::effects::KINDS` の group。文字は別の見出し)
const VIDEO_SUBS: [&str; 4] = [nt!("色・調子"), nt!("質感"), nt!("ブラー・光"), nt!("ゆがみ・形")];

/// 見出しと中身（色拡張に関わらずすべて）
fn all_groups() -> Vec<Group<Fx>> {
    vec![
        Group::plain(tr!("ビデオトランジション"), TransitionKind::VIDEO.iter().map(|(k, _)| Fx::Transition(*k)).collect()),
        Group::plain(tr!("オーディオトランジション"), TransitionKind::AUDIO.iter().map(|(k, _)| Fx::Transition(*k)).collect()),
        Group { name: tr!("ビデオエフェクト"), items: vec![Fx::Stabilize, Fx::ChromaKey, Fx::Color, Fx::Deinterlace], subs: VIDEO_SUBS.iter().map(|g| (lemonteavideo_i18n::tr(g), video_group(g))).collect() },
        Group::plain(tr!("文字のエフェクト"), video_group(nt!("文字"))),
        Group::plain(tr!("オーディオエフェクト"), vec![Fx::Loudness]),
    ]
}

fn video_group(g: &str) -> Vec<Fx> {
    KINDS.iter().filter(|k| k.group == g).map(|k| Fx::Video(k.kind)).collect()
}

/// 映像のエフェクトを探すときの言葉
fn video_words(k: EffectKind) -> &'static str {
    match k {
        EffectKind::Invert => tr!("ネガ 反転 色 invert negative"),
        EffectKind::Threshold => tr!("2 値 白黒 2 色 しきい値 threshold"),
        EffectKind::Posterize => tr!("階調 減らす ポスター posterize"),
        EffectKind::GradientMap => tr!("色付け セピア 2 色 3 色 デュオトーン グラデーション gradient map duotone sepia tint"),
        EffectKind::Fill => tr!("塗る 単色 シルエット fill color"),
        EffectKind::Noise => tr!("ノイズ 砂嵐 粒 noise grain"),
        EffectKind::BlockNoise => tr!("ブロック ノイズ まだら block noise"),
        EffectKind::Scanlines => tr!("走査線 ライン ブラウン管 テレビ scanline crt"),
        EffectKind::Blur => tr!("ぼかし ガウス blur gaussian"),
        EffectKind::DirectionalBlur => tr!("ぼかし 方向 ぶれ モーション motion blur directional"),
        EffectKind::RadialBlur => tr!("ぼかし 放射状 ズーム zoom radial blur"),
        EffectKind::Glow => tr!("光 輝き グロー ブルーム ハレーション glow bloom halation"),
        EffectKind::Sharpen => tr!("シャープ くっきり 鮮明 sharpen"),
        EffectKind::LightRays => tr!("光 筋 光線 放射 light rays"),
        EffectKind::Mask => tr!("マスク 楕円 円 四角 切り抜き 窓 ビネット mask ellipse vignette"),
        EffectKind::Transform3d => tr!("3D 回転 遠近 パース 傾ける rotate perspective"),
        EffectKind::Tile => tr!("タイル 並べる 繰り返し 鏡 tile repeat mirror"),
        EffectKind::Lens => tr!("レンズ ゆがみ たる型 糸巻き ブラウン管 lens distortion barrel"),
        EffectKind::Ripple => tr!("波紋 水面 ゆがみ ripple"),
        EffectKind::Wave => tr!("波 ゆれ ゆがみ wave"),
        EffectKind::Mosaic => tr!("モザイク ピクセル 粗く mosaic pixelate"),
        EffectKind::RgbSplit => tr!("色ずれ 色収差 RGB グリッチ chromatic aberration glitch"),
        EffectKind::Edges => tr!("輪郭 線 エッジ 線画 edges"),
        EffectKind::Outline => tr!("縁取り 縁 フチ 枠 線 ステッカー ロゴ 透過 読みやすく outline stroke border sticker"),
        EffectKind::TextAnimate => tr!("文字 アニメーション 1 文字ずつ 単語 タイピング 出現 text animate typing"),
        EffectKind::TextPath => tr!("文字 パス 円 円柱 3D 回る text path circle cylinder"),
        EffectKind::TextKaraoke => tr!("文字 歌詞 カラオケ 色送り ワイプ 色が変わる lyrics karaoke wipe"),
        EffectKind::TextGradient => tr!("文字 グラデーション 2 色 塗り 縁取り 歌詞 text gradient"),
        EffectKind::TextBorder => tr!("文字 縁取り 2 重 二重 外側 フチ 歌詞 テロップ text border double outline"),
        EffectKind::TextBackdrop => tr!("文字 抜き文字 ノックアウト くり抜き 映像で塗る ステンシル シルエット 下の明るさ 読みやすく 白黒 反転 歌詞 knockout stencil silhouette contrast"),
    }
}

/// 見出しと、一覧に出す中身と、使えるか。色拡張がオフ（`color_ext` が false）なら色を変えるもの（`Fx::changes_color`）は使えない (灰色)
pub fn groups(color_ext: bool) -> Vec<Group<(Fx, bool)>> {
    let usable = |f: Fx| (f, color_ext || !f.changes_color());
    all_groups()
        .into_iter()
        .map(|g| Group { name: g.name, items: g.items.into_iter().map(usable).collect(), subs: g.subs.into_iter().map(|(n, i)| (n, i.into_iter().map(usable).collect())).collect() })
        .collect()
}

/// 一覧の中身を、見出し・分類を外して上から順に
pub fn flat(color_ext: bool) -> Vec<(Fx, bool)> {
    groups(color_ext).into_iter().flat_map(Group::all).collect()
}

/// 見出しを開閉する所。`filter` は探す言葉・お気に入りで絞っている間の鍵 (絞り方ごとに別の開閉の状態にし、最初は開いて当てはまるものを見せる。
/// 絞っていないときの開閉は覚えたまま)。分類 (`sub`) は絞っていなければ最初は閉じる
fn header(name: &'static str, sub: bool, filter: Option<&str>) -> egui::CollapsingHeader<'static> {
    let h = egui::CollapsingHeader::new(if sub { RichText::new(name) } else { RichText::new(name).strong() });
    match filter {
        None => h.id_salt(("fx-header", name)).default_open(!sub),
        Some(k) => h.id_salt(("fx-header-filtered", name, k)).default_open(true),
    }
}

/// 探す言葉に当てはまるか（空白で区切った言葉がすべて、名前か関連する言葉に含まれる。大文字・小文字は区別しない）
pub fn matches(fx: Fx, query: &str) -> bool {
    let hay = format!("{} {}", fx.label(), fx.words()).to_lowercase();
    query.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
}

#[derive(Default)]
pub struct FxUi {
    /// 探す言葉 (自己テストで入れる)
    pub(crate) search: String,
    only_fav: bool,
    /// 前のフレームで描いた行の名前の位置 (自己テストでドラッグを始める所)
    pub rows: Vec<(Fx, egui::Rect)>,
    /// 前のフレームで描いた見出し・分類の位置 (自己テストで開閉をクリックする所)
    pub headers: Vec<(&'static str, egui::Rect)>,
}

impl FxUi {
    /// 一覧を描く。環境設定（既定・お気に入り）を変えたら true。
    /// `color_ext` は今のタイムラインの「色拡張」（オフなら色を変えるものは灰色で、ドラッグできない）。タイムライン設定を開くときは `open_settings` を true にする
    pub fn ui(&mut self, ui: &mut egui::Ui, prefs: &mut Prefs, color_ext: bool, open_settings: &mut bool) -> bool {
        let pal = Pal::of(ui);
        let mut changed = false;
        ui.horizontal(|ui| {
            // 右端から並べ、残りの幅を探す欄にする (言葉の長さが言語で変わっても、パネルの外に出ないように)
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.toggle_value(&mut self.only_fav, (icons::atom(Icon::Star), tr!("お気に入り"))).on_hover_text(tr!("お気に入りだけを出す"));
                if !self.search.is_empty() && ui.small_button(icons::atom_sized(Icon::Close, 10.0, None)).on_hover_text(tr!("探す言葉を消す")).clicked() {
                    self.search.clear();
                }
                ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(tr!("名前で探す")).desired_width(ui.available_width()));
            });
        });
        ui.label(RichText::new(tr!("タイムラインのクリップの端・切れ目・クリップへドラッグして置きます。右クリックで既定にする")).small().weak());
        ui.separator();
        let mut any = false;
        let mut rects = Vec::new();
        let mut heads = Vec::new();
        let filtering = !self.search.trim().is_empty() || self.only_fav;
        let filter_key = filtering.then(|| format!("{}|{}", self.search.trim(), self.only_fav));
        let filter_key = filter_key.as_deref();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let shown: Vec<Group<(Fx, bool)>> = groups(color_ext)
                .into_iter()
                .map(|g| g.filter(|(f, _)| matches(*f, &self.search) && (!self.only_fav || prefs.fx_favorites.contains(&f.key()))))
                .filter(|g| !g.is_empty())
                .collect();
            for g in shown {
                any = true;
                let r = header(g.name, false, filter_key).show(ui, |ui| {
                    for (fx, usable) in g.items {
                        changed |= row(ui, prefs, fx, usable, &pal, &mut rects);
                    }
                    for (name, items) in g.subs {
                        let r = header(name, true, filter_key).show(ui, |ui| {
                            for (fx, usable) in items {
                                changed |= row(ui, prefs, fx, usable, &pal, &mut rects);
                            }
                        });
                        heads.push((name, r.header_response.rect));
                    }
                });
                heads.push((g.name, r.header_response.rect));
            }
            if !any {
                ui.label(RichText::new(if self.only_fav { tr!("当てはまるお気に入りはありません (名前の横の星の印で加えます)") } else { tr!("当てはまるものはありません") }).weak());
            }
            // 色拡張がオフで使えないもの（探す言葉・お気に入りに当てはまるもの）があれば知らせる
            let locked = all_groups().into_iter().flat_map(Group::all).filter(|f| f.changes_color() && matches(*f, &self.search) && (!self.only_fav || prefs.fx_favorites.contains(&f.key()))).count();
            if !color_ext && locked > 0 {
                ui.add_space(6.0);
                ui.label(RichText::new(tf!("灰色のもの ({locked} 個。色補正・色を変えるエフェクト) は、タイムライン設定の「色拡張」をオンにすると使えます")).small().weak());
                if ui.small_button(tr!("タイムライン設定を開く")).clicked() {
                    *open_settings = true;
                }
            }
        });
        self.rows = rects;
        self.headers = heads;
        changed
    }
}

/// 1 行: お気に入りの星・名前（ドラッグできる。`usable` が false なら灰色でドラッグできない）・既定の印
fn row(ui: &mut egui::Ui, prefs: &mut Prefs, fx: Fx, usable: bool, pal: &Pal, rects: &mut Vec<(Fx, egui::Rect)>) -> bool {
    let mut changed = false;
    let key = fx.key();
    let fav = prefs.fx_favorites.contains(&key);
    let default = match fx {
        Fx::Transition(k) if k.is_video() => prefs.default_video_transition == k,
        Fx::Transition(k) => prefs.default_audio_transition == k,
        _ => false,
    };
    ui.horizontal(|ui| {
        let star = ui.add(egui::Button::new(icons::atom_col(if fav { Icon::Star } else { Icon::StarOutline }, if fav { pal.warn() } else { pal.gray(150) })).frame(false));
        if star.on_hover_text(if fav { tr!("お気に入りから外す") } else { tr!("お気に入りに加える") }).clicked() {
            toggle_fav(prefs, &key);
            changed = true;
        }
        let text = if default { RichText::new(fx.label()).strong() } else { RichText::new(fx.label()) };
        let text = if usable { text } else { text.color(pal.gray(110)) };
        let r = ui.add(egui::Label::new(text).sense(if usable { egui::Sense::click_and_drag() } else { egui::Sense::click() }).selectable(false));
        if !usable {
            ui.label(RichText::new(tr!("色拡張")).small().color(pal.gray(110))).on_hover_text(tr!("タイムライン設定の「色拡張」をオンにすると使えます"));
        }
        if default {
            ui.label(RichText::new(tr!("既定")).small().color(pal.accent()));
        }
        rects.push((fx, r.rect));
        let r = if usable { r.on_hover_text(fx.hint()) } else { r.on_hover_text(tf!("色を変えるので、タイムライン設定の「色拡張」をオンにすると使えます\n{}", fx.hint())) };
        if usable && r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if r.dragged() {
            r.dnd_set_drag_payload(FxDrag(fx));
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(p) = ui.ctx().pointer_hover_pos() {
                let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("fx-drag")));
                let galley = painter.layout_no_wrap(fx.label().to_string(), egui::FontId::proportional(13.0), egui::Color32::WHITE);
                let rect = egui::Rect::from_min_size(p + egui::vec2(14.0, 10.0), galley.size() + egui::vec2(10.0, 6.0));
                painter.rect_filled(rect, 4.0, egui::Color32::from_rgba_unmultiplied(110, 80, 170, 225));
                painter.galley(rect.min + egui::vec2(5.0, 3.0), galley, egui::Color32::WHITE);
            }
        }
        r.context_menu(|ui| {
            if let Fx::Transition(k) = fx {
                let what = if k.is_video() { tr!("映像") } else { tr!("音声") };
                if ui.add_enabled(!default, egui::Button::new(tf!("{what}のトランジションの既定にする"))).on_hover_text(tr!("タイムラインの「+」で足すトランジションになります")).clicked() {
                    if k.is_video() {
                        prefs.default_video_transition = k;
                    } else {
                        prefs.default_audio_transition = k;
                    }
                    changed = true;
                    ui.close();
                }
            }
            if ui.button(if fav { tr!("お気に入りから外す") } else { tr!("お気に入りに加える") }).clicked() {
                toggle_fav(prefs, &key);
                changed = true;
                ui.close();
            }
        });
    });
    changed
}

fn toggle_fav(prefs: &mut Prefs, key: &str) {
    if let Some(i) = prefs.fx_favorites.iter().position(|k| k == key) {
        prefs.fx_favorites.remove(i);
    } else {
        prefs.fx_favorites.push(key.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_and_keys() {
        assert!(matches(Fx::Transition(TransitionKind::GlassShatter), "ガラス"));
        assert!(matches(Fx::Transition(TransitionKind::GlassShatter), "SHATTER"));
        assert!(matches(Fx::Transition(TransitionKind::WipeLeft), "ワイプ 左"));
        assert!(!matches(Fx::Transition(TransitionKind::WipeLeft), "ワイプ 右"));
        assert!(matches(Fx::Loudness, ""));
        assert_eq!(Fx::Transition(TransitionKind::GlassShatter).key(), "transition:glass_shatter");
        // どの項目も名前が付いている
        for g in all_groups() {
            assert!(g.all().all(|f| !f.label().is_empty()));
        }
    }

    /// 映像のエフェクトはどれも 1 回ずつ並ぶ。文字以外の分類はビデオエフェクトの中に開く
    #[test]
    fn nested_groups() {
        let all: Vec<Fx> = all_groups().into_iter().flat_map(Group::all).collect();
        for k in KINDS {
            assert_eq!(all.iter().filter(|f| **f == Fx::Video(k.kind)).count(), 1, "{}", k.kind.label());
            assert!(k.group == "文字" || VIDEO_SUBS.contains(&k.group), "{}", k.group);
        }
        let top: Vec<&str> = all_groups().iter().map(|g| g.name).collect();
        assert_eq!(top, ["ビデオトランジション", "オーディオトランジション", "ビデオエフェクト", "文字のエフェクト", "オーディオエフェクト"]);
        let video = all_groups().into_iter().find(|g| g.name == "ビデオエフェクト").unwrap();
        assert_eq!(video.items, [Fx::Stabilize, Fx::ChromaKey, Fx::Color, Fx::Deinterlace]);
        assert_eq!(video.subs.iter().map(|(n, _)| *n).collect::<Vec<_>>(), VIDEO_SUBS);
        assert!(all_groups().iter().filter(|g| g.name != "ビデオエフェクト").all(|g| g.subs.is_empty()));
        // 絞ると当てはまらない分類は消え、見出しは中身があるものだけ残る
        let g = video.filter(|f| matches(*f, "モザイク"));
        assert!(g.items.is_empty() && g.subs.len() == 1 && g.subs[0].1 == [Fx::Video(EffectKind::Mosaic)]);
        assert_eq!(all_groups().into_iter().map(|g| g.filter(|f| matches(*f, "ガラス"))).filter(|g| !g.is_empty()).count(), 1);
    }

    /// インターレース解除は映像のエフェクトの一覧に並び (探せる・色拡張に関わらず使える)、動画の素材のクリップにだけ使える
    #[test]
    fn deinterlace_item() {
        use lemonteavideo_core::{Clip, ClipSource, Project, Rational, command::{Command, apply}};
        assert!(Fx::Deinterlace.is_video() && !Fx::Deinterlace.changes_color());
        assert!(matches(Fx::Deinterlace, "インターレース") && matches(Fx::Deinterlace, "TFF") && matches(Fx::Deinterlace, "横じま"));
        assert!(flat(false).contains(&(Fx::Deinterlace, true)));
        let mut p = Project::new("t", Default::default());
        let m = apply(&mut p, &Command::AddMedia { path: "a.wav".into(), info: None, proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let clip = |src: ClipSource| Clip::new("c".into(), src, Rational::ZERO, Rational::ZERO, Rational::integer(1));
        assert_eq!(deinterlace_media(&p, &clip(ClipSource::Text { text: "a".into(), style: Default::default() })), Err("文字のクリップ"));
        assert_eq!(deinterlace_media(&p, &clip(ClipSource::Media { media_id: m, stream_index: None })), Err("映像のない素材のクリップ"));
        assert!(deinterlace_media(&p, &clip(ClipSource::Sequence { timeline_id: "s".into(), angle_id: None, audio_mode: Default::default() })).is_err());
    }

    /// 色を変えるものは、色拡張がオンのときだけ使える (オフでは灰色で並ぶ)
    #[test]
    fn color_changing_only_when_extended() {
        let flat = flat;
        assert!(Fx::Color.changes_color());
        assert!(!Fx::Stabilize.changes_color() && !Fx::Loudness.changes_color() && !Fx::ChromaKey.changes_color());
        // 色を変える映像のエフェクトと、質感・形を変えるもの
        assert!(Fx::Video(EffectKind::GradientMap).changes_color() && Fx::Video(EffectKind::Glow).changes_color() && Fx::Video(EffectKind::RgbSplit).changes_color());
        assert!(!Fx::Video(EffectKind::Noise).changes_color() && !Fx::Video(EffectKind::Scanlines).changes_color() && !Fx::Video(EffectKind::Blur).changes_color());
        assert!(flat(false).contains(&(Fx::ChromaKey, true)));
        assert!(matches(Fx::ChromaKey, "グリーンバック"));
        assert!(flat(true).contains(&(Fx::Color, true)));
        assert!(flat(false).contains(&(Fx::Color, false)) && flat(false).contains(&(Fx::Video(EffectKind::Invert), false)));
        // どちらでも同じ並び。使えないのは色を変えるものだけ
        assert_eq!(flat(true).iter().map(|(f, _)| *f).collect::<Vec<_>>(), flat(false).iter().map(|(f, _)| *f).collect::<Vec<_>>());
        assert!(flat(true).iter().all(|(_, u)| *u));
        assert!(flat(false).iter().all(|(f, u)| *u == !f.changes_color()));
    }
}
