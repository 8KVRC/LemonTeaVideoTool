LemonTea Video Tool for Legacy (実験的な版)

Windows 2000 SP4・Windows XP SP3・Windows XP x64 SP2 のための版です。SSE2 のある CPU (Pentium 4・Athlon 64 以降) で動きます。
32 ビット版 (フォルダの名前が legacy) は、そのどれでも動く見込みです。64 ビット版 (legacy-x64) は、Windows XP x64 のためのものです。
迷ったら、32 ビット版を使ってください (どちらも、手元で試すために、Windows 11 でも動きます)。
まだ、古い Windows の実機では、誰も確かめていません。 大切なファイルは、写しを取ってから使ってください。

インストールは要りません。このフォルダごと、古い PC に写してください。消すときは、このフォルダを消すだけです。
設定などは、ユーザーのフォルダの次の 2 か所に書きます。設定も消すなら、この 2 つも消してください:
  Application Data\lemonteavideo-legacy
  Local Settings\Application Data\lemonteavideo-legacy

■ はじめに
  legacy-check.exe         PC の様子を調べます (1 分ほど。途中で、画面の左上に 1024x768 の窓が、
                           ほかの窓より手前に 3 秒ほど出ます)。同じフォルダに、次の 2 つができます
                             legacy-check.txt     Windows の版・CPU・画面・DirectX・音
                             legacy-exports.txt   Windows が持っている関数の一覧
                           この 2 つを送ってもらえると、とても助かります。ユーザー名・PC の名前・ファイルの場所は書きません

■ 使うもの
  lemonteavideo.exe          動画編集 (起動すると、使う機能を選ぶ画面が出ます)
  lemonteavideo-daw.exe      音声編集・録音
  lemonteavideo-convert.exe  変換
  lemonteavideo-fast.exe     高速編集 (無劣化の切り出し)
  lemonteavideo-cli.exe      コマンドライン版 (lemonteavideo-cli --help)

■ 動かないとき
  出たエラーの文をそのまま (写真でもかまいません)、次のことと一緒に知らせてください:
  Windows の版とサービスパック、CPU、メモリ、GPU とドライバーの版、音の機器、拡張カーネルや非公式の更新パックの有無と版
  アプリが落ちたときは、ユーザーのフォルダの Local Settings\Application Data\lemonteavideo-legacy\lemonteavideo\crash に
  できるテキスト (クラッシュレポート) も付けてください。クラッシュレポートには、ファイルの場所が入ることがあり、そこに
  ユーザー名やファイルの名前が含まれます。付ける前に中を見て、見せたくない所は消してください

  手引き: https://github.com/8KVRC/LemonTeaVideoTool/blob/legacy-win2000-xp/docs/LEGACY.md
  報告先: https://github.com/8KVRC/LemonTeaVideoTool/issues

■ ライセンス
  本ソフトは Unlicense (パブリックドメイン) です。同梱の FFmpeg などのライセンスと、ソースの場所は licenses フォルダにあります
