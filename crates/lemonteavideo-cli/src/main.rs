//! lemonteavideo-cli: ヘッドレス操作用 CLI（自動化・AI 操作・テストの入口）

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::{MulticamAudioMode, Rational, io};
use lemonteavideo_core::edition::LEGACY;
use lemonteavideo_media::proxy::{ProxyAudio, ProxyResolution, ProxySettings};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(name = "lemonteavideo-cli", version, about = "LemonTea Video Tool (動画編集ソフト) のコマンドライン版")]
struct Cli {
    /// 素材の読み込みのプラグイン（LTV）のファイル。探した結果（エディターの「プラグイン」）に加えて、調べずにこれを使う（何度でも指定できる）
    #[arg(long = "plugin", global = true)]
    plugins: Vec<PathBuf>,
    /// 素材の読み込みのプラグインの、ファイルごとの値（"id=値;id=値"。数でない値は文字の値）。省略した値は前に使った値（なければ既定）。
    /// 曲の一覧のあるファイルは、すべての曲を素材にする
    #[arg(long = "import-values", global = true)]
    import_values: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

/// 説明の中の、既定のものの印
fn usual(on: bool) -> &'static str {
    if on { "既定。" } else { "" }
}

/// プロキシで選べる解像度の一覧（「360 / 480 / 720」の形）
fn proxy_sizes(text: impl Fn(ProxyResolution) -> String) -> String {
    ProxyResolution::ALL.map(text).join(" / ")
}

/// プロジェクトを読む。素材の読み込みのプラグインで変換した素材の中間ファイルがなければ、元のファイルから作り直す
fn load_project(path: &Path) -> std::result::Result<(lemonteavideo_core::Project, io::LoadReport), io::LoadError> {
    let (mut p, r) = io::load(path)?;
    for n in lemonteavideo_plugin::import::restore_missing(&mut p, &lemonteavideo_media::ffmpeg_exe::find()) {
        eprintln!("{n}");
    }
    lemonteavideo_media::vr::read_marks(&mut p);
    Ok((p, r))
}

static IMPORT_VALUES: std::sync::OnceLock<Option<lemonteavideo_plugin::import::FileValues>> = std::sync::OnceLock::new();

/// "id=値;id=値" をファイルごとの値に（数は数、ほかは文字）
fn parse_import_values(s: &str) -> lemonteavideo_plugin::import::FileValues {
    let mut v = lemonteavideo_plugin::import::FileValues::default();
    for kv in s.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((k, x)) = kv.split_once('=') {
            match x.trim().parse::<f64>() {
                Ok(n) => v.params.insert(k.trim().to_string(), n),
                Err(_) => v.text.insert(k.trim().to_string(), x.trim().to_string()).map(|_| 0.0),
            };
        }
    }
    v
}

/// 素材のファイルを、素材として使うファイル（曲ごと）にする（素材の読み込みのプラグインで読む形式は中間ファイルに変換する）
fn prepare_media(files: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let ff = lemonteavideo_media::ffmpeg_exe::find();
    let values = IMPORT_VALUES.get().cloned().flatten();
    let mut out = Vec::new();
    for f in files {
        let d = lemonteavideo_plugin::import::prepare_with(f, &ff, &|p: &Path| lemonteavideo_media::probe::readable(p), values.as_ref(), &mut lemonteavideo_plugin::import::NoProgress).map_err(|e| anyhow::anyhow!(e))?;
        for e in &d.errors {
            eprintln!("読み込めなかった曲: {e}");
        }
        for p in d.files {
            if p != *f {
                eprintln!("{} → {} (素材の読み込みのプラグインで変換)", f.display(), p.display());
            }
            out.push(p);
        }
    }
    Ok(out)
}

#[derive(Subcommand)]
enum Cmd {
    /// メディア情報を JSON で表示
    Probe { files: Vec<PathBuf> },
    /// プロキシを作成（<フォルダ>/Proxies/<名前>_Proxy.mkv。以前の .mov・.mp4 があればそのまま使う。書けないフォルダなら、環境設定で決めたフォルダに作る）。
    /// 複数のファイルは、GPU に割り振って同時に作る（GPU 1 台につき 1 本、デコーダーを複数持つ GPU だけその数。NVENC・QSV・AMF）
    Proxy {
        files: Vec<PathBuf>,
        /// 使用する ffmpeg.exe（省略時: 環境変数 LEMONTEAVIDEO_FFMPEG → exe と同じフォルダ → PATH）
        #[arg(long)]
        ffmpeg: Option<PathBuf>,
        /// GPU を使わず CPU でエンコード
        #[arg(long)]
        cpu: bool,
        /// 既存のプロキシも作り直す（.mkv を作る。以前の .mov などは消さない）
        #[arg(long)]
        force: bool,
        #[arg(long, help = format!("解像度（{}。長辺 {}）。省略時は環境設定", proxy_sizes(|r| r.as_str().into()), proxy_sizes(|r| r.long_side().to_string())))]
        resolution: Option<String>,
        /// 音声（compressed / lossless）。省略時は環境設定
        #[arg(long)]
        audio: Option<String>,
        /// 使えるエンコーダーを表示するだけ
        #[arg(long)]
        list_encoders: bool,
    },
    /// 音声で同期オフセットを推定（先頭ファイルが基準）
    Sync {
        files: Vec<PathBuf>,
        /// プロキシがあってもプロキシではなく元素材の音声を使う
        #[arg(long)]
        original: bool,
    },
    /// 素材ファイルからマルチカメラのプロジェクトを作成（プローブ → プロキシ検出 → 自動同期）
    Multicam {
        files: Vec<PathBuf>,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value = "Multicam")]
        name: String,
        /// 自動同期しない（全オフセット 0）
        #[arg(long)]
        no_sync: bool,
        /// タイムラインでの音声の扱い（mixed は音声が有効なアングルを混ぜる。作成時に有効なのは最初の動画のアングルだけ）
        #[arg(long, value_enum, default_value_t = AudioModeArg::Mixed)]
        audio: AudioModeArg,
    },
    /// プロジェクトファイルを検証（読み込み・欠落メディア・バージョン）
    Validate { project: PathBuf },
    /// コマンド（JSON 配列または 1 行 1 コマンドの JSONL）をプロジェクトに適用して保存
    Apply {
        project: PathBuf,
        commands: PathBuf,
        /// 保存先（省略時は上書き）
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// タイムラインを動画ファイルに書き出す
    Export {
        project: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// タイムラインの ID（省略時は最初のタイムライン）
        #[arg(long)]
        timeline: Option<String>,
        /// master / legacy / web / draft / wav（音声のみの WAV。4 GB を超えるときは RF64）
        #[arg(long, default_value = "master")]
        preset: String,
        /// 透過 (何も置いていない所・半透明の所) の書き出し方 (preset master か --args のとき): black（既定。黒い背景に重ねる）/ inside（動画の中に入れる。prores-4444・prores-4444xq・ffv1 だけ）/ matte（黒い背景に白いシルエットの動画「名前.alpha.mov」を同時に書き出す。本体の色は、透過を掛ける前のまま）/ matte-on-black（同じく。本体は、黒い背景に重ねた絵）
        #[arg(long, default_value = "black")]
        alpha: String,
        #[arg(long, help = format!("master・legacy・web の形式。master: {master}prores-proxy / prores-lt / prores-422 / prores-hq / prores-4444 / prores-4444xq / ffv1（mkv に）。legacy: mp4（既定。H.264 + AAC、2K まで）/ vp8（WebM の VP8 + Vorbis、2K まで。CPU で作る）/ avi（MPEG-4 Part 2 + MP3、480・30 fps まで）/ mpg（MPEG-1 + MP2、240・30 fps まで）。web: webm（{av1}AV1 + Opus）/ vp8（{vp8}VP8 + Opus。CPU で作る）/ vp9（VP9 + Opus。AV1 を GPU で作れない古い PC 向け。Intel の GPU (QSV) で作り、作れなければ CPU で）/ vp9-cpu（VP9 を CPU だけで作る）", master = if LEGACY { "h264（既定）/ hevc / " } else { "hevc（既定）/ " }, av1 = usual(!LEGACY), vp8 = usual(LEGACY)))]
        format: Option<String>,
        /// プリセットの代わりに使うエンコーダー引数（例: "-c:v hevc_nvenc -cq 20 -c:a pcm_s24le"）
        #[arg(long, allow_hyphen_values = true)]
        args: Option<String>,
        /// NVENC 分割エンコード数 2〜4（-split_encode_mode）
        #[arg(long)]
        split: Option<u32>,
        /// 音声コーデックの上書き（例: pcm_s24le, pcm_f32le, aac）。省略時は legacy の mp4 なら CoreAudio AAC が使えれば aac_at（CoreAudio AAC 320kbps）、なければ aac（vp8 は libvorbis、avi は libmp3lame、mpg は mp2）
        #[arg(long)]
        audio_codec: Option<String>,
        /// 音声なし: 音声トラックを入れずに、映像だけを書き出す（音声だけの wav では使えない）
        #[arg(long)]
        no_audio: bool,
        /// マルチパス: 最初から最後まで 2 回通して、ビットレートをうまく割り振る（CPU で作る VP9・AV1・MPEG など、対応するエンコーダーだけ。時間は 2 倍近く掛かる）
        #[arg(long)]
        multipass: bool,
        /// 開始位置（秒）
        #[arg(long)]
        from: Option<f64>,
        /// 長さ（秒）
        #[arg(long)]
        duration: Option<f64>,
        /// 出力解像度: 8k / 4k / 2.5k / fhd / 720 / 480 / 360 / 240 / timeline、または WxH（例 3840x2160）。タイムラインより大きい解像度は断る。省略時はタイムライン設定（draft は 720。タイムラインが小さければタイムライン）
        #[arg(long)]
        size: Option<String>,
        /// 色差の間引き: 420 / 422 / 444。省略時はタイムライン設定（legacy は 420）
        #[arg(long)]
        chroma: Option<String>,
        /// ビット深度: 8 / 10。省略時はタイムライン設定（legacy は 8）
        #[arg(long)]
        bit_depth: Option<u32>,
        /// フレームレート: 30 / 30000/1001 / 29.97 など。省略時はタイムライン設定。タイムラインより高い値は指定できない
        #[arg(long)]
        fps: Option<String>,
        /// 元素材ではなくプロキシから書き出す（下書き・テスト用）
        #[arg(long)]
        proxy: bool,
        /// 動画の素材を何で読むか: auto（既定。GPU のメモリ (VRAM) の空きで素材ごとに GPU と CPU に振り分ける。空きが分からなければ CPU）/ cpu / gpu
        #[arg(long, default_value = "auto")]
        decode: String,
        /// チャプター（マーカー）を動画に埋め込まない
        #[arg(long)]
        no_chapters: bool,
        /// GPU で合成しない（CPU で合成する）。既定は GPU（使えないときは CPU）
        #[arg(long)]
        cpu_compose: bool,
        #[arg(long)]
        ffmpeg: Option<PathBuf>,
    },
    /// タイムラインかアニメーションを、ブラウザーで見られるページのフォルダ (index.html) に書き出す
    Html {
        project: PathBuf,
        /// 出すフォルダ（なければ作る）。空のフォルダか、前に書き出したフォルダだけ
        #[arg(short, long)]
        output: PathBuf,
        /// タイムラインの ID（省略時は最初のタイムライン）
        #[arg(long)]
        timeline: Option<String>,
        /// アニメーションの ID（アニメーションを 1 つ書き出すとき）
        #[arg(long, conflicts_with = "timeline")]
        animation: Option<String>,
        /// この書き出しだけで変える設定（JSON。例: {"sound":"lossless","video":"vp9","image_cap":0}）。省いた項目はプロジェクトの設定のまま。
        /// limit_fps / repeat / paper / around / empty / image_cap / images / video / video_cap / videos / opus_kbps / sound / sounds
        #[arg(long)]
        settings: Option<String>,
        /// 前に書き出したページを置き換える
        #[arg(long)]
        overwrite: bool,
        /// 元素材ではなくプロキシから書き出す（下書き・テスト用）
        #[arg(long)]
        proxy: bool,
        /// GPU で合成しない（CPU で合成する）。既定は GPU（使えないときは CPU）
        #[arg(long)]
        cpu_compose: bool,
        #[arg(long)]
        ffmpeg: Option<PathBuf>,
    },
    /// エンコードプリセットの一覧
    Presets,
    /// タイルで符号化した 1 本の HEVC（16K を 2x2 のタイル・MCTS で符号化したものなど）を、タイルごとの映像トラックの MKV に
    /// 切り出す（デコードし直さない。タイルごとに別の NVDEC で読めるようになる。このアプリでは 1 本の映像として読める）
    SplitTiles {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// タイルの境目をまたぐループフィルタがあっても切り出す（境目の絵が変わる。確かめ用）
        #[arg(long)]
        force: bool,
    },
    /// タイルごとに別に符号化した HEVC（NVENC で 8K 以下のタイルごとに符号化したものなど。同じ設定で、タイル・WPP なし）を、
    /// デコードし直さずに 1 本のタイル付きの HEVC（16K など。ほかのソフトでも 1 枚の絵として読める）につなぐ
    MergeTiles {
        /// タイルのファイル（行の順。左上から右へ）か、タイルの映像トラックを持つ 1 つのファイル（タイルに分けた書き出し）
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// 出力（.mkv・.mp4 など。.hevc なら Annex B のまま）
        #[arg(short, long)]
        output: PathBuf,
        /// タイルの並び（列x行。例: 2x2）。省略するとタイルの数が平方数なら正方形
        #[arg(long)]
        grid: Option<String>,
    },
    /// キーフレーム位置を表示（コンテナのインデックスから読む）
    Keyframes {
        file: PathBuf,
        /// 指定時刻以前の最も近いキーフレームを表示
        #[arg(long)]
        at: Vec<String>,
    },
    /// 無劣化カット（-c copy）。開始位置はキーフレームに丸められる
    Cut {
        input: PathBuf,
        /// 範囲 "開始-終了"（秒 または h:mm:ss）。複数指定可
        #[arg(long = "range", required = true)]
        ranges: Vec<String>,
        #[arg(short, long)]
        output: PathBuf,
        /// 複数範囲を 1 ファイルに結合する（省略時は区間ごとに別ファイル）
        #[arg(long)]
        merge: bool,
        /// VR の動画のメタデータ: 180_lr (180 度 立体 (左右))・180・360・360_tb (立体 (上下))・360_lr・flat (外す)。省略時は元のまま
        #[arg(long)]
        vr: Option<String>,
        #[arg(long)]
        ffmpeg: Option<PathBuf>,
    },
    /// マーカーからチャプターを書き出す
    Chapters {
        project: PathBuf,
        /// タイムラインかグループの ID
        #[arg(long)]
        timeline: String,
        #[arg(long, value_enum, default_value_t = ChapterFormat::Description)]
        format: ChapterFormat,
    },
    /// 文字起こし（whisper.cpp）。素材ファイルを直接、またはプロジェクト内の素材・アングルを指定
    ///
    /// 例: transcribe 動画.mov --from 1:00:00 --to 1:05:00 -o out.srt
    ///     transcribe proj.ltvproj --angle a5 --from 0 --to 600   （結果をプロジェクトに保存）
    Transcribe {
        /// 素材ファイル、または .ltvproj
        input: PathBuf,
        /// プロジェクト内の素材 ID（範囲は素材内の時刻）
        #[arg(long)]
        media: Option<String>,
        /// マルチカメラのアングル ID（範囲はマルチカメラ内の時刻）
        #[arg(long)]
        angle: Option<String>,
        /// 開始（秒 または h:mm:ss）。省略時は先頭
        #[arg(long)]
        from: Option<String>,
        /// 終了。省略時は末尾
        #[arg(long)]
        to: Option<String>,
        /// 言語（ja / en / auto など）
        #[arg(long, default_value = "ja")]
        lang: String,
        /// 音声ストリーム番号（ffprobe のストリーム番号。省略時は、--angle ならアングルの音声ストリーム、それ以外は既定の音声）
        #[arg(long)]
        stream: Option<usize>,
        /// Whisper のモデル（ggml 形式）。省略時は models/ から探す
        #[arg(long)]
        model: Option<PathBuf>,
        /// 固有名詞などのヒント（出演者名・ワールド名など）
        #[arg(long)]
        prompt: Option<String>,
        /// ビームサーチ幅（0 = 貪欲法。5 程度で精度が上がり遅くなる）
        #[arg(long, default_value_t = 0)]
        beam: i32,
        /// 音声区間検出のしきい値（0〜1。低いほど歌や小声も拾う。0 で無効）
        #[arg(long, default_value_t = 0.5)]
        vad: f32,
        /// GPU を使わない
        #[arg(long)]
        cpu: bool,
        /// 元素材から読む（省略時は、プロキシがあればプロキシから。音声を --stream で指定するときは、同じ並びの音声があるプロキシだけ）
        #[arg(long)]
        original: bool,
        /// 出力（.srt / .vtt / .txt / .json）。素材ファイルを直接指定したときに使用
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// 作者と関わりのあるコミュニティのリンク（起動時の選択画面の最上部と同じ）。`--text` は「表示名: URL」を 1 行ずつ
    About {
        #[arg(long)]
        text: bool,
    },
    /// 文字起こしモデルの状態を表示し、`--download` で足りないものを取得する（約 1.6GB）
    Models {
        #[arg(long)]
        download: bool,
    },
    /// タイムラインの文字起こしを字幕として書き出す
    Subtitles {
        project: PathBuf,
        /// タイムラインかグループの ID
        #[arg(long)]
        timeline: String,
        #[arg(long, value_enum, default_value_t = SubFormat::Srt)]
        format: SubFormat,
        /// 使う文字起こし ID（カンマ区切り。省略時はすべて）
        #[arg(long)]
        transcripts: Option<String>,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum SubFormat {
    Srt,
    Vtt,
    Text,
    Json,
}

#[derive(Clone, Copy, ValueEnum)]
enum ChapterFormat {
    /// 概要欄形式（0:00 タイトル）
    #[value(alias = "youtube")]
    Description,
    Ffmetadata,
    /// Matroska チャプター XML
    #[value(alias = "xml")]
    MatroskaXml,
    /// マーカーのテキスト（すべてのマーカー）
    Text,
    /// マーカーの CSV（すべてのマーカー）
    Csv,
}

#[derive(Clone, Copy, ValueEnum)]
enum AudioModeArg {
    Mixed,
    FollowVideo,
    None,
}

fn main() -> Result<()> {
    // 受け取ったプロジェクトのフォルダに仕込まれた DLL を読まない (どの DLL を読むよりも先に)
    lemonteavideo_media::dll_search::guard();
    // 落ちたとき・パニックしたときにクラッシュレポートを書く
    lemonteavideo_media::crash::install("コマンドライン版");
    lemonteavideo_media::proxy::load_spare_dir();
    let cli = Cli::parse();
    for p in &cli.plugins {
        lemonteavideo_plugin::registry::register_file(p).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
    }
    let _ = IMPORT_VALUES.set(cli.import_values.as_deref().map(parse_import_values));
    match cli.cmd {
        Cmd::Probe { files } => {
            for f in prepare_media(&files)? {
                let info = lemonteavideo_media::probe::probe(&f).with_context(|| f.display().to_string())?;
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "path": f, "info": info }))?);
            }
        }
        Cmd::Proxy { files, ffmpeg, cpu, force, resolution, audio, list_encoders } => {
            let ff = find_ffmpeg(ffmpeg)?;
            if cpu {
                // SAFETY: スレッドを作る前に設定する
                unsafe { std::env::set_var("LEMONTEAVIDEO_PROXY_ENCODER", "cpu") };
            }
            let mut settings = ProxySettings::load();
            if let Some(r) = resolution {
                settings.resolution = ProxyResolution::ALL.into_iter().find(|x| x.as_str() == r).with_context(|| format!("解像度は {}: {r}", proxy_sizes(|x| x.as_str().into())))?;
            }
            if let Some(a) = audio {
                settings.audio = ProxyAudio::ALL.into_iter().find(|x| x.as_str() == a).with_context(|| format!("音声は compressed / lossless: {a}"))?;
            }
            if list_encoders {
                for s in lemonteavideo_media::proxy::encoder_slots(&ff) {
                    println!("{}", s.label());
                }
                return Ok(());
            }
            make_proxies(&ff, &files, &settings, force)?;
        }
        Cmd::Sync { files, original } => {
            if files.len() < 2 {
                bail!("2 ファイル以上を指定してください");
            }
            let srcs: Vec<PathBuf> = files.iter().map(|f| if original { f.clone() } else { prefer_proxy(f) }).collect();
            let t0 = std::time::Instant::now();
            let res = lemonteavideo_media::autosync::sync_files(&srcs, 0)?;
            for (f, r) in files.iter().zip(&res) {
                // 音声が複数あるファイルは、同期に使った音声 (基準の音声番号 → このファイルの音声番号。1 から)
                let audio = if r.audio > 0 || r.reference_audio > 0 { format!("  音声 {}→{}", r.reference_audio + 1, r.audio + 1) } else { String::new() };
                println!(
                    "{:>10.4} s  confidence {:.2}{}{}  {}",
                    r.offset_secs,
                    r.confidence,
                    if r.refined { "" } else { " (粗推定のみ)" },
                    audio,
                    f.display()
                );
            }
            eprintln!("({:.1} 秒)", t0.elapsed().as_secs_f64());
        }
        Cmd::Multicam { files, output, name, no_sync, audio } => {
            multicam(&prepare_media(&files)?, &output, &name, no_sync, audio)?;
        }
        Cmd::Validate { project } => {
            let (p, r) = load_project(&project)?;
            println!("schema_version: {} (このアプリ: {})", r.original_version, lemonteavideo_core::SCHEMA_VERSION);
            if r.migrated {
                println!("※ 古い形式から変換して読み込みました");
            }
            if r.newer_than_app {
                println!("※ このアプリより新しい版で保存されています");
            }
            for n in &r.kept_unknown {
                println!("※ このアプリが知らない値 (保存すると残ります): {n}");
            }
            println!("media: {}, timelines: {}", p.media.len(), p.sequences.len());
            let missing = io::missing_media(&p);
            for m in &missing {
                println!("欠落: {} {}", m.id, m.path);
            }
            for s in &p.sequences {
                println!("  {} {:?} \"{}\" 長さ {}", s.id, s.kind, s.name, lemonteavideo_core::time::format_hms_millis(p.sequence_duration(s)));
            }
            if !missing.is_empty() {
                std::process::exit(2);
            }
        }
        Cmd::Apply { project, commands, output } => {
            let p = load_for_save(&project, output.as_deref())?;
            let text = std::fs::read_to_string(&commands)?;
            let cmds: Vec<Command> = if text.trim_start().starts_with('[') {
                serde_json::from_str(&text)?
            } else {
                text.lines().filter(|l| !l.trim().is_empty()).map(serde_json::from_str).collect::<Result<_, _>>()?
            };
            let mut ed = Editor::new(p);
            for (i, c) in cmds.into_iter().enumerate() {
                let o = ed.apply(with_info(c)).map_err(|e| anyhow::anyhow!("コマンド {}: {e}", i + 1))?;
                println!("{}", serde_json::to_string(&o)?);
            }
            let out = output.unwrap_or(project);
            io::save(&mut ed.project, &out)?;
            eprintln!("保存しました: {}", out.display());
        }
        Cmd::SplitTiles { input, output, force } => {
            let mut last = -1i64;
            let r = lemonteavideo_media::hevc_tiles::split_file_ex(&input, &output, force, &mut |p| {
                let pc = (p * 100.0) as i64;
                if pc / 10 != last / 10 {
                    last = pc;
                    eprint!("\r切り出し {pc}%   ");
                }
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            eprintln!();
            println!("{}x{} のタイル (全体 {}x{})、{} フレームを切り出しました: {}", r.cols, r.rows, r.width, r.height, r.frames, output.display());
            if r.multi_tile_slices > 0 {
                println!("注意: タイルを何枚も含むスライスが {} 個ありました (タイルごとにスライスを分けて符号化すると規格どおりになります)", r.multi_tile_slices);
            }
            for w in r.check.warnings.iter().chain(&r.check.problems) {
                println!("注意: {w}");
            }
        }
        Cmd::MergeTiles { inputs, output, grid } => {
            let grid = match grid {
                Some(g) => {
                    let (c, r) = g.split_once('x').context("--grid は 2x2 の形式で指定してください")?;
                    Some((c.trim().parse::<u32>()?, r.trim().parse::<u32>()?))
                }
                None => None,
            };
            let mut last = -1i64;
            let r = lemonteavideo_media::hevc_tiles::merge_file(&inputs, grid, &output, &mut |p| {
                let pc = (p * 100.0) as i64;
                if pc / 10 != last / 10 {
                    last = pc;
                    eprint!("\rつなぎ {pc}%   ");
                }
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            eprintln!();
            println!("{}x{} のタイルを 1 本 ({}x{})、{} フレームにつなぎました: {}", r.cols, r.rows, r.width, r.height, r.frames, output.display());
            for w in &r.warnings {
                println!("注意: {w}");
            }
        }
        Cmd::Keyframes { file, at } => {
            let t0 = std::time::Instant::now();
            let k = lemonteavideo_media::cut::keyframes(&file)?;
            println!("キーフレーム {} 個 ({:.2} 秒で取得)", k.len(), t0.elapsed().as_secs_f64());
            if k.len() >= 2 {
                let gaps: Vec<f64> = k.windows(2).map(|w| w[1] - w[0]).collect();
                let avg = gaps.iter().sum::<f64>() / gaps.len() as f64;
                let max = gaps.iter().cloned().fold(0.0, f64::max);
                println!("間隔: 平均 {avg:.3} 秒 / 最大 {max:.3} 秒");
                println!("先頭: {:?}", &k[..k.len().min(8)]);
            }
            for a in at {
                let t = lemonteavideo_media::cut::parse_time(&a).context("時刻の形式が不正です")?;
                println!("{a} → {:.6}", lemonteavideo_media::cut::keyframe_at_or_before(&k, t));
            }
        }
        Cmd::Cut { input, ranges, output, merge, vr, ffmpeg } => {
            use lemonteavideo_media::cut;
            let ff = find_ffmpeg(ffmpeg)?;
            let segs: Vec<cut::Segment> =
                ranges.iter().map(|r| cut::parse_range(r).with_context(|| format!("範囲の形式が不正です: {r}"))).collect::<Result<_>>()?;
            let kfs = cut::keyframes(&input).unwrap_or_default();
            let run = |args: Vec<String>| -> Result<()> {
                // 素材を途中で読めなくなっても ffmpeg.exe は成功で終わるので、画面と同じ確かめをする
                let never = std::sync::atomic::AtomicBool::new(false);
                lemonteavideo_media::proxy::run(&ff, &args, 0.0, &never, &mut |_| {}).map_err(|e| anyhow::anyhow!(e))
            };
            let go = std::sync::atomic::AtomicBool::new(false);
            let vr = vr.map(|v| lemonteavideo_core::vr::Vr::from_id(&v).with_context(|| format!("VR の種類が不正です: {v} (180_lr・180・360・360_tb・360_lr・flat)"))).transpose()?;
            if let Some(e) = output.extension().map(|e| e.to_string_lossy()).filter(|e| vr.is_some_and(|v| v.is_vr()) && !lemonteavideo_media::vr::can_hold(e)) {
                bail!("{e} には VR のメタデータを付けられません (mp4・mov・mkv・webm だけ)");
            }
            // --vr がなければ、元の映像のメタデータを残す (ffmpeg.exe で写すと消えるので、付け直す)
            let kept = || {
                let videos: Vec<usize> = cut::streams(&input).ok()?.iter().filter(|s| s.kind == cut::StreamKind::Video).map(|s| s.index).collect();
                lemonteavideo_media::vr::of(&input, &videos).filter(|v| v.is_vr())
            };
            let mark = vr.or_else(kept).filter(|_| output.extension().is_some_and(|e| lemonteavideo_media::vr::can_hold(&e.to_string_lossy())));
            // 残すストリーム: 全部 (どの入れ物にも書けないデータは除く)
            let maps: Vec<usize> = cut::streams(&input)?.iter().filter(|s| s.kind != cut::StreamKind::Data || s.codec != "none").map(|s| s.index).collect();
            let single = segs.len() == 1;
            // 実際に書く全部の出力 (区間ごとの _part001 なども) を、元のファイルと比べる。同じだと、読む前に元の動画が消える
            let outputs: Vec<PathBuf> = if single || merge { vec![output.clone()] } else { (0..segs.len()).map(|i| cut::part_path(&output, i)).collect() };
            if let Some(o) = std::iter::once(&output).chain(&outputs).find(|o| cut::same_file(&input, o)) {
                bail!("出力が元のファイルと同じです: {}", o.display());
            }
            // 開始は、その前のキーフレームに (一覧のない形式では、ファイルを読んで探す)
            let starts: Vec<f64> = segs.iter().map(|s| cut::real_start(&input, &kfs, s.start)).collect();
            for (i, (s, &real)) in segs.iter().zip(&starts).enumerate() {
                if (real - s.start).abs() > 1e-3 {
                    eprintln!("区間 {}: 開始 {:.3} → キーフレーム {:.3} から ({:.3} 秒早まります)", i + 1, s.start, real, s.start - real);
                }
            }
            let pieces: Vec<Vec<cut::CutInput>> = segs.iter().zip(&starts).map(|(s, &start)| vec![cut::CutInput { path: input.clone(), start, end: s.end, maps: maps.clone() }]).collect();
            let list: Vec<&[cut::CutInput]> = pieces.iter().map(Vec::as_slice).collect();
            let merge = merge && !single;
            // 元から 1 回で書けない形式なら、区間ごとに切り出す (結合するなら、それをつなぐ)
            // 別の名前で書いて、できてから置き換える (失敗しても、前からあったファイルは残る)
            let put = |out: &std::path::Path, make: &dyn Fn(&std::path::Path) -> Result<()>| -> Result<()> {
                let w = cut::WorkDir::beside(out)?;
                let tmp = w.file(&format!("new.{}", out.extension().unwrap_or_default().to_string_lossy()));
                make(&tmp)?;
                std::fs::rename(&tmp, out).with_context(|| format!("{} に置き換えられません", out.display()))
            };
            if merge && cut::joins_at_once(&list, &output) {
                put(&output, &|tmp| Ok(cut::join_at_once(&list, tmp, vr, &go, &mut |_| {})?))?;
                println!("結合: {}", output.display());
                return Ok(());
            }
            // 結合するときの途中のファイルは専用のフォルダに置く (前に作った _part001 などを上書き・削除しない)
            let work = merge.then(|| cut::WorkDir::beside(&output)).transpose().context("途中のファイルを置くフォルダを作れません")?;
            let ext = output.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "mov".into());
            let mut parts = Vec::new();
            for (i, part) in pieces.iter().enumerate() {
                let out = match &work {
                    _ if single => output.clone(),
                    Some(w) => w.file(&format!("part{:03}.{ext}", i + 1)),
                    None => cut::part_path(&output, i),
                };
                put(&out, &|tmp| {
                    if !merge && cut::joins_at_once(&[part], tmp) {
                        cut::join_at_once(&[part], tmp, vr, &go, &mut |_| {})?;
                    } else if cut::in_app(part, tmp) {
                        cut::copy_segment(part, tmp, vr, &go, &mut |_| {})?;
                    } else {
                        if let Some(why) = cut::refuse(part) {
                            bail!("{why}");
                        }
                        run(cut::multi_segment_args(part, tmp))?;
                        mark.map_or(Ok(()), |v| lemonteavideo_media::vr::set(tmp, v, &go))?;
                    }
                    Ok(())
                })?;
                if work.is_none() {
                    println!("作成: {}", out.display());
                }
                parts.push(out);
            }
            if let Some(w) = &work {
                put(&output, &|tmp| {
                    if cut::join_in_app(&parts, tmp) {
                        cut::join_files(&parts, tmp, vr, &go, &mut |_| {})?;
                    } else {
                        let list = w.file("concat.txt");
                        std::fs::write(&list, cut::concat_list(&parts))?;
                        run(cut::concat_args(&list, tmp))?;
                        mark.map_or(Ok(()), |v| lemonteavideo_media::vr::set(tmp, v, &go))?;
                    }
                    Ok(())
                })?;
                println!("結合: {}", output.display());
            }
        }
        Cmd::Presets => {
            for p in lemonteavideo_render::presets::PRESETS {
                println!("{:<8} .{:<5} {}\n         {}", p.id, p.extension, p.description, p.args.join(" "));
                // 種類を選べるもの (legacy の VP8・AVI・MPG)
                for c in lemonteavideo_render::presets::combos(p) {
                    let v = lemonteavideo_render::presets::variant(p, *c);
                    if !std::ptr::eq(v, p) {
                        println!("  --format {:<4} {}\n         {}", c.id(), c.label(), v.args.join(" "));
                    }
                }
            }
        }
        Cmd::Export { project, output, timeline, preset, alpha, format, args, split, audio_codec, no_audio, multipass, from, duration, size, chroma, bit_depth, fps, proxy, decode, no_chapters, cpu_compose, ffmpeg } => {
            let decode = lemonteavideo_media::vram::DecodeMode::parse(&decode).with_context(|| format!("--decode は auto / cpu / gpu のどれかです: {decode}"))?;
            let bit_depth = match bit_depth {
                None => None,
                Some(b) => Some(lemonteavideo_core::BitDepth::from_bits(b).with_context(|| format!("--bit-depth は 8 / 10 のどちらかです: {b}"))?),
            };
            let chroma = match chroma.as_deref() {
                None => None,
                Some("420") => Some(lemonteavideo_core::Chroma::Yuv420),
                Some("422") => Some(lemonteavideo_core::Chroma::Yuv422),
                Some("444") => Some(lemonteavideo_core::Chroma::Yuv444),
                Some(x) => bail!("--chroma は 420 / 422 / 444 のどれかです: {x}"),
            };
            let (p, _) = load_project(&project)?;
            let sequence = match timeline {
                Some(s) => s,
                None => p
                    .sequences
                    .iter()
                    .find(|s| s.kind == lemonteavideo_core::SequenceKind::Timeline)
                    .context("タイムラインがありません")?
                    .id
                    .clone(),
            };
            use lemonteavideo_render::{finish, presets};
            let alpha = lemonteavideo_media::master::Alpha::by_id(&alpha).map_err(|e| anyhow::anyhow!("--alpha: {e}"))?;
            if alpha != Default::default() && args.is_none() && preset != "master" {
                bail!("--alpha は --preset master か --args と一緒に使います");
            }
            // プリセットと形式 (エンコーダーを自分で指定したとき (--args) は使わない)
            let pr = match (&args, &format) {
                (Some(_), Some(_)) => bail!("--format は --args と一緒には使えません"),
                (Some(_), None) => None,
                // master の種類 (H.265・ProRes・FFV1) は、引数を作ったあとで替える
                (None, Some(_)) if preset == "master" => presets::find("master"),
                (None, f) => {
                    let p = presets::find(&preset).with_context(|| format!("プリセット {preset} がありません (presets で一覧)"))?;
                    Some(f.as_ref().map_or(Ok(presets::usual(p)), |f| presets::variant_by_name(p, f)).map_err(|e| anyhow::anyhow!("--format: {e}"))?)
                }
            };
            let encoder_args = match (&args, pr) {
                (Some(a), _) => presets::split_args(a),
                (None, None) => unreachable!("上で決めた"),
                (None, Some(pr)) => match audio_codec.as_deref() {
                    Some(ac) => presets::build(pr, split, Some(ac)),
                    // 音声の指定がなければ、動画編集の書き出しと同じ既定（legacy は CoreAudio AAC が使えればそちら）
                    None => {
                        let opts = presets::audio_options(pr);
                        let (_, ac, extra) = opts[0];
                        presets::build_with(pr, presets::Backend::Nvenc, split, Some(ac), extra)
                    }
                },
            };
            let encoder_args = match &format {
                Some(f) if preset == "master" => lemonteavideo_media::master::Master::by_id(f).map_err(|e| anyhow::anyhow!("--format: {e}"))?.apply(&encoder_args, alpha == lemonteavideo_media::master::Alpha::Inside),
                _ => encoder_args,
            };
            // 大きさ: 呼び名（4k・720 など）とプリセットの既定は、その枠にタイムラインの縦横比で収めた大きさ（GUI の書き出しと同じ）。
            // プリセットの既定 (draft は 720、legacy は 2K) は、エンコーダーを自分で指定したとき (--args) は、上限のないものだけ
            let seq_size = p.sequence(&sequence).map(|s| (s.settings.width, s.settings.height)).unwrap_or((1920, 1080));
            let of = pr.or_else(|| presets::find(&preset).filter(|p| p.max_size.is_none()));
            let size = presets::parse_size(of, size.as_deref(), seq_size).map_err(|e| anyhow::anyhow!("--size: {e}"))?;
            let range = match (from, duration) {
                (None, None) => None,
                (f, d) => {
                    let f = f.unwrap_or(0.0);
                    Some((f, d.map(|d| f + d).unwrap_or(f64::MAX)))
                }
            };
            {
                let (w, h) = size.unwrap_or(seq_size);
                // エンコーダーを自分で指定したとき (--args): H.264 の NVENC は幅 4096 までしか扱えない
                if (w > 4096 || h > 4096) && encoder_args.iter().any(|a| a.contains("h264_nvenc")) {
                    bail!("H.264 ({}) は 4096 px を超える解像度に対応していません。8K は master ({}) か web (AV1) で書き出してください", if LEGACY { "OpenH264" } else { "NVENC" }, if LEGACY { "ProRes・FFV1" } else { "HEVC" });
                }
            }
            // フレームレート (タイムラインより高い値は断る)
            let seq_fps = p.sequence(&sequence).map(|s| s.settings.frame_rate).context("タイムラインがありません")?;
            let frame_rate = fps.as_deref().map_or(Ok(None), |f| lemonteavideo_render::parse_out_frame_rate(f, seq_fps));
            let frame_rate = frame_rate.and_then(|r| finish::limit_rate(pr, r, seq_fps)).map_err(|e| anyhow::anyhow!("--fps: {e}"))?;
            let (chroma, bit_depth) = finish::default_color(pr, chroma, bit_depth);
            // 音声だけの書き出し（wav）は合成しないので、GPU の装置を作らない
            let audio_only = lemonteavideo_render::presets::args_audio_only(&encoder_args);
            let mut encoder_args = encoder_args;
            if no_audio {
                if audio_only {
                    bail!("--no-audio は音声だけの書き出し (wav) では使えません");
                }
                lemonteavideo_render::presets::drop_audio(&mut encoder_args);
            }
            if multipass {
                if let Some(why) = lemonteavideo_media::passes::fit(&encoder_args).why_not() {
                    bail!("--multipass: {why}");
                }
                lemonteavideo_media::passes::add(&mut encoder_args);
            }
            let gpu = if cpu_compose || audio_only {
                None
            } else {
                match lemonteavideo_render::gpu::Gpu::headless() {
                    Ok(g) => Some(g),
                    Err(e) => {
                        eprintln!("GPU が使えないので CPU で合成します: {e:#}");
                        None
                    }
                }
            };
            let spec = lemonteavideo_render::ExportSpec { timeline_id: sequence, output: output.clone(), ffmpeg: find_ffmpeg(ffmpeg)?, encoder_args, range, size, use_proxy: proxy, decode, cancel: None, chroma, bit_depth, chapters: !no_chapters, gpu, frame_rate, sdr: pr.is_some_and(|p| p.id == "legacy"), alpha };
            let t0 = std::time::Instant::now();
            let report = lemonteavideo_render::export(&p, &spec, |pr| {
                let fps = if pr.elapsed > 0.0 { pr.frame as f64 / pr.elapsed } else { 0.0 };
                eprint!("\r{} {}/{} フレーム ({:.1}%) {:.1} fps   ", pr.phase, pr.frame, pr.total_frames, pr.frame as f64 / pr.total_frames.max(1) as f64 * 100.0, fps);
            })?;
            eprintln!();
            if report.audio_only {
                println!("{}", report.summary(&output, t0.elapsed().as_secs_f64()));
                return Ok(());
            }
            println!("合成: {}", report.compositor);
            if let Some(m) = &report.matte {
                println!("アルファマット: {}", m.display());
            }
            if let Some(n) = &report.encoder_note {
                println!("{n}");
            }
            if let Some(d) = &report.decode {
                println!("{d}");
            }
            for w in &report.warnings {
                println!("注意: {w}");
            }
            println!("合成したフレーム {} / そのまま使ったフレーム {}", report.composed_frames, report.fast_frames);
            if std::env::var_os("LEMONTEAVIDEO_PROFILE").is_some() {
                if report.gpu {
                    println!("計測: デコードと送る {:.1}s 合成 (デコードを含む) {:.1}s GPU の完了待ち {:.1}s 読み戻し {:.1}s", report.prof[0], report.prof[1], report.prof[2], report.prof[3]);
                } else {
                    println!("計測: デコード {:.1}s 描画 {:.1}s 合成 {:.1}s 色変換 {:.1}s", report.prof[0], report.prof[1], report.prof[2], report.prof[3]);
                }
            }
            println!("書き出しました: {} ({:.1} 秒)", output.display(), t0.elapsed().as_secs_f64());
        }
        Cmd::Html { project, output, timeline, animation, settings, overwrite, proxy, cpu_compose, ffmpeg } => {
            use lemonteavideo_render::html::{HtmlSpec, HtmlTarget, export_html, is_ours, merge_settings};
            let (p, _) = load_project(&project)?;
            let target = match (animation, timeline) {
                (Some(id), _) => {
                    p.animation(&id).with_context(|| format!("アニメーション {id} がありません"))?;
                    HtmlTarget::Animation(id)
                }
                (None, Some(id)) => HtmlTarget::Timeline(id),
                (None, None) => HtmlTarget::Timeline(p.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Timeline).map(|s| s.id.clone()).context("タイムラインがありません")?),
            };
            if is_ours(&output) && !overwrite {
                bail!("{} には、前に書き出したページがあります。置き換えるなら --overwrite を付けてください", output.display());
            }
            let base = p.html.as_deref().cloned().unwrap_or_else(lemonteavideo_core::html::HtmlSettings::fresh);
            let set = match settings {
                Some(s) => merge_settings(&p, &base, &serde_json::from_str(&s).context("--settings の JSON を読めません")?)?,
                None => base,
            };
            let mut spec = HtmlSpec::new(target, output.clone(), find_ffmpeg(ffmpeg)?, set);
            spec.use_proxy = proxy;
            if !cpu_compose && matches!(spec.target, HtmlTarget::Timeline(_)) {
                spec.gpu = lemonteavideo_render::gpu::Gpu::headless().ok();
            }
            let t0 = std::time::Instant::now();
            let r = export_html(&p, &spec, &mut |k, what| eprint!("\r{what} {:.1}%   ", k * 100.0))?;
            eprintln!();
            println!("{}", r.summary(&output, t0.elapsed().as_secs_f64()));
        }
        Cmd::Chapters { project, timeline: sequence, format } => {
            let (p, _) = load_project(&project)?;
            let s = p.sequence(&sequence).with_context(|| format!("タイムライン {sequence} がありません"))?;
            let dur = p.sequence_duration(s);
            use lemonteavideo_core::chapters::MarkerFormat;
            let f = match format {
                ChapterFormat::Description => MarkerFormat::Description,
                ChapterFormat::Ffmetadata => MarkerFormat::Ffmetadata,
                ChapterFormat::MatroskaXml => MarkerFormat::MatroskaXml,
                ChapterFormat::Text => MarkerFormat::Text,
                ChapterFormat::Csv => MarkerFormat::Csv,
            };
            let e = f.export(&s.markers, dur, &s.name, s.settings.frame_rate, s.settings.drop_frame());
            for w in &e.warnings {
                eprintln!("警告: {w}");
            }
            print!("{}", e.text);
        }
        Cmd::Transcribe { input, media, angle, from, to, lang, stream, model, prompt, beam, vad, cpu, original, output } => {
            transcribe(TranscribeArgs { input, media, angle, from, to, lang, stream, model, prompt, beam, vad, cpu, original, output })?;
        }
        Cmd::About { text } => {
            if text {
                for (l, u) in lemonteavideo_core::about::AUTHOR_LINKS {
                    println!("{l}: {u}");
                }
            } else {
                print!("{}", lemonteavideo_core::about::author_links_markdown());
                println!();
                println!("{}", lemonteavideo_core::about::ORIGIN);
            }
        }
        Cmd::Models { download } => {
            use lemonteavideo_transcribe::models;
            println!("保存先: {}", models::download_dir().display());
            for s in models::REQUIRED {
                match models::locate(&s) {
                    Some(p) => println!("  あり  {} ({})", s.label, p.display()),
                    None => println!("  なし  {} ({:.0} MB)", s.label, s.size as f64 / 1e6),
                }
            }
            if download {
                download_models()?;
            }
        }
        Cmd::Subtitles { project, timeline: sequence, format, transcripts, output } => {
            let (p, _) = load_project(&project)?;
            let s = p.sequence(&sequence).with_context(|| format!("タイムライン {sequence} がありません"))?;
            let filter = lemonteavideo_core::transcript::Filter {
                transcript_ids: transcripts.map(|t| t.split(',').map(|x| x.trim().to_string()).collect()).unwrap_or_default(),
                include_hidden: false,
            };
            let segs = lemonteavideo_core::transcript::placed_segments(&p, s, &filter);
            let text = match format {
                SubFormat::Srt => lemonteavideo_core::transcript::to_srt(&segs),
                SubFormat::Vtt => lemonteavideo_core::transcript::to_vtt(&segs),
                SubFormat::Text => lemonteavideo_core::transcript::to_text(&segs),
                SubFormat::Json => serde_json::to_string_pretty(&segs)?,
            };
            match output {
                Some(o) => {
                    std::fs::write(&o, text)?;
                    eprintln!("{} 行を書き出しました: {}", segs.len(), o.display());
                }
                None => print!("{text}"),
            }
        }
    }
    Ok(())
}

fn download_models() -> Result<()> {
    use lemonteavideo_transcribe::models;
    let total = models::missing_bytes();
    if total == 0 {
        return Ok(());
    }
    eprintln!("文字起こしモデルをダウンロードします ({:.2} GB) → {}", total as f64 / 1e9, models::download_dir().display());
    let t0 = std::time::Instant::now();
    let mut last = 0.0;
    models::download_missing(&mut |got, total| {
        let el = t0.elapsed().as_secs_f64();
        if el - last >= 1.0 || got == total {
            last = el;
            eprint!("\r  {:.0}% ({:.0} / {:.0} MB, {:.0} MB/s)   ", got as f64 / total as f64 * 100.0, got as f64 / 1e6, total as f64 / 1e6, got as f64 / 1e6 / el.max(0.001));
        }
        true
    })?;
    eprintln!("\n  完了 ({:.0} 秒)", t0.elapsed().as_secs_f64());
    Ok(())
}

struct TranscribeArgs {
    input: PathBuf,
    media: Option<String>,
    angle: Option<String>,
    from: Option<String>,
    to: Option<String>,
    lang: String,
    stream: Option<usize>,
    model: Option<PathBuf>,
    prompt: Option<String>,
    beam: i32,
    vad: f32,
    cpu: bool,
    original: bool,
    output: Option<PathBuf>,
}

fn transcribe(a: TranscribeArgs) -> Result<()> {
    use lemonteavideo_core::transcript as tr;
    use lemonteavideo_core::{Transcript, TranscriptSegment};
    let parse = |s: &Option<String>| -> Result<Option<f64>> {
        s.as_deref().map(|x| lemonteavideo_media::cut::parse_time(x).with_context(|| format!("時刻の形式が不正です: {x}"))).transpose()
    };
    let (from, to) = (parse(&a.from)?, parse(&a.to)?);
    let is_project = a.input.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ltvproj"));

    // 対象ファイルと、素材内の時刻範囲を決める
    let mut read_at = None;
    let mut project = None;
    let (path, media_id, src_from, src_to, shift) = if is_project {
        // 文字起こしの結果はこのファイルに上書きで保存する (新しい版のファイルは、時間を掛ける前に断る)
        read_at = std::fs::metadata(&a.input).and_then(|m| m.modified()).ok();
        let p = load_for_save(&a.input, None)?;
        let (media_id, stream, shift) = angle_or_media(&p, a.media.as_deref(), a.angle.as_deref(), a.stream.map(|s| s as u32), from)?;
        let m = p.media(&media_id).with_context(|| format!("素材 {media_id} がありません"))?;
        let dur = m.info.as_ref().map(|i| i.duration.as_f64()).unwrap_or(f64::MAX);
        // io::load が相対パスから解決済み。既定はプロキシから、--original なら元素材から
        let path = lemonteavideo_media::proxy::audio_source(m, stream, a.original, |x| Path::new(x).exists());
        // --angle の範囲はマルチカメラ内の時刻 → 素材時刻へ
        let f = (from.unwrap_or(shift) - shift).max(0.0);
        let t = (to.map(|t| t - shift).unwrap_or(dur)).min(dur);
        project = Some(p);
        (path, Some((media_id, stream)), f, t, shift)
    } else {
        let info = lemonteavideo_media::probe::probe(&a.input)?;
        let dur = info.duration.as_f64();
        // 既定は隣の Proxies にあるプロキシから、--original なら指定したファイルから
        let orig_audio: Vec<u32> = info.audio.iter().map(|x| x.stream_index).collect();
        let px = lemonteavideo_media::proxy::find_proxy_beside(&a.input).map(|p| p.to_string_lossy().into_owned());
        let path = lemonteavideo_media::proxy::pick_audio_file(&a.input.to_string_lossy(), Some(&orig_audio), px.as_deref(), a.stream.map(|s| s as u32), a.original, |x| Path::new(x).exists());
        (path, None, from.unwrap_or(0.0).max(0.0), to.unwrap_or(dur).min(dur), 0.0)
    };
    if src_to <= src_from {
        bail!("範囲が空です ({src_from:.2}〜{src_to:.2} 秒)");
    }

    let model = match a.model {
        Some(m) => m,
        None => {
            // 初回はモデルをダウンロードする
            if lemonteavideo_transcribe::find_default_model().is_none() || lemonteavideo_transcribe::models::locate(&lemonteavideo_transcribe::models::SILERO_VAD).is_none() {
                download_models()?;
            }
            lemonteavideo_transcribe::find_default_model().context("Whisper のモデルが見つかりません。--model で ggml 形式のモデルを指定してください")?
        }
    };
    eprintln!("モデル読み込み: {}", model.display());
    let t0 = std::time::Instant::now();
    let tr_engine = lemonteavideo_transcribe::Transcriber::load(&model, !a.cpu).or_else(|e| {
        // GPU で読み込めない (GPU のメモリがほかのソフトで埋まっているなど) ときは、画面と同じく CPU で
        if a.cpu {
            return Err(e);
        }
        eprintln!("GPU でモデルを読み込めないので、CPU で動かします: {e}");
        lemonteavideo_transcribe::Transcriber::load(&model, false)
    })?;
    eprintln!("  {:.1} 秒 ({}){}", t0.elapsed().as_secs_f64(), tr_engine.device, if tr_engine.vad_model.is_some() { "(音声区間検出あり)" } else { "" });

    let opts = lemonteavideo_transcribe::Options {
        language: if a.lang == "auto" { None } else { Some(a.lang.clone()) },
        initial_prompt: a.prompt.clone(),
        beam_size: a.beam,
        vad_threshold: a.vad,
        ..Default::default()
    };
    eprintln!("文字起こし: {} {:.1}〜{:.1} 秒", path.display(), src_from, src_to);
    let t1 = std::time::Instant::now();
    let mut on_progress = |done: f64, total: f64, new: &[lemonteavideo_transcribe::Segment]| {
        for s in new {
            eprintln!("[{}] {}", lemonteavideo_core::time::format_hms_millis(Rational::from_seconds_f64(s.start + shift, 1000)), s.text);
        }
        let el = t1.elapsed().as_secs_f64();
        eprintln!("  -- {:.0}% ({:.0}/{:.0} 秒, 実時間の {:.0} 倍速)", done / total * 100.0, done, total, done / el.max(0.001));
        true
    };
    // 読む音声ストリーム: プロジェクトならアングル・--stream から決めたもの、単体のファイルなら --stream
    let stream = match &media_id {
        Some((_, s)) => *s,
        None => a.stream.map(|s| s as u32),
    };
    let out = tr_engine.transcribe_file(&path, stream.map(|s| s as usize), src_from, src_to, &opts, &mut on_progress)?;
    eprintln!("完了: {} 行, {:.1} 秒", out.segments.len(), t1.elapsed().as_secs_f64());

    let segments: Vec<TranscriptSegment> = out
        .segments
        .iter()
        .map(|s| TranscriptSegment {
            start: Rational::from_seconds_f64(s.start, 100),
            end: Rational::from_seconds_f64(s.end, 100),
            text: s.text.clone(),
            hidden: false,
        })
        .collect();

    if let (Some(mut p), Some((media_id, stream_index))) = (project, media_id) {
        // 文字起こしの間にほかで保存されていたら、読み直した内容に足す (前に読んだ内容で上書きすると、その編集が消える)
        if std::fs::metadata(&a.input).and_then(|m| m.modified()).ok() != read_at {
            let now = load_for_save(&a.input, None)?;
            let path_of = |p: &lemonteavideo_core::Project| p.media(&media_id).map(|m| m.path.clone());
            if path_of(&now) != path_of(&p) {
                bail!("文字起こしの間に {} が変わり、素材 {media_id} が別のものになったか消えたため、保存していません", a.input.display());
            }
            eprintln!("文字起こしの間にプロジェクトが保存されていたので、その内容に追加します");
            p = now;
        }
        let mut ed = Editor::new(p);
        let o = ed
            .apply(Command::AddTranscript {
                media_id,
                stream_index,
                range_start: Rational::from_seconds_f64(src_from, 1000),
                range_end: Rational::from_seconds_f64(src_to, 1000),
                language: out.language.clone(),
                model: tr_engine.model_name.clone(),
                segments,
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        io::save(&mut ed.project, &a.input)?;
        eprintln!("プロジェクトに保存しました ({}): {}", o.created[0], a.input.display());
    } else {
        // 単体ファイル: 一時的な文字起こしとして字幕形式で出力
        let t = Transcript {
            id: "t".into(),
            media_id: "m".into(),
            stream_index: None,
            range_start: Rational::ZERO,
            range_end: Rational::ZERO,
            language: out.language,
            model: tr_engine.model_name.clone(),
            segments,
            extra: Default::default(),
        };
        let placed: Vec<tr::PlacedSegment> = t
            .segments
            .iter()
            .enumerate()
            .map(|(i, s)| tr::PlacedSegment { start: s.start, end: s.end, text: s.text.clone(), transcript_id: t.id.clone(), index: i, media_id: t.media_id.clone() })
            .collect();
        let ext = a.output.as_ref().and_then(|o| o.extension()).and_then(|e| e.to_str()).unwrap_or("srt").to_ascii_lowercase();
        let text = match ext.as_str() {
            "vtt" => tr::to_vtt(&placed),
            "txt" => tr::to_text(&placed),
            "json" => serde_json::to_string_pretty(&t)?,
            _ => tr::to_srt(&placed),
        };
        match a.output {
            Some(o) => {
                std::fs::write(&o, text)?;
                eprintln!("書き出しました: {}", o.display());
            }
            None => print!("{text}"),
        }
    }
    Ok(())
}

/// 読み込んで、あとで保存するプロジェクト。新しい版で保存されたファイルは、同じ場所に上書きすると
/// 知らない項目・形式が古い形で書き戻されて失われるので断る (動画編集の画面・MCP からの操作と同じ)。別の保存先 (`output`) なら読む
/// 素材の情報のない `add_media` に、調べた情報・作ってあるプロキシ・中身の印を足す（画面や AI の操作で素材を入れたときと同じ）。
/// 読めないファイルは、指定のまま登録する
fn with_info(c: Command) -> Command {
    let Command::AddMedia { path, info: None, proxy, fingerprint } = c else { return c };
    let p = Path::new(&path);
    let Ok(info) = lemonteavideo_media::probe::probe(p) else { return Command::AddMedia { path, info: None, proxy, fingerprint } };
    let proxy = proxy.or_else(|| {
        let px = io::find_conventional_proxy(p)?;
        let alpha = lemonteavideo_media::proxy::carries_alpha(Some(&info), &px);
        Some(lemonteavideo_core::ProxyRef { path: px.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: lemonteavideo_core::ProxyOrigin::Auto, source_fx: None, alpha })
    });
    let fingerprint = fingerprint.or_else(|| io::fingerprint(p).ok());
    Command::AddMedia { path, info: Some(info), proxy, fingerprint }
}

fn load_for_save(path: &Path, output: Option<&Path>) -> Result<lemonteavideo_core::Project> {
    let (p, r) = load_project(path)?;
    if r.newer_than_app && output.is_none_or(|o| o == path || std::fs::canonicalize(o).ok().is_some_and(|x| std::fs::canonicalize(path).ok() == Some(x))) {
        bail!("{} は新しい版 (形式 {}) で保存されたファイルです。上書きすると新しい版の内容が失われるため保存しません (apply は -o で別の保存先を指定してください)", path.display(), r.original_version);
    }
    Ok(p)
}

/// 文字起こしの対象の (素材・音声ストリーム・同期位置 (秒))。--angle ならアングルの音声ストリーム (GUI の文字起こしと同じ) と、
/// --from の区間の同期位置 (途中から合わせ直したアングル。MCP からの操作と同じ `Project::angle_audio_source`)。--stream を指定すればそれを使う
fn angle_or_media(p: &lemonteavideo_core::Project, media: Option<&str>, angle: Option<&str>, stream: Option<u32>, from: Option<f64>) -> Result<(String, Option<u32>, f64)> {
    match (media, angle) {
        (Some(m), None) => Ok((m.to_string(), stream, 0.0)),
        (None, Some(an)) => {
            let at = from.map(|f| Rational::from_seconds_f64(f, 1000));
            let (m, st, off) = p.angle_audio_source(an, at).with_context(|| format!("アングル {an} がありません"))?;
            Ok((m, stream.or(st), off.as_f64()))
        }
        _ => bail!("プロジェクトを指定したときは --media か --angle のどちらかを指定してください"),
    }
}

fn find_ffmpeg(arg: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = arg {
        return Ok(p);
    }
    Ok(lemonteavideo_media::builder::find_ffmpeg())
}

use lemonteavideo_media::builder::prefer_proxy;

fn make_proxies(ffmpeg: &Path, inputs: &[PathBuf], s: &ProxySettings, force: bool) -> Result<()> {
    use lemonteavideo_media::proxy::{Created, Event};
    for input in inputs {
        if lemonteavideo_media::probe::probe(input).ok().and_then(|i| i.video).is_some_and(|v| v.vfr_suspected) {
            eprintln!("警告: 可変フレームレートの疑い: {}", input.display());
        }
    }
    eprintln!("解像度 {} (長辺 {})、音声 {}", s.resolution.as_str(), s.resolution.long_side(), s.audio.as_str());
    let t0 = std::time::Instant::now();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let slots = std::sync::Mutex::new(Vec::new());
    let started = std::sync::Mutex::new(std::collections::HashMap::new());
    let failed = std::sync::atomic::AtomicUsize::new(0);
    let name = |i: usize| inputs[i].file_name().unwrap_or_default().to_string_lossy().into_owned();
    lemonteavideo_media::proxy::create_many(ffmpeg, inputs, s, force, &cancel, &|e| match e {
        Event::Slots(v) => {
            eprintln!("エンコーダー: {}", v.iter().map(|s| s.label()).collect::<Vec<_>>().join(" / "));
            *slots.lock().unwrap() = v;
        }
        Event::Start { item, slot } => {
            let label = slots.lock().unwrap().get(slot).map(|s| s.label()).unwrap_or_default();
            eprintln!("開始: {} ({label})", name(item));
            started.lock().unwrap().insert(item, std::time::Instant::now());
        }
        Event::Progress { .. } => {}
        Event::Done { item, result } => {
            let secs = started.lock().unwrap().get(&item).map(|t| t.elapsed().as_secs_f64()).unwrap_or_default();
            match result {
                Ok(Created::Existing(p)) => println!("スキップ (既存): {}", p.display()),
                Ok(Created::Made(p)) => println!("作成: {} ({secs:.1} 秒)", p.display()),
                Err(e) => {
                    failed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    eprintln!("失敗: {}: {e}", name(item));
                }
            }
        }
    });
    eprintln!("全体 {:.1} 秒", t0.elapsed().as_secs_f64());
    let n = failed.into_inner();
    if n > 0 {
        bail!("{n} 個のプロキシを作れませんでした");
    }
    Ok(())
}

fn multicam(files: &[PathBuf], output: &Path, name: &str, no_sync: bool, audio: AudioModeArg) -> Result<()> {
    let audio_mode = match audio {
        AudioModeArg::Mixed => MulticamAudioMode::Mixed,
        AudioModeArg::FollowVideo => MulticamAudioMode::FollowVideo,
        AudioModeArg::None => MulticamAudioMode::None,
    };
    if !no_sync && files.len() > 1 {
        eprintln!("音声で同期中...");
    }
    let mut b = lemonteavideo_media::builder::build_multicam(files, name, !no_sync, audio_mode)?;
    for w in &b.warnings {
        eprintln!("警告: {w}");
    }
    io::save(&mut b.project, output)?;
    let s = b.project.sequence(&b.multicam_id).unwrap();
    for a in &s.angles() {
        let audio = match (&a.audio_track, a.has_video) {
            (_, false) => "音声だけ",
            (Some(_), true) if a.audio.enabled => "映像+音声 (音声 有効)",
            (Some(_), true) => "映像+音声 (音声 無効)",
            (None, true) => "映像だけ",
        };
        println!("{} {:<20} offset {:>10.4} s  {audio}", a.id, a.name, a.offset.as_f64());
    }
    println!("保存しました: {}", output.display());
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{Project, SequenceSettings};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ltv_cli_test_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    /// A44: 新しい版で保存されたファイルは、上書きの保存 (apply の -o なし・transcribe) のために読まない
    #[test]
    fn refuses_to_overwrite_newer_project() {
        let path = tmp("newer.ltvproj");
        std::fs::write(&path, r#"{"format":"lemonteavideo.project","schema_version":99,"settings":{"width":1920,"height":1080,"frame_rate":"60","sample_rate":48000},"future_field":1}"#).unwrap();
        assert!(load_for_save(&path, None).is_err());
        assert!(load_for_save(&path, Some(&path)).is_err(), "-o に同じファイルを指定しても上書きしない");
        assert!(load_for_save(&path, Some(&tmp("other.ltvproj"))).is_ok(), "別の保存先なら読める");
        let mut p = Project::new("t", SequenceSettings::default());
        let cur = tmp("current.ltvproj");
        io::save(&mut p, &cur).unwrap();
        assert!(load_for_save(&cur, None).is_ok());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A41: --angle はアングルの音声ストリームと、--from の区間の同期位置を使う
    #[test]
    fn transcribe_angle_uses_angle_stream_and_offset_at() {
        use lemonteavideo_core::*;
        let r = Rational::integer;
        let info = MediaInfo {
            duration: r(100),
            video: Some(VideoInfo {
                stream_index: 0,
                audio_streams: vec![],
                codec: "hevc".into(),
                width: 1920,
                height: 1080,
                frame_rate: r(30),
                pix_fmt: "yuv420p".into(),
                vfr_suspected: false,
                alpha: None,
                still: false,
                color_space: None,
                scan: None,
                sample_aspect: None, hdr: None,
                vr: Default::default(), turn: Default::default(), fill: None,
            }),
            video_tracks: vec![],
            audio: vec![AudioInfo { stream_index: 2, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }],
        };
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m = ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info.clone()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let m2 = ed.apply(Command::AddMedia { path: "b.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let angle = |m: &str, o: i64| lemonteavideo_core::command::NewAngle { media_id: m.into(), name: None, offset: r(o), vr: None };
        let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![angle(&m, 5), angle(&m2, 0)], settings: None }).unwrap().created[0].clone();
        let an = ed.project.sequence(&mc).unwrap().angles()[0].id.clone();
        ed.apply(Command::SetAngleAudio { timeline_id: mc.clone(), angle_id: an.clone(), audio: AngleAudio { enabled: true, gain_db: 0.0, stream_index: Some(2) } }).unwrap();
        let (mid, st, off) = angle_or_media(&ed.project, None, Some(&an), None, None).unwrap();
        assert_eq!((mid.as_str(), st, off), (m.as_str(), Some(2), 5.0));
        // --stream を指定すればそれ
        assert_eq!(angle_or_media(&ed.project, None, Some(&an), Some(1), None).unwrap().1, Some(1));
        assert_eq!(angle_or_media(&ed.project, Some(&m2), None, None, None).unwrap(), (m2.clone(), None, 0.0));
        // 途中で合わせ直した区間の同期位置
        let clip = ed.project.sequence(&mc).unwrap().track(&an).unwrap().clips[0].id.clone();
        ed.apply(Command::SplitClip { timeline_id: mc.clone(), clip_id: clip, at: r(50) }).unwrap();
        ed.apply(Command::SetAngleOffsetAt { timeline_id: mc.clone(), angle_id: an.clone(), at: r(60), offset: r(8) }).unwrap();
        assert_eq!(angle_or_media(&ed.project, None, Some(&an), None, Some(70.0)).unwrap().2, 8.0);
        assert_eq!(angle_or_media(&ed.project, None, Some(&an), None, Some(10.0)).unwrap().2, 5.0);
    }
}
