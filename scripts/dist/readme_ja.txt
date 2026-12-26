LemonTea Video Tool ({TITLE})

■ 動かすのに必要なもの
- Windows 11 (64 ビット)
- GPU は NVIDIA・AMD・Intel のどれでも動きます (プレビューと書き出しの合成・映像のデコードに使います)
{TRANSCRIBE_NOTE}

■ 起動のしかた
- lemonteavideo.exe … 起動時の選択画面から「高速編集」「動画編集」「変換」を選びます
- lemonteavideo-fast.exe … 高速編集を直接起動します (動画ファイルをドロップしても開けます)
- lemonteavideo-convert.exe … 変換を直接起動します
- lemonteavideo-cli.exe … コマンドライン版 (上級者向け。lemonteavideo-cli.exe --help)
- lemonteavideo-mcp.exe … AI から操作するための MCP サーバー (上級者向け。AI のアプリの設定にこの exe のパスを書きます)
- フォルダの中身は、すべて同じフォルダに置いたまま使ってください

■ 動画編集の操作のヒント
- ホイール: 横に移動 / Ctrl+ホイール: 拡大縮小 / Shift+ホイール (Alt+ホイール): 縦に移動
- クリップの選択: Ctrl+クリックで追加・解除、Shift+クリックで範囲、空いた所からドラッグで枠の範囲
- クリップの上では ✥ で動かし、端では ↔ で長さを変えます (複数選んでどれか 1 つの端をドラッグすると、まとめて変えられます)
- 素材を別の場所へ移したとき: プロジェクトを開くと見つからない素材の一覧が出るので、「フォルダから探す...」で移した先のフォルダを選びます
  (あとからは、ファイル >「見つからない素材をフォルダから探す...」。1 つずつなら、素材を右クリック →「ファイルを指定し直す...」)
- 長さを時刻で決める: クリップを選んで Ctrl+R (右クリックの「長さを指定...」)。00:00:05:00 の形で入れると、選んだクリップが全部その長さになります (「速度を変えて合わせる」なら、映る範囲はそのまま)
- マルチカメラ: 停止中にアングルを選ぶと、再生位置のクリップ全体を切り替えます。再生中はその位置でカットを入れて切り替えます (環境設定で停止中もカットを入れる動きにできます)
- 色補正 (色相環・トーンカーブ・LUT など) はタイムライン設定の「色拡張」、キーフレーム (値のグラフ) は「編集拡張」をオンにすると使えます

■ 外部プラグイン
- OpenFX・VST3・CLAP のプラグインは、それぞれの標準のフォルダ (C:\Program Files\Common Files\OFX\Plugins・VST3・CLAP) から読み込みます
- このソフト専用のプラグイン (LTV、拡張子 .ltvplugin) は、exe と同じフォルダの plugins フォルダか、%LOCALAPPDATA%\lemonteavideo\plugins に置きます
- ビットパーフェクトのタイムラインでは、音声のプラグインは使われません

■ 知っておいてほしいこと
- 自動文字起こしのモデル (約 1.6GB) は、初めて文字起こしをするときに自動でダウンロードされます
- 設定は %APPDATA%\lemonteavideo、波形などのキャッシュとモデルは %LOCALAPPDATA%\lemonteavideo に保存されます
- {PROJECT_NOTE}
- 動画編集のプレビューと書き出しは GPU で合成します。環境設定の「プレビューと書き出しを GPU で合成する」をオフにすると CPU で合成します
- 映像のデコードの方法は、環境設定の「映像のデコード」で選べます (既定は自動)

■ 作者とコミュニティ
- LemonKaju: https://github.com/LemonKaju
- 8K Video Recorder Community: https://x.com/8KVRC/status/2136056977126212074
- 4K Video Recorder Community: https://x.com/4KVRC/status/2136057240704749633

■ ライセンス
- 本ソフト: Unlicense (パブリックドメイン)
- 同梱の部品 (FFmpeg、Rust のライブラリ、{CUDA_PART}Microsoft Visual C++ の再頒布可能なファイル) と、プラグインのインターフェース (OpenFX・VST3・CLAP) のライセンスと説明は licenses フォルダにあります (一覧は licenses\README.txt)
- ソフトの「ライセンスと謝辞」からも見られます
