/*
 * ltv_plugin.h — LemonTea Video Tool の LTV プラグインの C ABI (API 1.8)
 *
 * このファイルは Unlicense (パブリックドメイン)。自由に使ってよい。
 * 説明は docs/LTV_PLUGIN_API.md、見本は plugins/ltv-samples。
 *
 * - プラグインは DLL (拡張子 .ltvplugin)。関数 ltv_plugin_entry を 1 つだけ公開する
 * - 文字列はすべて UTF-8、終端は NUL。ホストが渡した文字列・構造体は、その呼び出しのあいだだけ有効
 * - プラグインが返した記述 (ltv_plugin_list とその中身) は、DLL が読み込まれているあいだずっと有効にしておく
 *   (ホストは DLL を解放しない)
 * - 呼び出し規約は C (Windows x64 では既定の 1 つだけ)
 * - 版: LTV_API_MAJOR が違うプラグインは読み込まない。MINOR を上げるときは構造体の末尾にだけ足す。
 *   各構造体の先頭の struct_size で、相手がどこまで知っているかを見分ける
 *   ltv_param_desc の配列は、すべての項目の struct_size に sizeof(ltv_param_desc) を入れる (ホストはその間隔で読む)
 *   struct_size のない構造体 (ltv_value・ltv_values・ltv_image・ltv_audio_device・ltv_audio_format・ltv_import_item) は
 *   形を変えない。足すときは新しい構造体と関数を足す (docs/LTV_PLUGIN_API.md の「入り口と版」)
 */
#ifndef LTV_PLUGIN_H
#define LTV_PLUGIN_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define LTV_API_MAJOR 1
#define LTV_API_MINOR 8

#if defined(_WIN32)
#define LTV_EXPORT __declspec(dllexport)
#else
#define LTV_EXPORT __attribute__((visibility("default")))
#endif

/* 戻り値 */
#define LTV_OK 0
#define LTV_ERROR 1
#define LTV_CANCELLED 2

/* プラグインの種類 (拡張点) */
#define LTV_KIND_VIDEO_EFFECT 1 /* 映像のエフェクト */
#define LTV_KIND_AUDIO_OUTPUT 2 /* 音声の出力 */
#define LTV_KIND_POST_EXPORT 3  /* 書き出しのあと */
#define LTV_KIND_MEDIA_IMPORT 4 /* 素材の読み込み (1.3 から) */

/* 値の種類 */
#define LTV_PARAM_FLOAT 0  /* 小数 (min〜max) */
#define LTV_PARAM_INT 1    /* 整数 (min〜max) */
#define LTV_PARAM_BOOL 2   /* オン (1) / オフ (0) */
#define LTV_PARAM_CHOICE 3 /* 選択 (値は choices の番号) */
#define LTV_PARAM_TEXT 4   /* 文字 (ltv_value.text) */
#define LTV_PARAM_PATH 5   /* ファイルの場所 (ltv_value.text) */
#define LTV_PARAM_FOLDER 6 /* フォルダの場所 (ltv_value.text) */

/* ログの重さ */
#define LTV_LOG_INFO 0
#define LTV_LOG_WARNING 1
#define LTV_LOG_ERROR 2

/* 画素の形式 */
#define LTV_PIXEL_RGBA8 0   /* 1 画素 4 バイト、R G B A の順、ストレートアルファ (プリマルチプライドでない) */
#define LTV_PIXEL_RGBA32F 1 /* 1 画素 16 バイト (float x 4)、0〜1、ストレートアルファ */

/* 1.5 から: 画素の値の原色・伝達関数 (ltv_video_frame_info の primaries・transfer) */
#define LTV_PRIMARIES_BT709 0
#define LTV_PRIMARIES_BT2020 1
#define LTV_TRANSFER_SDR 0 /* SDR の曲線 (白 = 1.0) */
#define LTV_TRANSFER_PQ 1  /* SMPTE ST 2084 の信号 (1.0 = 10000 nits) */
#define LTV_TRANSFER_HLG 2 /* ARIB STD-B67 の信号 */
/* 1.5 から: 映像のエフェクトの色の扱い (ltv_video_effect の color_flags)。HDR の信号をそのまま受け取る。
   立てないプラグインには、HDR のタイムラインでも SDR (BT.709・sRGB の曲線・白 1.0) に直して渡し、結果を戻す */
#define LTV_COLOR_HDR_AWARE 1

/* ---------------------------------------------------------------- ホスト */

typedef struct ltv_host {
    uint32_t struct_size;
    uint32_t api_major;
    uint32_t api_minor;
    const char *app_name;    /* "LemonTea Video Tool" */
    const char *app_version; /* "1.0.0" など */
    /* ログを残す (ホストの標準エラーに出す)。どのスレッドから呼んでもよい */
    void (*log)(const struct ltv_host *host, int32_t level, const char *message);
    void *host_data;
    /* 1.2 から (struct_size で有無を確かめる)。自分でスレッドを作って並列に処理するプラグインのため:
       呼ばれたスレッド (render など) で thread_placement を呼ぶと、そのスレッドの CPU の載せ先を表す値 (0 = 指定なし) と、
       並列に処理するときのスレッドの数 (*thread_count。その載せ先の論理プロセッサの数) が返る。
       作ったスレッドの最初で enter_thread_placement(host, 返った値) を呼ぶと、そのスレッドを同じ載せ先に載せる。どちらもどのスレッドから呼んでもよい */
    uint64_t (*thread_placement)(const struct ltv_host *host, uint32_t *thread_count);
    void (*enter_thread_placement)(const struct ltv_host *host, uint64_t placement);
    /* 1.8 から (struct_size で有無を確かめる): 今の画面の言語 ("ja"・"en"・"zh-Hans"・"zh-Hant"・"ko"・"th"。あとの版で増えることがあるので、
       知らない言語には英語で返す)。エラー・進み具合の文、出力先・曲の名前などをその言語で返すために、文を作るたびに聞く
       (動いているあいだに変わることがある)。どのスレッドから呼んでもよい。返る文字列はずっと有効 */
    const char *(*language)(const struct ltv_host *host);
} ltv_host;

/* ---------------------------------------------------------------- 値 (設定) */

typedef struct ltv_param_desc {
    uint32_t struct_size;
    const char *id;   /* 保存に使う鍵 (英数字と _ . -) */
    const char *name; /* 画面に出す名前 */
    uint32_t type;    /* LTV_PARAM_* */
    double min_value;
    double max_value;
    double default_value;
    const char *const *choices; /* LTV_PARAM_CHOICE の選択肢の名前 */
    uint32_t choice_count;
    const char *default_text; /* TEXT / PATH / FOLDER の既定 (NULL 可) */
    const char *unit;         /* "dB" など (NULL 可) */
} ltv_param_desc;

typedef struct ltv_value {
    const char *id;
    double number;    /* FLOAT / INT / BOOL / CHOICE */
    const char *text; /* TEXT / PATH / FOLDER (ほかは NULL) */
} ltv_value;

typedef struct ltv_values {
    const ltv_value *items;
    uint32_t count;
} ltv_values;

/* ---------------------------------------------------------------- 映像のエフェクト */

typedef struct ltv_image {
    uint32_t width;
    uint32_t height;
    uint32_t stride; /* 1 行のバイト数 */
    uint32_t format; /* LTV_PIXEL_* */
    void *data;      /* 左上から */
} ltv_image;

typedef struct ltv_video_frame_info {
    uint32_t struct_size;
    double time;       /* クリップの素材の中の時刻 (秒。キーフレームの基準と同じ) */
    double frame_rate; /* タイムラインのフレームレート */
    uint32_t sequence_width;  /* タイムラインの解像度 (画像は縮小して渡すことがある) */
    uint32_t sequence_height;
    /* 1.1 から (struct_size で確かめる): 渡す画像の、素材の元の解像度に対する倍率 (画像の幅 / 素材の幅)。
       プレビューでは画面の大きさに縮めて渡すので 1 より小さい。画素の単位の値はこれを掛けて使う */
    double render_scale;
    /* 1.5 から: 渡す画素の値の原色 (LTV_PRIMARIES_*)・伝達関数 (LTV_TRANSFER_*)。HDR を理解しないプラグインには
       HDR のタイムラインでも SDR (BT.709・LTV_TRANSFER_SDR) に直して渡すので、いつも SDR になる */
    uint32_t primaries;
    uint32_t transfer;
    float sdr_white;  /* SDR の白 (203 nits) の信号の値 (SDR は 1、PQ は約 0.58、HLG は 0.75) */
    float peak_nits;  /* タイムラインの HDR のピークの明るさ (nits。SDR は 0) */
} ltv_video_frame_info;

typedef struct ltv_video_effect {
    uint32_t struct_size;
    uint32_t pixel_formats; /* 対応する形式のビット (1 << LTV_PIXEL_RGBA8 など)。両方なら float を渡す */
    /* インスタンスを作る (クリップのエフェクト 1 つに 1 つ)。失敗は NULL */
    void *(*create)(const ltv_host *host);
    void (*destroy)(void *instance);
    /* image をその場で書き換える。1 つのインスタンスを同時に 2 つのスレッドから呼ぶことはない */
    int32_t (*render)(void *instance, const ltv_video_frame_info *info, const ltv_values *params, ltv_image *image);
    /* 1.5 から: 色の扱い (LTV_COLOR_*。0 なら SDR に直して渡す) */
    uint32_t color_flags;
} ltv_video_effect;

/* ---------------------------------------------------------------- 音声の出力 */

typedef struct ltv_audio_device {
    char id[256];   /* 設定に保存する ID */
    char name[256]; /* 画面に出す名前 */
    uint32_t max_channels;
    uint32_t default_rate;
} ltv_audio_device;

typedef struct ltv_audio_format {
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t block_frames; /* 1 回のコールバックで求めるフレーム数の目安 (0 は任せる) */
} ltv_audio_format;

/* ホストの音をもらう: interleaved に frames x channels 個の float (-1〜1) を書いてもらう。
 * プラグインの出力のスレッドから呼ぶ。open から close までのあいだだけ呼んでよい */
typedef void (*ltv_audio_render_fn)(void *host_ctx, float *interleaved, uint32_t frames);

typedef struct ltv_audio_output {
    uint32_t struct_size;
    /* 出力先を out に最大 capacity 個書き、全部の数を返す */
    uint32_t (*list_devices)(const ltv_host *host, ltv_audio_device *out, uint32_t capacity);
    /* 開く。format は入りが望む形式、出るときに実際の形式を書く。失敗は NULL (error に理由) */
    void *(*open)(const ltv_host *host, const char *device_id, const ltv_values *params, ltv_audio_format *format,
                  ltv_audio_render_fn render, void *host_ctx, char *error, uint32_t error_size);
    /* 鳴らし始める */
    int32_t (*start)(void *stream);
    /* 止めて閉じる。戻ったあとは render を呼ばない */
    void (*close)(void *stream);
    /* 1.6 から (struct_size で確かめる): 出力の遅れ。render で渡した音が実際に耳に届くまでのフレーム数
       (format に書いたサンプリングレートで)。ホストは映像の表示をその分遅らせて音にそろえる。
       open から close までのあいだ、どのスレッドからも何度も呼ぶので、すぐ返すこと。NULL・0 は遅れなし */
    uint32_t (*latency)(void *stream);
    /* 1.6 から: 出力の方式の名前 ("WaveOut" など)。環境設定の「出力の方式」に、WASAPI の方式と並べてこの名前で出す。
       NULL・空ならプラグインの名前 */
    const char *output_name;
    /* 1.7 から: 再生の音量を出力の側で変える (gain は倍率 0〜1。1 = 等倍)。機器・OS の音量 (アプリごとの音量など) で
       変えられる出力が使う。LTV_OK を返したら、ホストはサンプルに音量を掛けずに渡す。
       NULL・LTV_OK 以外なら、ホストがサンプルに掛ける (1.6 までと同じ)。画面のスレッドから、音量が変わったときに呼ぶ */
    int32_t (*set_volume)(void *stream, float gain);
    /* 1.7 から: 出力の側の今の音量 (ほかのアプリ・機器の側で変えられたとき、ホストの音量のバーを合わせる)。
       LTV_OK なら *gain に書く。NULL なら聞かない。画面のスレッドから何度も呼ぶので、すぐ返すこと */
    int32_t (*get_volume)(void *stream, float *gain);
} ltv_audio_output;

/* ---------------------------------------------------------------- 書き出しのあと */

typedef struct ltv_export_info {
    uint32_t struct_size;
    const char *output_path;   /* 書き出したファイル */
    const char *ffmpeg_path;   /* ホストが使っている ffmpeg.exe (ない環境では NULL) */
    const char *project_path;  /* 保存していないプロジェクトは NULL */
    const char *timeline_name;
    double duration; /* 秒 */
    uint32_t width;
    uint32_t height;
    double frame_rate;
    uint32_t sample_rate;
    uint32_t channels;
} ltv_export_info;

typedef struct ltv_progress {
    uint32_t struct_size;
    void *ctx;
    /* 進み具合 (0〜1。分からなければ負) と、そのときの説明 (NULL 可) */
    void (*report)(void *ctx, double fraction, const char *message);
    /* 利用者が止めたら 1。長い処理はときどき確かめて、止めたら LTV_CANCELLED で戻る */
    int32_t (*cancelled)(void *ctx);
    /* 作ったファイルを知らせる (書き出しの結果の画面に並べる) */
    void (*add_output)(void *ctx, const char *path);
} ltv_progress;

typedef struct ltv_post_export {
    uint32_t struct_size;
    /* 書き出しが終わったあとに、ホストの作業用のスレッドから呼ぶ */
    int32_t (*run)(const ltv_host *host, const ltv_export_info *info, const ltv_values *params, const ltv_progress *progress,
                   char *error, uint32_t error_size);
} ltv_post_export;

/* ---------------------------------------------------------------- 素材の読み込み (1.3 から) */

/* add_file で使う流れ */
#define LTV_IMPORT_VIDEO 1u
#define LTV_IMPORT_AUDIO 2u

/* probe の答え (1.4 から 2・3) */
#define LTV_PROBE_NO 0       /* 読まない */
#define LTV_PROBE_YES 1      /* 読む */
#define LTV_PROBE_ASK 2      /* 読む。読み込むたびに、ファイルごとの値 (file_params)・曲 (list_items) を利用者に聞く */
#define LTV_PROBE_FALLBACK 3 /* 中身で見分けられない。FFmpeg で読めないときだけ、値を利用者に聞いて読む (ヘッダーのないデータなど) */

/* 曲の一覧の 1 つ (1.4 から。list_items) */
typedef struct ltv_import_item {
    char id[256];    /* convert に渡す ID (プロジェクトにも残す) */
    char name[256];  /* 画面の名前 (素材の名前にもなる) */
    double duration; /* 秒 (分からなければ負) */
    char note[256];  /* 補足 (元のファイルの名前など。空でよい) */
} ltv_import_item;

typedef struct ltv_import_source {
    uint32_t struct_size;
    const char *path;        /* 読み込むファイル */
    const char *work_dir;    /* 一時ファイルを置いてよいフォルダ (ホストが作り、変換のあとに消す) */
    const char *ffmpeg_path; /* ホストが使っている ffmpeg.exe (ない環境では NULL) */
    /* 1.4 から (struct_size で確かめる): ファイルごとの値 (file_params のすべて) と、変換する曲の ID (曲の一覧がなければ NULL) */
    const ltv_values *file_values;
    const char *item_id;
} ltv_import_source;

/* 変換の結果の渡し方。どれを組み合わせてもよい (映像・音声は 1 本ずつ)。どの関数も LTV_OK 以外を返したら変換を止めて戻る */
typedef struct ltv_import_sink {
    uint32_t struct_size;
    void *ctx;
    /* 解いた音声: audio_begin のあと audio_write を何度でも (frames x channels 個の float、-1〜1、インターリーブ) */
    int32_t (*audio_begin)(void *ctx, uint32_t sample_rate, uint32_t channels);
    int32_t (*audio_write)(void *ctx, const float *interleaved, uint32_t frames);
    /* 解いた映像: video_begin のあと video_write を 1 フレームずつ (LTV_PIXEL_RGBA8、大きさは video_begin のもの)。
       rate はフレームレート (分数)、sar は画素の縦横比 (分からなければ 1 / 1) */
    int32_t (*video_begin)(void *ctx, uint32_t width, uint32_t height, uint32_t rate_num, uint32_t rate_den, uint32_t sar_num, uint32_t sar_den);
    int32_t (*video_write)(void *ctx, const ltv_image *image);
    /* FFmpeg で読めるファイル (元のファイル、または work_dir に書いたもの) の映像・音声 (streams = LTV_IMPORT_*) をそのまま使う。
       offset はその流れを置く時刻 (秒。正なら遅らせる)。静止画は、解いて渡さずに PNG を 1 つだけ LTV_IMPORT_VIDEO で渡すと .png の中間ファイルになる */
    int32_t (*add_file)(void *ctx, const char *path, uint32_t streams, double offset);
} ltv_import_sink;

typedef struct ltv_media_import {
    uint32_t struct_size;
    /* 読む拡張子 (小文字、";" 区切り。例 "pss;wav")。"*" はすべてのファイル */
    const char *extensions;
    /* このプラグインで読むか: 1 = 読む、0 = 読まない (ホストのふつうの読み込みに任せる)。拡張子が合ったファイルを
       ホストが読み込むたびに呼ぶので、ファイルの頭を見るだけにして速く返す */
    int32_t (*probe)(const ltv_host *host, const char *path);
    /* 変換する。ホストの作業用のスレッドから呼ぶ */
    int32_t (*convert)(const ltv_host *host, const ltv_import_source *source, const ltv_values *params, const ltv_import_sink *sink,
                       const ltv_progress *progress, char *error, uint32_t error_size);
    /* 1.4 から (struct_size で確かめる): ファイルごとの値 (probe が ASK・FALLBACK のとき、読み込むたびに聞く)。NULL・0 個でよい */
    const ltv_param_desc *file_params;
    uint32_t file_param_count;
    /* 1.4 から: 1 つのファイルから何本も素材を作るときの曲の一覧。out に最大 capacity 個書き、全部の数を返す (ホストは capacity = 0 で
       数を聞いてから、もう一度呼ぶ)。曲の一覧のないファイルは 0。読めなければ 0 を返して error に理由。NULL なら曲の一覧はない。
       利用者が選んだ曲ごとに convert を呼ぶ (source->item_id) */
    uint32_t (*list_items)(const ltv_host *host, const char *path, const ltv_values *file_values, ltv_import_item *out, uint32_t capacity,
                           char *error, uint32_t error_size);
} ltv_media_import;

/* ---------------------------------------------------------------- プラグインの一覧 */

typedef struct ltv_plugin_desc {
    uint32_t struct_size;
    uint32_t kind;           /* LTV_KIND_* */
    const char *id;          /* 「作者.名前」のように重ならない ID */
    const char *name;
    const char *vendor;
    const char *version;
    const char *description; /* NULL 可 */
    const ltv_param_desc *params;
    uint32_t param_count;
    const void *api; /* kind に応じて ltv_video_effect / ltv_audio_output / ltv_post_export / ltv_media_import */
} ltv_plugin_desc;

typedef struct ltv_plugin_list {
    uint32_t struct_size;
    uint32_t api_major; /* LTV_API_MAJOR */
    uint32_t api_minor; /* LTV_API_MINOR */
    const ltv_plugin_desc *const *plugins;
    uint32_t count;
    /* 1.8 から: 記述の文 (プラグインの名前・説明、値の名前・選択肢・単位、出力の方式の名前) を書いた言語 ("ja"・"en" など。NULL 可) */
    const char *language;
    /* 1.8 から: 記述の文 text を言語 language に訳したもの (なければ NULL)。NULL なら訳さない。ホストは調べるときに、
       対応する言語ぶん聞いて覚えておき、画面の言語に合わせて出す (今の言語の訳がなければ英語の訳、それもなければ元の文)。
       返す文字列は DLL が読み込まれているあいだずっと有効にしておく。どのスレッドから呼んでもよいように作る */
    const char *(*translate)(const char *language, const char *text);
} ltv_plugin_list;

/* DLL が公開する唯一の関数。ホストの情報を受け取り、プラグインの一覧を返す (対応しないホストなら NULL) */
typedef const ltv_plugin_list *(*ltv_plugin_entry_fn)(const ltv_host *host);
LTV_EXPORT const ltv_plugin_list *ltv_plugin_entry(const ltv_host *host);

#ifdef __cplusplus
}
#endif

#endif /* LTV_PLUGIN_H */
