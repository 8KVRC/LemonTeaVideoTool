# 動画編集ソフト計画

主目的はマルチカメラ編集ソフト

3つの動作モードを用意して、起動時間や消費メモリが変わる狙い

- 高速モード: 簡単な切り出し機能のみ
- 動画編集モード: マルチカメラ編集・プロキシ・文字起こし等に対応
- 変換モード: 汎用変換ツール

AI操作対応、MCPで接続するか、AIが読みやすいプロジェクトファイルの保存形式を設計するか、判断は任せたい

言語は高速なものを選びたい、C++かRustみたいな話になると思うが、判断は任せたい

編集プロジェクトの保存ファイルは資産だと考える、将来のバージョンアップに渡り古い編集プロジェクトファイルも読み込めるようにする


## タイムラインGUI

マルチカメラ編集のためには複数の動画や音声の読み込みに対応する必要がある

### グループ機能

ネストのように、複数の動画を自動/手動でタイミングを合わせてマルチカメラGUIに表示する

この時、動画音声についてはまとめる/まとめないを選択出来て、個別調整が出来ると良い

### 画像の読み込み

### 映像と画像の位置調整とサイズ調整に対応

### 音声の音量調整・ラウドネスノーマライズに対応

### アルファ形式とトラックマット形式の透過動画に対応

### トランザクション機能

最低限「クロスディゾルブ(映像と画像)」「コンスタントパワー(音声)」があれば良い

他のトランザクションも余力があれば実装したいが、現段階ではマルチカメラ編集機能実装を最優先とするため後回しにする

### マーカー機能

タイムライン上にマーカーを書き込める機能

YouTube概要欄テキスト形式やFFMETADATAのchapters.txt形式のチャプター情報書き出しにも対応

## プロキシ機能

高解像度動画を複数同時再生するとデコーダーの性能限界に近づくため、プロキシ対応も欠かせない

動画ファイルのパスに対する`.\Proxies\%%~nF_Proxy.mov`を自動で読み込むか、手動でプロキシデータを選択する

### プロキシ作成機能

アプリ上でプロキシ作成する機能

作成例: `ffmpeg -hwaccel cuda -i "動画ファイル名.mov" -map 0 -vf "scale=w=iw*min(360/min(iw\,ih)\,640/max(iw\,ih)):h=ih*min(360/min(iw\,ih)\,640/max(iw\,ih)):flags=lanczos" -c:v hevc_nvenc -preset p7 -tune hq -rc vbr -cq 30 -b:v 0 -multipass fullres -rc-lookahead 29 -spatial-aq 1 -temporal-aq 1 -bf 2 -c:a aac -q:a 0 -aac_coder twoloop "Proxies/動画ファイル名_Proxy.mov"`

## マルチカメラ編集機能

作成したネストを元にマルチカメラ選択GUIを提供

ソフト使用者が複数映像を直感的に切り替え出来るGUIを作成

- 再生中に複数映像表示の中からクリックして切り替える
- ネストを分割した上で、分割毎に映像を切り替える

## 文字起こし機能拡張

長尺動画に対応するため、文字起こし機能について個別指定した時間範囲毎の実行に対応する

## 書き出し設定

- マルチカメラ編集機能の実装により、音声の`-c:a copy`は非対応化
- RTX4070Ti以上のNVIDIA GPUに限定されるが、搭載NVEnc基数に合わせて`-split_encode_mode`を2～4にするとより高速で書き出しが出来る
  - より高速でGPU書き出しをしたい人向けのオプションとして用意
  - なおビットレート効率は落ちるためローカル保存用途には不向き
  - YouTubeのような動画サイトに投稿する場合、動画サイト側でトランスコードが発生するためエンコードを詰める必要が無く、CQPで書き出す分には画質のデメリットは無いため速度向上の恩恵を受けやすい
- 上級者向けにffmpegコマンドの直接入力手段を設ける

### ffmpegエンコードコマンド例
以下NVEncでコマンド書いたのでNVIDIA GPU専用、非NVIDIA環境も考える場合はx264,x265,aom_av1なども検討
いずれも音楽用途の音質特化
#### レガシーなMP4 ( H.264/AVC + AAC )
``-c:v h264_nvenc -profile high -preset p7 -tune hq -rc vbr -cq 21 -b:v 0 -multipass fullres -rc-lookahead 29 -spatial-aq 1 -temporal-aq 1 -bf 2 -c:a aac -b:a 320k -aac_coder twoloop``
Windows 7の標準メディアプレイヤーでも再生出来るレガシー対応
#### マスター品質のMOV ( H.265/HEVC + PCM )
``-c:v hevc_nvenc -preset p7 -tune hq -rc constqp -qp 14 -multipass fullres -rc-lookahead 29 -spatial-aq 1 -temporal-aq 1 -bf 2 -c:a pcm_s16le``
これが基本の設定で、ほかのプリセット・動画サイト向け・プロキシはここから用途に合わせて変える（配る形式・上限のビットレートがあるもの・プロキシは、大きさを抑えるため固定 QP ではなく `-rc vbr -cq` にする）
`-rc constqp` のときは `-cq` が効かない（VBR の画質の目標のため）ので、画質は `-qp` で指定する
YouTube ニコニコ動画 対応
ガチMVなどで、ソースに24ビット音源が使用されてる場合は``-c:a pcm_s24le``、32ビットFloat音源は``-c:a pcm_f32le``、64ビットFloat音源は``-c:a pcm_f64le``
#### Webサイト掲載用WebM ( AV1 + Opus )
``-c:v av1_nvenc -preset p7 -tune hq -rc vbr -cq 35 -b:v 0 -multipass fullres -rc-lookahead 29 -spatial-aq 1 -temporal-aq 1 -bf 2 -c:a libopus -b:a 192k``
HTMLのvideoタグで再生
AV1でビットレート節約
Opusなら192kbpsでリスニングテストカンスト https://hydrogenaudio.org/index.php?topic=120007.msg989005;topicseen#new
Opus 128Kbpsでも十分な音質を得られるので、サイズ削減を優先する場合は128Kbpsでも可


## その他

### 表記

「H.264/AVC・H.265/HEVC・H.266/VVC」は名前と苗字みたいな関係で「H.264とHEVC」みたいな呼び分けはかなり不自然になるので、上の「H.264・H.265・H.266」か、下の「AVC・HEVC・VVC」か、全てフルネーム、で統一した方が良いと考える


