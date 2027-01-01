# LTV プラグイン API リファレンス (API 1.8)

LemonTea Video Tool 独自のプラグインの形式。C ABI の DLL なので、C・C++・Rust・Zig など、C の関数を公開できる言語ならどれでも作れる。

- C のヘッダー: `sdk/ltv_plugin.h` (Unlicense。そのまま使ってよい)
- 見本: `plugins/ltv-samples` (Rust。映像のエフェクト・音声の出力・書き出しのあと。Unlicense)。素材の読み込みの例は `crates/lemonteavideo-plugin/tests/media_import.rs` (偽のプラグイン)
- 全体の設計: `docs/PLUGINS.md`

## 1. ファイルと置き場所

- DLL の拡張子を `.ltvplugin` にする (中身はふつうの Windows x64 の DLL)
- 置き場所: `%LOCALAPPDATA%\lemonteavideo\plugins`、アプリの exe の隣の `plugins`、またはプラグインの画面 (ファイル → プラグイン...) で足したフォルダ
- 置いたら、プラグインの画面で「探し直す」を押す (起動のあとにも、新しい・変わったファイルを自動で調べる)
- 調べるのは別のプロセスで行う。調べている途中で落ちた・45 秒で終わらなかった DLL は「使えません」になり、読み込まない
- 新しく置いた DLL は、利用者が確認の画面で信頼するまで調べない (読み込まない)。置き直して中身が変わったときも聞き直す
- AI エージェントが作るときは、MCP の `ltv_plugin_sdk` で SDK と手順を受け取り、`%LOCALAPPDATA%\lemonteavideo\ai_plugins\<名前>\source` にソースを置いてビルドし、
  `install_ltv_plugin` でソースコードと一緒に置く (`docs/PLUGINS.md` の「AI が作る LTV プラグイン」)

## 2. 入り口と版

```c
LTV_EXPORT const ltv_plugin_list *ltv_plugin_entry(const ltv_host *host);
```

- DLL が公開する関数はこれ 1 つ。ホストは DLL を読み込んだあと 1 回だけ呼ぶ (以降、DLL を解放しない)
- `host->api_major` が自分の `LTV_API_MAJOR` と違えば NULL を返す (ホストも、`ltv_plugin_list::api_major` が違うプラグインを読み込まない)
- 版の決まり: `major.minor`。今は **1.8** (1.1 で `ltv_video_frame_info` の末尾に `render_scale`、1.2 で `ltv_host` の末尾に `thread_placement`・`enter_thread_placement`、1.3 で種類「素材の読み込み」(`LTV_KIND_MEDIA_IMPORT`)、1.4 でその「ファイルごとの値」と「曲の一覧」、1.5 で映像のエフェクトの色の情報 (`ltv_video_frame_info` の末尾の `primaries`・`transfer`・`sdr_white`・`peak_nits` と `ltv_video_effect` の末尾の `color_flags`)、1.6 で音声の出力の遅れと方式の名前 (`ltv_audio_output` の末尾の `latency`・`output_name`)、1.7 で音声の出力の音量 (`ltv_audio_output` の末尾の `set_volume`・`get_volume`)、1.8 で多言語 (`ltv_host` の末尾の `language` と `ltv_plugin_list` の末尾の `language`・`translate`) を足した)
  - minor を上げるとき (後方互換): 構造体の**末尾にだけ**項目を足す。各構造体の先頭の `struct_size` を見れば、相手がどこまで知っているかが分かる
    (ホストは `struct_size` より後ろの項目を読まない。プラグインも同じようにする)
  - ホストは、プラグインが作る `ltv_plugin_list`・`ltv_plugin_desc`・`ltv_param_desc` の `struct_size` を確かめる。1.0 の形 (今の項目すべて) より
    小さければ、その一覧は読まない・その記述は一覧に出さない。値の記述の配列 (`params`・`file_params`) は、**1 つ目の `struct_size` の間隔で**
    読む。そのため配列のすべての項目に同じ `sizeof(ltv_param_desc)` を入れる (あとの版で末尾に項目を足したプラグインも、古いホストで読める)
  - `struct_size` のない構造体 (`ltv_value`・`ltv_values`・`ltv_image`・`ltv_audio_device`・`ltv_audio_format`・`ltv_import_item`) は、
    形を**変えない** (1.x のあいだずっと)。項目を足したいときは、minor を上げて**新しい構造体と新しい関数**を足す
    (例: `ltv_audio_device2` と、それを返す `list_devices2` を `ltv_audio_output` の末尾に)。古い方も残し、相手の版
    (`host->api_minor`・`ltv_plugin_list::api_minor`) を見て、新しい方を使うか決める
    - 配列で受け渡すもの (`ltv_value`・`ltv_audio_device`・`ltv_import_item`) は、項目を足すと並びの間隔が変わり、古い相手が読めなくなるため
    - `ltv_image` の色の情報などは、`struct_size` のある `ltv_video_frame_info` の末尾に足す
    - `ltv_audio_format` (ホストが渡し、プラグインが書く) を新しい構造体にするときは、ホストが既定の値を入れてから渡す
  - major を上げるとき: 互換がなくなる変更
- 返した一覧 (`ltv_plugin_list`・`ltv_plugin_desc`・値の説明・文字列) は、DLL が読み込まれているあいだずっと有効にしておく (静的に置くのが簡単)

```c
typedef struct ltv_plugin_list {
    uint32_t struct_size;            /* sizeof(ltv_plugin_list) */
    uint32_t api_major, api_minor;   /* LTV_API_MAJOR, LTV_API_MINOR */
    const ltv_plugin_desc *const *plugins;
    uint32_t count;
    const char *language;            /* 1.8 から: 記述の文を書いた言語 (NULL 可) */
    const char *(*translate)(const char *language, const char *text);   /* 1.8 から: 文の訳 (NULL 可) */
} ltv_plugin_list;
```

1 つの DLL に何個でもプラグインを入れられる (見本は 3 つ)。

## 3. 共通の決まり

| 項目 | 決まり |
|---|---|
| 文字列 | UTF-8、NUL 終端。ホストから渡したものは、その呼び出しのあいだだけ有効 |
| 呼び出し規約 | C (Windows x64 は 1 つだけ) |
| 戻り値 | `LTV_OK` (0) / `LTV_ERROR` (1) / `LTV_CANCELLED` (2) |
| エラーの文 | `char *error, uint32_t error_size` の枠に NUL 終端で書く (はみ出す分は切る) |
| 例外・panic | DLL の外へ出さない (C++ の例外・Rust の panic は関数の中で捕まえる) |
| ログ | `host->log(host, LTV_LOG_INFO / WARNING / ERROR, "文")`。どのスレッドから呼んでもよい |
| 自分で作るスレッド | 1.2 から。下の「スレッドの載せ先」 |

### スレッドの載せ先 (1.2 から)

ホストは CPU の載せ分け (P コア / E コア、AMD の CCD・V-Cache などで、プレビューの計算と裏の仕事を分けるもの。環境設定・環境変数で入れる) をすることがある。
自分でスレッドを作って並列に処理するプラグインは、作ったスレッドをホストに呼ばれたスレッドと同じ載せ先に載せる (載せないと、どのコアでも動くスレッドになり、
プレビューの計算と裏の仕事を分けた意味がなくなる)。

```c
/* ホストに呼ばれたスレッド (render など) で。host->struct_size で 1.2 の項目があるかを確かめる */
uint32_t n = 0;
uint64_t place = host->thread_placement(host, &n);   /* n = 並列に処理するときのスレッドの数 (載せ先の論理プロセッサの数) */
/* 作ったスレッドの最初で */
host->enter_thread_placement(host, place);
```

- 載せ分けをしないときは `place` が 0 で、`n` は全部の論理プロセッサの数 (`enter_thread_placement` は何もしない)

### 多言語 (1.8 から)

画面は 6 つの言語 (`"ja"` 日本語・`"en"` 英語・`"zh-Hans"` 簡体中国語・`"zh-Hant"` 繁体中国語・`"ko"` 韓国語・`"th"` タイ語 (1.1.1 から)。あとの版で増えることがある) で出る。プラグインの文も合わせられる。
対応しなくてもよい (元の文がそのまま出る)。英語の訳だけを付けるのでもよい。

**記述の文** (プラグインの名前・説明、値の名前・選択肢・単位、出力の方式の名前) は、元の言語で書いておき、`ltv_plugin_list` に訳を返す関数を入れる。

```c
static const char *translate(const char *language, const char *text) {
    static const struct { const char *text, *en, *ko; } t[] = {
        { "反転", "Invert", "반전" },
        { "強さ", "Strength", "강도" },
    };
    for (size_t i = 0; i < sizeof t / sizeof *t; i++) {
        if (strcmp(t[i].text, text)) continue;
        if (!strcmp(language, "en")) return t[i].en;
        if (!strcmp(language, "ko")) return t[i].ko;
    }
    return NULL;   /* 訳がない */
}
static const ltv_plugin_list list = { sizeof(ltv_plugin_list), LTV_API_MAJOR, LTV_API_MINOR, items, 1, "ja", translate };
```

- ホストは調べるときに、文ごと・言語ごとに `translate` を呼んで覚えておく。言語を替えても調べ直しは要らない
- 出す文の決め方: 画面の言語が `language` (元の言語) と同じなら元の文 → 画面の言語の訳 → 英語の訳 → 元の文。`language` が NULL なら英語の訳は代わりに使わない
- ID・値の鍵 (`id`)・`vendor`・`version`・`default_text` は訳さない

**動いているあいだの文** (エラー・進み具合・ログ、出力先の名前、曲の名前と注) は、作るときに今の言語を聞いて、その言語で書く。

```c
/* host->struct_size で 1.8 の項目があるかを確かめる */
const char *lang = host->language(host);   /* "en" など。知らない言語には英語で返す */
```

- 利用者は動いているあいだに言語を替えられるので、文を作るたびに聞く

Rust では `ltv_lang.rs` (SDK に入っている。std だけに依存) を取り込むと、5 言語 (タイ語のほか) の表 1 つで両方に使える。タイ語の画面では英語で出る。使い方はファイルの頭と見本を見る。

### プラグインの記述

```c
typedef struct ltv_plugin_desc {
    uint32_t struct_size;
    uint32_t kind;           /* LTV_KIND_VIDEO_EFFECT / AUDIO_OUTPUT / POST_EXPORT / MEDIA_IMPORT */
    const char *id;          /* 重ならない ID (「作者.名前」など)。プロジェクトに "ltv:<id>" で保存する */
    const char *name;        /* 画面に出す名前 */
    const char *vendor;
    const char *version;
    const char *description; /* NULL 可 */
    const ltv_param_desc *params;
    uint32_t param_count;
    const void *api;         /* kind に応じた関数の表 */
} ltv_plugin_desc;
```

- **ID は変えない** (プロジェクトに保存されるため。変えると、そのエフェクトは「この PC にないプラグイン」になる)

### 値 (設定)

```c
typedef struct ltv_param_desc {
    uint32_t struct_size;
    const char *id;        /* 保存の鍵 (英数字と _ . -)。変えない */
    const char *name;      /* 画面の名前 */
    uint32_t type;         /* LTV_PARAM_* */
    double min_value, max_value, default_value;
    const char *const *choices;  uint32_t choice_count;   /* CHOICE の選択肢 */
    const char *default_text;    /* TEXT / PATH / FOLDER の既定 (NULL 可) */
    const char *unit;            /* "dB" など (NULL 可) */
} ltv_param_desc;
```

| type | 画面 | 値 |
|---|---|---|
| `LTV_PARAM_FLOAT` | スライダー (min〜max) | `number` |
| `LTV_PARAM_INT` | 整数のスライダー | `number` (整数) |
| `LTV_PARAM_BOOL` | チェック | `number` (0 / 1) |
| `LTV_PARAM_CHOICE` | 選択 | `number` (選択肢の番号 0〜) |
| `LTV_PARAM_TEXT` | 文字の欄 | `text` |
| `LTV_PARAM_PATH` / `FOLDER` | 文字の欄 + 「選ぶ...」 | `text` |

- 映像のエフェクトの FLOAT・INT はキーフレームを打てる (タイムラインの「編集拡張」がオンのとき)。ホストが曲線を評価して、フレームごとに今の値を渡す
- 呼び出しには、宣言した**すべての**値を `ltv_values` で渡す (利用者が変えていない値は `default_value` / `default_text`)

```c
typedef struct ltv_value { const char *id; double number; const char *text; } ltv_value;
typedef struct ltv_values { const ltv_value *items; uint32_t count; } ltv_values;
```

## 4. 映像のエフェクト (`LTV_KIND_VIDEO_EFFECT`)

```c
typedef struct ltv_video_effect {
    uint32_t struct_size;
    uint32_t pixel_formats;   /* (1 << LTV_PIXEL_RGBA8) | (1 << LTV_PIXEL_RGBA32F) */
    void *(*create)(const ltv_host *host);
    void (*destroy)(void *instance);
    int32_t (*render)(void *instance, const ltv_video_frame_info *info, const ltv_values *params, ltv_image *image);
    uint32_t color_flags;     /* 1.5 から: LTV_COLOR_HDR_AWARE (0 なら SDR に直して渡す) */
} ltv_video_effect;
```

- インスタンスはクリップのエフェクト 1 つに 1 つ。プレビュー用と書き出し用に別々に作ることがある
- `render` は画像を**その場で書き換える** (大きさは変えない)。同じインスタンスを 2 つのスレッドから同時に呼ぶことはない (別のインスタンスは同時に呼ぶことがある)
- 画像: 左上から、`stride` バイトごとに 1 行。**ストレートアルファ** (プリマルチプライドでない)
  - `LTV_PIXEL_RGBA8`: 1 画素 4 バイト (R, G, B, A)
  - `LTV_PIXEL_RGBA32F`: 1 画素 float × 4 (0〜1)。両方に対応していれば float で渡す。10 ビット (以上) のタイムラインでは、10 ビット以上の素材・
    16 ビットの画像を **16 ビットの精度のまま** float にして渡す (8 ビットに落とさない)。RGBA8 だけのプラグインには 8 ビットにして渡す
- 画素の値の意味 (1.5 から): タイムラインの色の**信号の値** (曲線のかかった値。直線の光ではない)
  - `color_flags` に `LTV_COLOR_HDR_AWARE` を立てないプラグイン (1.4 までのプラグインも) には、タイムラインが HDR (PQ / HLG) や BT.2020 でも、
    ホストが **SDR の BT.709** (sRGB の曲線、SDR の白 203 nits = 1.0) に直して渡し、返った結果をタイムラインの色に戻す。
    SDR の白より明るい所と、BT.709 の外の色は切れる (SDR のタイムラインに置いたのと同じ見た目になる。SDR を前提にした処理はこちら)
  - `LTV_COLOR_HDR_AWARE` を立てたプラグインには、タイムラインの信号の値のまま渡す。意味は `info` の末尾 (`info->struct_size` で有無を確かめる):
    - `primaries`: `LTV_PRIMARIES_BT709` / `LTV_PRIMARIES_BT2020`
    - `transfer`: `LTV_TRANSFER_SDR` (白 = 1.0) / `LTV_TRANSFER_PQ` (SMPTE ST 2084。1.0 = 10000 nits) / `LTV_TRANSFER_HLG` (ARIB STD-B67)
    - `sdr_white`: SDR の白 (203 nits) の信号の値 (SDR は 1、PQ は約 0.58、HLG は 0.75)。白を基準にする処理 (反転・しきい値など) はこれを白として使う
    - `peak_nits`: タイムラインの HDR のピークの明るさ (nits。SDR は 0)
- 渡す画像は、素材を「画面 (書き出しの解像度) に収まる大きさ」に縮めたもの。タイムラインの解像度は `info->sequence_width / height`
- 画像の大きさはプレビューと書き出しで違う (プレビューは表示の大きさ、書き出しは書き出しの解像度に合わせる)。
  `info->render_scale` (1.1 から。`info->struct_size` で有無を確かめる) は、渡す画像の素材の元の解像度に対する倍率 (画像の幅 / 素材の幅)。
  ぼかしの半径など**画素の単位の値は、素材の元の解像度の画素で決めて `render_scale` を掛けて使う**と、プレビューと書き出しで同じ見た目になる。
  決まった大きさに縮めてから処理するプラグイン (縦 240 行に縮めるものなど) は、倍率を使わなくても同じ見た目になる
- `info->time` はクリップの素材の中の時刻 (秒)、`info->frame_rate` はタイムラインのフレームレート
- 掛かる順: 素材の 1 フレーム → プラグインのエフェクト (付けた順) → 位置・拡大・回転 → クロマキー → 色補正
- CPU の合成と GPU の合成で同じ画像を渡す (GPU の合成のときも、CPU で読んだ画像にエフェクトを掛けてから送る)。
  プレビューと書き出しは、上のとおり大きさが違う
- 失敗 (`LTV_OK` 以外)・panic のときは、そのフレームは素通しにする

## 5. 音声の出力 (`LTV_KIND_AUDIO_OUTPUT`)

再生の音の出力先を作る。環境設定の「音声出力 → 出力の方式」に、WASAPI 共有・排他と並んで、プラグインが決めた方式の名前 (`output_name`。
"WaveOut" など。1.5 までのプラグイン・空ならプラグインの名前) が出る。選ぶと、その下にプラグインの出力先と値が出る。
音声編集でも、同じ設定で使える (環境設定の「音声の出力」。トラックへの録音と、録音の画面の伴奏も、この出力で流せる)。

```c
typedef struct ltv_audio_output {
    uint32_t struct_size;
    uint32_t (*list_devices)(const ltv_host *host, ltv_audio_device *out, uint32_t capacity);
    void *(*open)(const ltv_host *host, const char *device_id, const ltv_values *params,
                  ltv_audio_format *format, ltv_audio_render_fn render, void *host_ctx,
                  char *error, uint32_t error_size);
    int32_t (*start)(void *stream);
    void (*close)(void *stream);
    uint32_t (*latency)(void *stream); /* 1.6 から */
    const char *output_name;           /* 1.6 から */
    int32_t (*set_volume)(void *stream, float gain);   /* 1.7 から */
    int32_t (*get_volume)(void *stream, float *gain);  /* 1.7 から */
} ltv_audio_output;

typedef void (*ltv_audio_render_fn)(void *host_ctx, float *interleaved, uint32_t frames);
```

- `list_devices`: 出力先を `out` に最大 `capacity` 個書き、**全部の数**を返す (ホストは `capacity = 0` で数を聞いてから、もう一度呼ぶ)
- `open`: `format` は、入りがホストの望む形式 (サンプリングレートはタイムライン・曲のもの、チャンネルは 2)、出るときに実際の形式を書く。
  ホストは実際の形式で音を作る (レートの変換はホストがする)。失敗なら NULL と `error`
- 音のもらい方 (プル型): プラグインの出力のスレッド (機器のコールバック・割り込みなど) から `render(host_ctx, buf, frames)` を呼ぶと、
  ホストが `frames × channels` 個の float (-1〜1、インターリーブ) を書く。呼ぶのは `open` が返ってから `close` が返るまで
- `close`: 止めて片付ける。戻ったあとは `render` を呼ばない
- `latency` (1.6 から。`struct_size` で確かめる): 出力の遅れ。`render` で渡した音が実際に耳に届くまでのフレーム数 (`format` に書いたレートで。
  機器のバッファ・変換器の遅れなど) を返す。ホストは再生中の映像の表示をその分遅らせて、音と映像をそろえる。
  音声編集で録音するときは、「`render` を呼んだ時刻 + `latency`」を音が鳴った時刻とみなして、歌を曲にそろえる
  (呼ぶ間隔は揺れてもよい。この 0.5 秒でいちばん早いものを使う)。正しい値を返すほど、ぴったり合う
  `open` から `close` までのあいだ、画面のスレッドから毎フレームのように呼ぶので、計算済みの値をすぐ返す (途中で値が変わってもよい)。
  NULL・0 は遅れなし (1.5 までのプラグインと同じ。映像は渡した音の位置に合わせる)
- `output_name` (1.6 から): 出力の方式の名前 (UTF-8。DLL が読み込まれているあいだ有効に)。NULL・空ならプラグインの名前を出す
- `set_volume` (1.7 から。`struct_size` で確かめる): 再生の音量 (タイムラインの右の音量のバー) を出力の側で変える。`gain` は倍率 (0〜1。1 = 等倍、0 = 無音)。
  機器・OS の音量 (アプリごとの音量など) で変えられる出力が使う。`LTV_OK` を返したら、ホストはサンプルに音量を掛けずに (等倍で) 渡す。
  NULL・`LTV_OK` 以外なら、ホストがサンプルに音量を掛けて渡す (1.6 までと同じ)。画面のスレッドから、音量が変わったときと開いた直後に呼ぶ。
  ホストの WASAPI 共有モードも同じ形で、Windows の音量ミキサーのアプリの音量を変える
- `get_volume` (1.7 から): 出力の側の今の音量 (倍率) を `*gain` に書いて `LTV_OK`。ほかのアプリ・機器の側で変えられたとき、ホストは音量のバーをその値に合わせる。
  画面のスレッドから何度も呼ぶので、すぐ返す。NULL なら聞かない (ホストが最後に渡した値のまま)
- 値 (`params`) は、環境設定の出力先の下に出る (プラグインごとに保存)
- 開けなかったとき、ホストは共有モードで鳴らして理由を出す

見本 (`wav_output.rs`) は、10 ms ごとに `render` を呼んで WAV ファイルに書く (実時間に合わせて待つ)。音量 (`set_volume`) は書くときに自分で掛ける。

## 6. 書き出しのあと (`LTV_KIND_POST_EXPORT`)

書き出したファイルを続けて処理する (動画サイトが求める複数の解像度・形式を作る、送る、など)。
書き出しの画面の「書き出しのあと」でチェックしたものを、書き出せたあとに順に実行する。値はそこで変えられる (プラグインごとに保存)。

```c
typedef struct ltv_post_export {
    uint32_t struct_size;
    int32_t (*run)(const ltv_host *host, const ltv_export_info *info, const ltv_values *params,
                   const ltv_progress *progress, char *error, uint32_t error_size);
} ltv_post_export;
```

`info`: 書き出したファイル (`output_path`)、ホストが使っている ffmpeg.exe (`ffmpeg_path`、なければ NULL)、プロジェクトの場所
(保存していなければ NULL)、タイムラインの名前、長さ (秒)、解像度、フレームレート、サンプリングレート、チャンネル数。

`progress` (どのスレッドから呼んでもよい):

| 関数 | 使い方 |
|---|---|
| `report(ctx, fraction, message)` | 進み具合 (0〜1、分からなければ負) と説明。書き出しの画面に出る |
| `cancelled(ctx)` | 利用者が「中止」を押したら 1。長い処理はときどき確かめて、止めたら `LTV_CANCELLED` で戻る |
| `add_output(ctx, path)` | 作ったファイルを知らせる。書き出しの結果の文に並ぶ |

- `run` はホストの作業用のスレッドで呼ぶ (画面は止まらない)。終わるまで戻らなくてよい
- 外部のプロセス (ffmpeg など) を起動したら、止めるときはそのプロセスだけを止める
- 失敗は `LTV_ERROR` と `error`。ほかの書き出しのあとのプラグインは続けて実行する

## 7. 素材の読み込み (`LTV_KIND_MEDIA_IMPORT`、1.3 から。ファイルごとの値・曲の一覧は 1.4 から)

FFmpeg で読めない形式のファイルを、素材として読み込むときに変換する。
ホストは変換の結果を **中間ファイル** (映像があれば `.mkv`、音声だけなら `.mka`) にして、それを素材にする。
プロキシ・波形・同期・書き出しなどは、ほかの素材と同じように中間ファイルを読む。

```c
typedef struct ltv_media_import {
    uint32_t struct_size;
    const char *extensions;   /* 読む拡張子 (小文字、";" 区切り。例 "pss;wav")。"*" はすべて */
    int32_t (*probe)(const ltv_host *host, const char *path);   /* 1 = このプラグインで読む、0 = 読まない */
    int32_t (*convert)(const ltv_host *host, const ltv_import_source *source, const ltv_values *params,
                       const ltv_import_sink *sink, const ltv_progress *progress, char *error, uint32_t error_size);
} ltv_media_import;
```

- 読み込み (素材を読み込む・タイムラインに落とす・MCP の素材の追加・コマンドライン版の probe / multicam) のたびに、拡張子が合う
  有効なプラグインの `probe` を名前の順に呼び、最初に 1 を返したもので変換する。どれも 1 を返さなければ、今までどおり FFmpeg で読む。
  `probe` はファイルの頭だけを見て速く返す (FFmpeg で読める WAV・AVI でも、このプラグインで読むべき中身のときだけ 1 にする)
- `convert` は結果を `sink` に渡す。組み合わせは自由 (映像・音声は 1 本ずつ。2 本目はエラー):

| 関数 | 使い方 |
|---|---|
| `audio_begin(ctx, rate, channels)` → `audio_write(ctx, float*, frames)` | 解いた音声 (-1〜1、インターリーブ)。ホストは float の WAV にする |
| `video_begin(ctx, w, h, rate_num, rate_den, sar_num, sar_den)` → `video_write(ctx, ltv_image*)` | 解いた映像 (RGBA8、1 フレームずつ)。ホストは ffmpeg.exe で FFV1 にする |
| `add_file(ctx, path, streams, offset)` | FFmpeg で読めるファイル (元のファイル、または `source->work_dir` に書いたもの) の映像・音声 (`LTV_IMPORT_VIDEO` / `LTV_IMPORT_AUDIO`) をそのまま使う。`offset` 秒遅らせる。静止画は、映像も音声も解いて渡さずに PNG を 1 つだけ `LTV_IMPORT_VIDEO` で渡すと、まとめずに `.png` の中間ファイルになる (動画にしない) |

- `source->work_dir` は一時ファイルの置き場所 (ホストが作り、変換のあとに消す)。`source->ffmpeg_path` はホストの ffmpeg.exe (NULL 可)
- ホストは渡されたものを ffmpeg.exe で 1 つにまとめる (`-c copy`。MKV に入らない音声は float の PCM に、入らない映像 (圧縮していない RGB など) は FFV1 に、失わずに作り直す)
- 中間ファイルの置き場所: `%LOCALAPPDATA%\lemonteavideo\imported\<鍵>\<元の名前>.mkv`。鍵は元のファイルの中身 (大きさ・先頭と末尾の 1 MiB)・
  プラグインの ID と版・値から作るので、同じものは作り直さない (プラグインの版を上げると作り直す)。隣の `.ltvimport.json` に元のファイルと
  プラグインを残す
- 呼ぶのは読み込みのとき。`probe`・`list_items` は画面のスレッド、`convert` は作業用のスレッドで呼ぶ (変換の間も画面は止まらない)。値 (`params`) はプラグインごとの設定 (`plugins.json` の `settings`)
- 例: 試験の偽のプラグイン `crates/lemonteavideo-plugin/tests/media_import.rs`

### 1.4: ファイルごとの値・曲の一覧

中身で見分けられない・何本もの曲が入ったファイルのため、`probe` の答えと `ltv_media_import` の末尾 (`struct_size` で確かめる) を足した。

| `probe` の答え | ホストのすること |
|---|---|
| `LTV_PROBE_NO` (0) | 読まない (FFmpeg で読む) |
| `LTV_PROBE_YES` (1) | 変換する (ファイルごとの値は前に使った値・既定) |
| `LTV_PROBE_ASK` (2) | 「読み込み方を選ぶ」画面で、ファイルごとの値 (`file_params`) と曲 (`list_items`) を利用者に聞いてから変換する |
| `LTV_PROBE_FALLBACK` (3) | FFmpeg で読めない (開けない・文字の絵として開く) ときだけ、値を聞いて変換する (ヘッダーのないデータなど。拡張子 `"*"` と組で使う) |

```c
const ltv_param_desc *file_params;  uint32_t file_param_count;   /* ファイルごとの値 (数・選択・文字・ファイル・フォルダ) */
uint32_t (*list_items)(const ltv_host *host, const char *path, const ltv_values *file_values,
                       ltv_import_item *out, uint32_t capacity, char *error, uint32_t error_size);   /* NULL なら一覧なし */
typedef struct ltv_import_item { char id[256]; char name[256]; double duration; char note[256]; } ltv_import_item;
```

- `list_items` は全部の数を返す (`capacity = 0` で数を聞いてから、もう一度呼ぶ)。値が変わるたびに呼ぶので速く返す
- 利用者が選んだ曲ごとに `convert` を呼ぶ: `source->item_id` が曲の ID、`source->file_values` がファイルごとの値 (`ltv_import_source` の末尾。`struct_size` で確かめる)。
  1 曲 = 1 素材 (中間ファイルの名前は曲の名前)。変換できない曲があっても、ほかの曲は読み込む (理由は画面に出す)
- 選んだ値は、次に聞くときの初めの値になる (`plugins.json` の `settings` の `<ID>#file`)。値と曲は中間ファイルの記録とプロジェクト
  (素材の `imported_from`) に残り、中間ファイルがない PC で作り直すときに使う
- 聞けないところ (MCP の素材の追加・コマンドライン版) は、前に使った値 (なければ既定) と、曲の一覧のすべて。コマンドライン版は `--import-values "id=値;id=値"` で値を渡せる

## 8. 最小の例 (C)

```c
#include "ltv_plugin.h"

static int32_t render(void *inst, const ltv_video_frame_info *info, const ltv_values *params, ltv_image *img) {
    for (uint32_t y = 0; y < img->height; y++) {
        uint8_t *p = (uint8_t *)img->data + (size_t)y * img->stride;
        for (uint32_t x = 0; x < img->width * 4; x += 4) { p[x] = 255 - p[x]; p[x+1] = 255 - p[x+1]; p[x+2] = 255 - p[x+2]; }
    }
    return LTV_OK;
}
static void *create(const ltv_host *h) { static int dummy; return &dummy; }
static void destroy(void *i) {}

static const ltv_video_effect api = { sizeof(ltv_video_effect), 1u << LTV_PIXEL_RGBA8, create, destroy, render };
static const ltv_plugin_desc desc = { sizeof(ltv_plugin_desc), LTV_KIND_VIDEO_EFFECT, "example.invert", "反転", "Example", "1.0", NULL, NULL, 0, &api };
static const ltv_plugin_desc *const list_items[] = { &desc };
static const ltv_plugin_list list = { sizeof(ltv_plugin_list), LTV_API_MAJOR, LTV_API_MINOR, list_items, 1, NULL, NULL };

LTV_EXPORT const ltv_plugin_list *ltv_plugin_entry(const ltv_host *host) {
    return host->api_major == LTV_API_MAJOR ? &list : NULL;
}
```

ビルド例 (MSVC): `cl /LD /O2 invert.c /Fe:invert.ltvplugin`

## 9. 見本のビルド

```
cargo build --release -p ltv-samples
copy target\release\ltv_samples.dll %LOCALAPPDATA%\lemonteavideo\plugins\ltv_samples.ltvplugin
```

| ID | 種類 | 内容 |
|---|---|---|
| `jp.lemonkaju.sample.invert` | 映像のエフェクト | 反転 (オン / オフ) と明るさ (-1〜1) |
| `jp.lemonkaju.sample.wav_output` | 音声の出力 | 再生の音を 32-bit float の WAV に書く (値: 書く場所。空なら一時フォルダの `ltv_output.wav`) |
| `jp.lemonkaju.sample.variants` | 書き出しのあと | ffmpeg.exe で縦 720 / 480 / 360 の版を作る (H.264。使えない ffmpeg なら MPEG-4) |

