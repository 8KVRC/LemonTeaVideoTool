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
use lemonteavideo_core::effects::{EffectKind, KINDS, TEXT_SHOWS};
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
    /// VR の映像（180 度・360 度）を普通の画面に切り出す
    Vr,
    /// ラウドネスを揃える（音声）
    Loudness,
    /// インターレース解除（エフェクトとしては付けない。クリップへドロップすると、その素材の映像の設定の画面を開く。
    /// 解除は素材ごとの処理 `core::source::SourceFx` で、フレームレートが変わり、キーフレームを打つ値もないため）
    Deinterlace,
    /// 映像のエフェクト（ブラー・グロー・ノイズ・マスク・文字のアニメーションなど。`lemonteavideo_core::effects`）
    Video(EffectKind),
    /// 文字の出し方・消し方（星くず・ネオンなど。`TEXT_SHOWS` の番号）。文字のクリップの登場と退場の両方に 1 回で付く
    TextShow(usize),
}

impl Fx {
    /// 映像のトラックに置くものか（false は音声のトラック）
    pub fn is_video(self) -> bool {
        match self {
            Fx::Transition(k) => k.is_video(),
            Fx::Stabilize | Fx::Color | Fx::ChromaKey | Fx::Vr | Fx::Deinterlace | Fx::Video(_) | Fx::TextShow(_) => true,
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
            Fx::Stabilize | Fx::ChromaKey | Fx::Vr | Fx::Loudness | Fx::Deinterlace | Fx::TextShow(_) => false,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Fx::Transition(k) => k.label(),
            Fx::Stabilize => tr!("手ブレ補正"),
            Fx::Color => tr!("色補正 (基本補正)"),
            Fx::ChromaKey => tr!("クロマキー"),
            Fx::Vr => tr!("VR の切り出し"),
            Fx::Loudness => tr!("ラウドネスを揃える"),
            Fx::Deinterlace => tr!("インターレース解除"),
            Fx::Video(k) => k.label(),
            Fx::TextShow(i) => TEXT_SHOWS.get(i).map_or("", |s| lemonteavideo_i18n::tr(s.label)),
        }
    }

    /// お気に入りに保存する名前
    pub fn key(self) -> String {
        match self {
            Fx::Transition(k) => format!("transition:{}", serde_json::to_value(k).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()),
            Fx::Stabilize => "effect:stabilize".into(),
            Fx::Color => "effect:color".into(),
            Fx::ChromaKey => "effect:chroma_key".into(),
            Fx::Vr => "effect:vr".into(),
            Fx::Loudness => "effect:loudness".into(),
            Fx::Deinterlace => "source:deinterlace".into(),
            Fx::Video(k) => format!("video:{}", k.key()),
            Fx::TextShow(i) => format!("text_show:{}", TEXT_SHOWS.get(i).map_or("", |s| s.id)),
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
            Fx::Transition(k) => decor_words(k),
            Fx::Stabilize => tr!("スタビライザー 揺れ ブレ 補正 stabilize"),
            Fx::Color => tr!("カラー コレクション グレーディング 露出 明るさ コントラスト 彩度 色温度 ホワイトバランス 色かぶり color correction grading exposure"),
            Fx::ChromaKey => tr!("キー 合成 グリーンバック ブルーバック 緑 青 背景 透明 抜く スピル chroma key green screen"),
            Fx::Vr => tr!("VR 180 360 度 全天球 正距円筒 リフレーム 向き 画角 reframe equirectangular"),
            Fx::Loudness => tr!("音量 ラウドネス LUFS 揃える 正規化 loudness normalize"),
            Fx::Deinterlace => tr!("インターレース 解除 横じま くし フィールド TFF BFF IVTC Bob 縦横比 比率 クロップ deinterlace interlace field"),
            Fx::Video(k) => video_words(k),
            Fx::TextShow(i) => show_words(i),
        }
    }

    /// 名前にポインターを乗せたときの説明
    fn hint(self) -> String {
        // 飾りのあるもの・文字の出し方は、どう動くかを先に
        match self {
            Fx::Transition(k) if k.is_decor() || k.is_stage() => return format!("{}\n{}", decor_hint(k), tr!("クリップの切れ目か端へドラッグして置きます (端ではフェードイン・フェードアウト)")),
            Fx::TextShow(i) => return format!("{}\n{}", show_hint(i), tr!("文字のクリップへドラッグすると、登場と退場の両方に付きます。種類・長さ・色は、インスペクターの「エフェクト」で変えられます")),
            _ => {}
        }
        match self {
            Fx::Transition(TransitionKind::GlassShatter) => tr!("殴られたようにガラスが割れ、破片が前の映像ごと落ちて、後ろから次の映像が現れます\nクリップの端 (前後にクリップがない所) では、黒い画面が割れて現れる / 映像が割れて消える"),
            Fx::Transition(k) if k.is_video() => tr!("クリップの切れ目か端へドラッグして置きます (端ではフェードイン・フェードアウト)"),
            Fx::Transition(_) => tr!("音声のクリップの切れ目か端へドラッグして置きます"),
            Fx::Stabilize => tr!("映像のクリップへドラッグして付けます。最初に動きの解析が必要です"),
            Fx::Color => tr!("映像のクリップへドラッグして付けます (露出・コントラスト・彩度・色温度・色かぶり)。タイムライン設定の「色拡張」がオンのときだけ使えます"),
            Fx::ChromaKey => tr!("映像のクリップへドラッグして付けます。緑・青・任意の色を透明にして、下のトラックの映像と重ねます (許容の幅・境界のぼかし。スピル除去は「色拡張」がオンのとき)"),
            Fx::Vr => tr!("VR の映像 (180 度・360 度) のクリップへドラッグすると、普通のカメラで撮ったような画面に切り出します。プレビューのドラッグで向き、ホイールで画角を変えられます"),
            Fx::Loudness => tr!("音声のクリップへドラッグして付けます (目標 -14 LUFS。インスペクターで変えられます)"),
            Fx::Deinterlace => tr!("動画の素材のクリップへドラッグすると、その素材の映像の設定 (インターレース解除・フィールドの順・比率・クロップ) を開きます\nエフェクトとしては付かず、その素材を使うすべてのクリップに効きます (フレームレートが変わることがあります)\n文字・画像・グループのクリップには使えません"),
            Fx::Video(k) if k.is_text() => tr!("文字のクリップへドラッグして付けます。インスペクターの「エフェクト」で調整し、値にキーフレームを打てます"),
            Fx::Video(_) | Fx::TextShow(_) => tr!("映像のクリップへドラッグして付けます。インスペクターの「エフェクト」で調整し、値にキーフレームを打てます (上から順に掛けます)"),
        }
        .into()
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

/// 文字の出し方・消し方のうち、果物と野菜が始まる番号（`TEXT_SHOWS`）
pub const FRUIT_SHOWS: usize = TEXT_SHOWS.len() - 8;

/// 見出しと中身（色拡張に関わらずすべて）
fn all_groups() -> Vec<Group<Fx>> {
    vec![
        // 飾りのあるもの (流れ星・猫など) は数が多いので、中に開く分類にまとめる
        Group { name: tr!("ビデオトランジション"), items: TransitionKind::VIDEO.iter().filter(|(k, _)| !k.is_decor() && !k.is_stage()).map(|(k, _)| Fx::Transition(*k)).collect(), subs: vec![(tr!("飾り (流れ星・猫・ハートなど)"), TransitionKind::DECOR.map(Fx::Transition).to_vec()), (tr!("果物と野菜"), TransitionKind::FRUIT.map(Fx::Transition).to_vec()), (tr!("しかけ (カーテン・パズルなど)"), TransitionKind::STAGE.map(Fx::Transition).to_vec())] },
        Group::plain(tr!("オーディオトランジション"), TransitionKind::AUDIO.iter().map(|(k, _)| Fx::Transition(*k)).collect()),
        Group { name: tr!("ビデオエフェクト"), items: vec![Fx::Stabilize, Fx::ChromaKey, Fx::Color, Fx::Vr, Fx::Deinterlace], subs: VIDEO_SUBS.iter().map(|g| (lemonteavideo_i18n::tr(g), video_group(g))).collect() },
        // 文字の出し方・消し方は、種類ごとに 1 つずつ並べる (置くと登場と退場に付く)
        Group { name: tr!("文字のエフェクト"), items: video_group(nt!("文字")).into_iter().filter(|f| *f != Fx::Video(EffectKind::TextShow)).collect(), subs: vec![(tr!("出し方・消し方 (タイトル・曲名に)"), (0..FRUIT_SHOWS).map(Fx::TextShow).collect()), (tr!("出し方・消し方 (果物と野菜)"), (FRUIT_SHOWS..TEXT_SHOWS.len()).map(Fx::TextShow).collect())] },
        Group::plain(tr!("オーディオエフェクト"), vec![Fx::Loudness]),
    ]
}

fn video_group(g: &str) -> Vec<Fx> {
    KINDS.iter().filter(|k| k.group == g).map(|k| Fx::Video(k.kind)).collect()
}

/// 飾りのあるトランジションを探すときの言葉 (どれにも当てはまる言葉は `matches`)
fn decor_words(k: TransitionKind) -> &'static str {
    match k {
        TransitionKind::ShootingStar => tr!("流星 星 夜空 光 尾 shooting star meteor"),
        TransitionKind::Cat => tr!("ねこ ネコ 動物 顔 cat kitty"),
        TransitionKind::Hearts => tr!("はーと 恋 ピンク heart love"),
        TransitionKind::PawPrints => tr!("猫 ねこ 犬 足あと 足跡 paw footprint"),
        TransitionKind::Sakura => tr!("さくら 花びら 春 和風 cherry blossom petal"),
        TransitionKind::Glitter => tr!("キラキラ 光 輝き グリッター glitter sparkle"),
        TransitionKind::Bubbles => tr!("泡 しゃぼん玉 虹色 bubble"),
        TransitionKind::Fireworks => tr!("夏 祭り 夜空 光 firework"),
        TransitionKind::Ribbons => tr!("帯 お祝い 贈り物 ribbon"),
        TransitionKind::SnowCrystals => tr!("冬 雪 氷 snowflake crystal winter"),
        TransitionKind::MusicNotes => tr!("音楽 曲 リズム 棒 music note equalizer"),
        TransitionKind::Rainbow => tr!("虹 レインボー 七色 カラフル rainbow"),
        TransitionKind::Penlights => tr!("ライブ 客席 応援 コンサート 会場 光 penlight lightstick concert"),
        TransitionKind::Kaleidoscope => tr!("まんげきょう 鏡 模様 幾何学 カラフル kaleidoscope mirror pattern"),
        TransitionKind::MagicCircle => tr!("まほうじん 魔法 呪文 円 光 ファンタジー magic circle spell"),
        TransitionKind::Watercolor => tr!("絵の具 にじむ 紙 絵画 watercolor paint wash"),
        TransitionKind::PageTurn => tr!("本 絵本 紙 めくる 丸まる page turn curl book"),
        TransitionKind::Curtain => tr!("幕 舞台 劇場 開演 布 curtain stage theater"),
        TransitionKind::Zipper => tr!("チャック ジッパー 開ける 布 金具 zipper zip"),
        TransitionKind::Puzzle => tr!("ジグソー ピース ばらばら 崩れる jigsaw puzzle piece"),
        TransitionKind::Lemon => tr!("れもん 檸檬 果物 くだもの フルーツ 黄色 輪切り lemon fruit citrus"),
        TransitionKind::Orange => tr!("おれんじ みかん 蜜柑 果物 くだもの フルーツ 輪切り 転がる orange fruit citrus"),
        TransitionKind::Apple => tr!("リンゴ 林檎 果物 くだもの フルーツ 赤 かじる apple fruit bite"),
        TransitionKind::Grapes => tr!("ブドウ 葡萄 マスカット 果物 くだもの フルーツ 紫 粒 grape fruit"),
        TransitionKind::Pineapple => tr!("ぱいなっぷる パイン 果物 くだもの フルーツ 南国 夏 pineapple fruit tropical"),
        TransitionKind::Peach => tr!("もも モモ ピーチ 果物 くだもの フルーツ 昔話 川 割れる peach fruit"),
        TransitionKind::Cherries => tr!("サクランボ チェリー 果物 くだもの フルーツ 赤 揺れる cherry fruit"),
        TransitionKind::Carrot => tr!("ニンジン 人参 野菜 やさい うさぎ carrot vegetable"),
        _ => "",
    }
}

/// 飾りのあるトランジションの動きの説明
fn decor_hint(k: TransitionKind) -> &'static str {
    match k {
        TransitionKind::ShootingStar => tr!("星が光の尾を引いて横切り、通った跡が開いて次の映像になります"),
        TransitionKind::Cat => tr!("猫の顔がまばたきをして、顔の形の窓から次の映像が広がります"),
        TransitionKind::Hearts => tr!("ハートが鼓動しながら大きくなり、その中から次の映像になります"),
        TransitionKind::PawPrints => tr!("肉球の足あとがぺたぺたと付き、つながって次の映像になります"),
        TransitionKind::Sakura => tr!("桜の花びらの群れが風に乗って横切り、通った所から次の映像になります"),
        TransitionKind::Glitter => tr!("たくさんの光がまたたき、そのまわりから次の映像がにじみ出ます"),
        TransitionKind::Bubbles => tr!("次の映像の入ったシャボン玉が上り、大きな玉が画面を包んではじけます"),
        TransitionKind::Fireworks => tr!("花火が開いた所から次の映像が見え、火の粉が残ります"),
        TransitionKind::Ribbons => tr!("波打つリボンが画面を横切り、その後ろから次の映像になります"),
        TransitionKind::SnowCrystals => tr!("雪の結晶が咲くように広がり、その形の窓から次の映像になります"),
        TransitionKind::MusicNotes => tr!("リズムを刻む光の棒がせり上がり、音符が舞って次の映像になります"),
        TransitionKind::Rainbow => tr!("雲の間に虹がかかり、虹の内側から次の映像になります"),
        TransitionKind::Penlights => tr!("客席のペンライトの波が下からせり上がり、次の映像になります"),
        TransitionKind::Kaleidoscope => tr!("虹色の輪が広がって映像が万華鏡の模様になり、回りながら次の映像に変わります"),
        TransitionKind::MagicCircle => tr!("光の線が魔法陣を描き、その中に次の映像が現れて、画面いっぱいに広がります"),
        TransitionKind::Watercolor => tr!("水のしずくが落ちた所から絵の具がにじみ、水彩画のように次の映像が広がります"),
        TransitionKind::PageTurn => tr!("前の映像が紙のページのように丸まってめくれ、下から次の映像が現れます"),
        TransitionKind::Curtain => tr!("前の映像がひだのある幕になって左右に開き、奥から次の映像が現れます"),
        TransitionKind::Zipper => tr!("金具が下りてファスナーが開き、前の映像が左右に分かれて次の映像が現れます"),
        TransitionKind::Puzzle => tr!("前の映像がジグソーパズルになり、ピースが外れて落ちて、次の映像が現れます"),
        TransitionKind::Lemon => tr!("輪切りのレモンが回り、房が 1 つずつ次の映像になって、大きく広がります"),
        TransitionKind::Orange => tr!("輪切りのオレンジがころころ転がって横切り、通った跡が次の映像になります"),
        TransitionKind::Apple => tr!("しゃくしゃくとかじられて、かじった跡から次の映像が見えてきます"),
        TransitionKind::Grapes => tr!("ぶどうの粒がぽんぽんと実り、粒の中が次の映像になってつながります"),
        TransitionKind::Pineapple => tr!("パイナップルの皮の模様が画面に広がり、ひし形が 1 つずつ開いて次の映像になります"),
        TransitionKind::Peach => tr!("大きな桃が川を流れてきて、ぱかっと割れると、光の中から次の映像が広がります"),
        TransitionKind::Cherries => tr!("茎でつながった 2 つの実が揺れながら下りてきて、実の中から次の映像が広がります"),
        TransitionKind::Carrot => tr!("にんじんが左右から飛び交い、通った跡が次の映像になります"),
        _ => "",
    }
}

/// 文字の出し方・消し方を探すときの言葉 (どれにも当てはまる言葉は `matches`)
fn show_words(i: usize) -> &'static str {
    match TEXT_SHOWS.get(i).map_or("", |s| s.id) {
        "stardust" => tr!("星 スター 粒 star dust"),
        "shooting_star" => tr!("流星 星 光 shooting star"),
        "trace" => tr!("なぞる 輪郭 線 書く 描く outline trace draw"),
        "jelly" => tr!("弾む 跳ねる 落ちる ゼリー bounce jelly drop"),
        "petals" => tr!("桜 さくら 花 春 petal sakura"),
        "ink" => tr!("水彩 絵の具 にじむ 色 watercolor ink bleed"),
        "glint" => tr!("光 キラキラ 輝き 帯 glint shine sparkle"),
        "neon" => tr!("光 看板 管 夜 点灯 neon sign"),
        "water" => tr!("波 ゆらゆら 水中 波紋 water ripple"),
        "bubbles" => tr!("泡 しゃぼん玉 bubble"),
        "notes" => tr!("音楽 曲 ハート 星 跳ねる music note"),
        "line" => tr!("ライン せり上がる シンプル line rise"),
        "glitch" => tr!("ノイズ 乱れ バグ デジタル 色ずれ glitch noise digital"),
        "origami" => tr!("おりがみ 紙 折る たたむ 開く 和風 origami paper fold"),
        "walking_cat" => tr!("ねこ ネコ 動物 散歩 歩く walking cat kitty"),
        "handwriting" => tr!("書く 書き順 ペン 筆 習字 handwriting write pen"),
        "typewriter" => tr!("打つ 打ち込む カーソル キーボード typewriter type cursor"),
        // 果物と野菜は、トランジションと同じ言葉
        "lemon" => decor_words(TransitionKind::Lemon),
        "orange" => decor_words(TransitionKind::Orange),
        "apple" => decor_words(TransitionKind::Apple),
        "grapes" => decor_words(TransitionKind::Grapes),
        "pineapple" => decor_words(TransitionKind::Pineapple),
        "peach" => decor_words(TransitionKind::Peach),
        "cherries" => decor_words(TransitionKind::Cherries),
        "carrot" => decor_words(TransitionKind::Carrot),
        _ => "",
    }
}

/// 文字の出し方・消し方の動きの説明
pub fn show_hint(i: usize) -> &'static str {
    match TEXT_SHOWS.get(i).map_or("", |s| s.id) {
        "stardust" => tr!("星くずが渦を巻いて集まり、字になります。消えるときは、星くずになって舞い上がります"),
        "shooting_star" => tr!("流れ星が文字の上を横切り、通った所に字が現れます。消えるときも、流れ星が連れていきます"),
        "trace" => tr!("光の点が字の輪郭をなぞり、線の中に色が満ちて字になります"),
        "jelly" => tr!("1 文字ずつ落ちてきて、ゼリーのようにぷるんと弾みます"),
        "petals" => tr!("風に乗った花びらが集まって字になり、花びらになって散ります"),
        "ink" => tr!("水彩のように色がにじんで広がり、くっきりした字になります"),
        "glint" => tr!("光の帯が斜めに通り、通った所から字が現れて、きらっと光ります"),
        "neon" => tr!("ネオン管がちかちかとともり、光が落ち着いて字になります"),
        "water" => tr!("水の中から、ゆらゆらと浮かび上がります"),
        "bubbles" => tr!("字の入ったシャボン玉が上ってきて、はじけて字になります"),
        "notes" => tr!("音符・星・ハートがぴょんと跳ねてきて、字に変わります"),
        "line" => tr!("光る線が左右に伸び、線の中から字がせり上がります"),
        "glitch" => tr!("色の付いた四角いノイズが走り、ずれて乱れた字が組み上がります"),
        "origami" => tr!("たたんだ折り紙がぱたぱたと開いて、字の書かれた紙になります。登場と退場の両方に付けると、間も紙に乗ったままです (どちらか片方だけなら、紙は消えて字だけになります)"),
        "walking_cat" => tr!("猫が文字の上を歩き、足もとに字が出てきます。消えるときは、猫が通ったあとの字がころんと落ちます"),
        "handwriting" => tr!("光るペン先が、1 画ずつ字を書いていきます。ひらがな・カタカナ・英数字は書き順のとおりに、漢字などは上から・左からの順に書きます"),
        "typewriter" => tr!("カーソルのうしろに 1 文字ずつ打ち込まれ、消えるときは後ろから 1 文字ずつ消えます"),
        "lemon" => tr!("字の上のレモンがぎゅっと絞られ、しずくが落ちて字になります。消えるときは、字がしずくになって落ちます"),
        "orange" => tr!("輪切りのオレンジが字の前を転がり、通ったあとに字が現れます。消えるときは、もう一度転がって字を連れていきます"),
        "apple" => tr!("りんごが 1 つずつ落ちてきて弾み、字に変わります。消えるときは、しゃくしゃくとかじられてなくなります"),
        "grapes" => tr!("ぶどうの粒が字の形に実って、字になります。消えるときは、粒になってころころ落ちます"),
        "pineapple" => tr!("パイナップルの皮の模様の字が、葉っぱを生やして跳び出し、ふつうの字になります。消えるときも、模様に戻ってひし形ずつ消えます"),
        "peach" => tr!("桃がぱかっと割れて、中から字が出てきます。消えるときは、字が桃に包まれて、しぼんでいきます"),
        "cherries" => tr!("2 文字ずつ茎でつながり、さくらんぼのように揺れながら下りてきます。消えるときは、揺れながら上がっていきます"),
        "carrot" => tr!("土から葉っぱが出て、字がにんじんのようにすぽっと抜けます。消えるときは、土の中へもぐっていきます"),
        _ => "",
    }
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
        // 一覧には種類ごとに並ぶ (`Fx::TextShow`)
        EffectKind::TextShow => tr!("文字 タイトル 曲名 登場 退場 フェード 可愛い かわいい title text in out fade cute"),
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
    let common = match fx {
        Fx::Transition(k) if k.is_decor() => tr!("飾り 可愛い かわいい 綺麗 きれい cute pretty decorative"),
        Fx::Transition(k) if k.is_stage() => tr!("しかけ 可愛い かわいい 楽しい 面白い cute fun playful"),
        Fx::TextShow(_) => video_words(EffectKind::TextShow),
        _ => "",
    };
    // やさしい日本語の画面では、ふつうの名前でも探せる
    let hay = format!("{} {} {} {common}", fx.label(), lemonteavideo_i18n::original(fx.label()), fx.words()).to_lowercase();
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
    /// 次のフレームで見える所まで送る見出し・分類 (自己テスト)
    pub(crate) reveal: Option<&'static str>,
}

impl FxUi {
    /// 一覧を描く。環境設定（既定・お気に入り）を変えたら true。
    /// `color_ext` は今のタイムラインの「色拡張」（オフなら色を変えるものは灰色で、ドラッグできない）。タイムライン設定を開くときは `open_settings` を true にする
    pub fn ui(&mut self, ui: &mut egui::Ui, prefs: &mut Prefs, color_ext: bool, open_settings: &mut bool) -> bool {
        let pal = Pal::of(ui);
        let mut changed = false;
        let reveal = self.reveal.take();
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
                        if reveal == Some(name) {
                            r.header_response.scroll_to_me(Some(egui::Align::Center));
                        }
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
        // どの項目も名前が付いていて、お気に入りの名前は重ならない
        let all: Vec<Fx> = all_groups().into_iter().flat_map(Group::all).collect();
        assert!(all.iter().all(|f| !f.label().is_empty() && !f.hint().is_empty()));
        assert!(all.iter().enumerate().all(|(i, f)| all[..i].iter().all(|g| g.key() != f.key())));
    }

    /// 飾りのあるトランジションと文字の出し方・消し方: どれも探す言葉と動きの説明があり、「可愛い」「タイトル」で見つかる
    #[test]
    fn decor_and_text_shows() {
        for k in TransitionKind::DECOR.into_iter().chain(TransitionKind::STAGE).chain(TransitionKind::FRUIT) {
            let f = Fx::Transition(k);
            assert!(!decor_words(k).is_empty() && !decor_hint(k).is_empty() && f.hint().starts_with(decor_hint(k)), "{k:?}");
            assert!(f.is_video() && !f.changes_color() && matches(f, "可愛い") && matches(f, "cute"), "{k:?}");
        }
        for (i, s) in TEXT_SHOWS.iter().enumerate() {
            let f = Fx::TextShow(i);
            assert!(!show_words(i).is_empty() && !show_hint(i).is_empty() && f.hint().starts_with(show_hint(i)), "{}", s.id);
            assert!(f.is_video() && !f.changes_color() && matches(f, "タイトル") && matches(f, "fade"), "{}", s.id);
            assert_eq!(f.key(), format!("text_show:{}", s.id));
        }
        // 「流れ星」はトランジションと文字の両方にある
        let hit: Vec<Fx> = flat(false).into_iter().map(|(f, _)| f).filter(|f| matches(*f, "流れ星")).collect();
        assert_eq!(hit, [Fx::Transition(TransitionKind::ShootingStar), Fx::TextShow(1)]);
        assert!(!matches(Fx::Transition(TransitionKind::WipeLeft), "可愛い"));
    }

    /// 映像のエフェクトはどれも 1 回ずつ並ぶ。文字以外の分類はビデオエフェクトの中に開く
    #[test]
    fn nested_groups() {
        let all: Vec<Fx> = all_groups().into_iter().flat_map(Group::all).collect();
        for k in KINDS {
            // 文字の出し方・消し方は、種類ごとに並ぶ
            let want = (k.kind != EffectKind::TextShow) as usize;
            assert_eq!(all.iter().filter(|f| **f == Fx::Video(k.kind)).count(), want, "{}", k.kind.label());
            assert!(k.group == "文字" || VIDEO_SUBS.contains(&k.group), "{}", k.group);
        }
        let top: Vec<&str> = all_groups().iter().map(|g| g.name).collect();
        assert_eq!(top, ["ビデオトランジション", "オーディオトランジション", "ビデオエフェクト", "文字のエフェクト", "オーディオエフェクト"]);
        let video = all_groups().into_iter().find(|g| g.name == "ビデオエフェクト").unwrap();
        assert_eq!(video.items, [Fx::Stabilize, Fx::ChromaKey, Fx::Color, Fx::Vr, Fx::Deinterlace]);
        assert_eq!(video.subs.iter().map(|(n, _)| *n).collect::<Vec<_>>(), VIDEO_SUBS);
        // 飾りのあるトランジションと文字の出し方・消し方は、それぞれの見出しの中に開く。トランジションはどれも 1 回ずつ
        let subs = |name: &str| all_groups().into_iter().find(|g| g.name == name).unwrap().subs;
        assert_eq!(subs("ビデオトランジション")[0].1, TransitionKind::DECOR.map(Fx::Transition));
        assert_eq!(subs("ビデオトランジション")[1].1, TransitionKind::FRUIT.map(Fx::Transition));
        assert_eq!(subs("ビデオトランジション")[2].1, TransitionKind::STAGE.map(Fx::Transition));
        assert_eq!(subs("文字のエフェクト").iter().map(|g| g.1.len()).sum::<usize>(), TEXT_SHOWS.len());
        // 果物と野菜は、トランジションと文字で同じ名前・同じ並び
        let names = |i: usize, group: &str| subs(group)[i].1.iter().map(|f| f.label()).collect::<Vec<_>>();
        assert_eq!(names(1, "文字のエフェクト"), names(1, "ビデオトランジション"));
        assert!(TransitionKind::VIDEO.iter().all(|(k, _)| all.iter().filter(|f| **f == Fx::Transition(*k)).count() == 1));
        assert!(all_groups().iter().filter(|g| g.name.starts_with("オーディオ")).all(|g| g.subs.is_empty()));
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
        // VR の切り出しは色を変えないので、いつでも使える。「360」「全天球」でも見つかる
        assert!(flat(false).contains(&(Fx::Vr, true)) && ["VR", "360", "全天球", "reframe"].iter().all(|q| matches(Fx::Vr, q)));
        assert!(flat(true).contains(&(Fx::Color, true)));
        assert!(flat(false).contains(&(Fx::Color, false)) && flat(false).contains(&(Fx::Video(EffectKind::Invert), false)));
        // どちらでも同じ並び。使えないのは色を変えるものだけ
        assert_eq!(flat(true).iter().map(|(f, _)| *f).collect::<Vec<_>>(), flat(false).iter().map(|(f, _)| *f).collect::<Vec<_>>());
        assert!(flat(true).iter().all(|(_, u)| *u));
        assert!(flat(false).iter().all(|(f, u)| *u == !f.changes_color()));
    }
}
