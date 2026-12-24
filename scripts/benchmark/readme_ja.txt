LemonTea Video Tool ベンチマーク ({TITLE})

この PC で、どのくらい快適に動画編集ができるかを測ります。

■ 使い方
1. 7z をすべて展開します (SSD をおすすめします)
2. lemonteavideo-benchmark.exe を起動します
3. 2K・2.5K・4K・8K から解像度を選び、「開始」を押します
4. 6 分後に結果が出ます (素材の読み込みなどの待ち時間は、6 分に含みません)
5. 「X へポスト」を押すと、結果の画像がコピーされ、ポストの画面が開きます。Ctrl+V で画像を貼り付けてください
   ハッシュタグは #LemonTeaVideoToolBenchmark です (自動で入ります)

■ 正しく測るために
- ほかのアプリを閉じ、終わるまで PC を操作しないでください
- ノート PC は、電源につないでください
- 点数は、同じ解像度どうしで比べてください (解像度ごとに重さが違います)

■ 測ること (合計 6 分)
- プレビュー再生 (45 秒)・マルチカメラ再生 (45 秒)・合成・エフェクト (60 秒)・シークの反応 (30 秒)
- 書き出し (GPU 60 秒、CPU 60 秒)・プロキシ作成 (30 秒)・音声の同期・ミックス (30 秒)
- マルチカメラ再生はプロキシ (軽い編集用の動画) で測るので、どの解像度を選んでもほぼ同じ値になります
- 書き出し (GPU) は、動画編集の既定の master プリセットです。NVENC は P7・2 パス フルレス (1 回目もフル解像度)、AMF は high_quality、QSV は veryslow と、どれも最高画質の設定なので、速さより画質を優先した値になります (AMF で high_quality を使えない環境では quality)
- 書き出し (CPU) は、web プリセット (AV1) です
- 快適に編集できる目安を 10000 点としています。選んだ解像度で使える GPU のエンコーダーがない PC では、GPU の書き出しも CPU で測ります

■ 知っておいてほしいこと
- 結果はこの PC の中だけで扱い、自動で送信することはありません
- 結果の画像には、CPU・GPU・メモリの量・Windows の版が入ります (PC の名前やユーザー名は入りません)
- 動画編集の環境設定は使わず、変更もしません。一時ファイルは終了するときに消します
- GPU には重すぎる解像度を選ぶと、途中で GPU が止まって続けられないことがあります。そのときは止まった所を表示するので、低い解像度を選んでください
- 途中で止まったときの記録は、%LOCALAPPDATA%\lemonteavideo\crash に残ります (自動で送信することはありません)
- フォルダの中身は、すべて同じフォルダに置いたまま使ってください

■ 素材
{CREDIT}
映像と音声はベンチマークのためのものです。取り出してほかの用途に使わないでください

■ ライセンス
- licenses フォルダを見てください

----------------------------------------------------------------
[English]
Extract the whole archive, run lemonteavideo-benchmark.exe, choose a resolution and press Start.
The measurement takes exactly 6 minutes, not counting loading. Close other apps and leave the PC alone until it ends.
"Post to X" copies the result image and opens the post page: press Ctrl+V there to attach it.
Nothing is sent automatically. The footage is for this benchmark only.
