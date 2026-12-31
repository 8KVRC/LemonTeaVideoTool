# LemonTea Video Tool for ASIO®

<img src="logo/ASIO-compatible-logo-Steinberg-TM-BW.png" alt="ASIO Compatible. ASIO is a registered trademark of Steinberg Media Technologies GmbH" width="170">

ASIO のドライバーで音を鳴らす、小さなプログラム (`lemonteavideo-for-asio.exe`。Windows だけ) です。
LemonTea Video Tool の「出力の方式」で ASIO を選ぶと、アプリがこれを起動して、標準入出力で音と簡単な言葉をやり取りします。

## ライセンスと商標

- **このフォルダのプログラムは [GNU General Public License version 3](LICENSE) です** (ほかのフォルダは Unlicense)。
  Steinberg の ASIO SDK (`sdk/`) を、選べる 2 つのライセンスのうち GPLv3 の方で使っているためです
- アプリの本体とは、別のプログラムです。どちらも相手のコードを使わず、リンクもしません。やり取りは、コマンドラインの引数と標準入出力だけです (下の「やり取りの決まり」)
- `sdk/` のファイルの出どころは [sdk/README.md](sdk/README.md)、ロゴの決まりは [logo/README.md](logo/README.md)
- ASIO is a registered trademark of Steinberg Media Technologies GmbH.

配布物では、このプログラム・GPLv3 の全文・対応するソース (`source.zip`)・説明・ロゴを `asio` フォルダにまとめて入れます。フォルダごと消せば、ASIO だけが選べなくなり、ほかはそのまま動きます。

## 作り方

```
cargo build --release -p lemonteavideo-for-asio
```

- `src/shim.cpp`: SDK のヘッダーを使う所。ドライバーの C++ の関数を、C の関数にするだけ
- `src/driver.rs`: 登録されたドライバー (`HKEY_LOCAL_MACHINE\SOFTWARE\ASIO`) と、その 1 つ
- `src/play.rs`: 鳴らす (スレッドの組み立て・作り直し・見張り)
- `src/proto.rs`・`ring.rs`・`sample.rs`・`window.rs`: やり取り・溜める所・サンプルの形式・窓
- `src/fake.cpp`: 試験用の偽のドライバー。鳴らすはずのものを、そのままファイルに書く。開発用 (デバッグ) のビルドにだけ入る

試験は `cargo test -p lemonteavideo-for-asio`。機器もドライバーも要りません。

## やり取りの決まり

文字は UTF-8、1 行に 1 つ。行の始めの言葉が、その行の種類です。知らない言葉の行は、読み飛ばしてください (足すことがあります)。
意味が変わるときは、最初の行の数字を増やします。

```
lemonteavideo-for-asio list
lemonteavideo-for-asio info  --driver <名前>
lemonteavideo-for-asio panel --driver <名前>
lemonteavideo-for-asio play  --driver <名前> [--rate 48000,44100] [--buffer 256] [--first 0] [--channels 2] [--ahead 4] [--steady]
```

| 引数 | 意味 |
|---|---|
| `--driver` | `list` が出す名前 |
| `--rate` | 望むサンプリングレート。先のものから試し、どれにもできなければ、ドライバーの今のまま |
| `--buffer` | バッファの大きさ (フレーム)。0 は、ドライバーが勧めるもの |
| `--first`・`--channels` | 使う出力の、最初の番号 (0 から) と数 (1〜8)。足りなければ、使える分だけ |
| `--ahead` | 前もってもらっておく長さ (ミリ秒)。バッファの大きさに切り上げる |
| `--steady` | 途切れが続いても、遅れを変えない |

出てくる行 (標準出力):

| 行 | 意味 |
|---|---|
| `lemonteavideo-for-asio 1` | いつも最初。数字は、この決まりの版 |
| `driver <名前>⇥<画面に出す名前>` | `list`: 登録されたドライバー |
| `driver <名前>`・`outputs <数>`・`output <番号> <名前>`・`buffers <最小> <最大> <勧めるもの> <刻み>`・`rates <レート> ...`・`rate <今のレート>` | ドライバーのこと (`info` と `play`。`rates` と `rate` は `info` だけ)。刻みの -1 は、最小の 2 倍ごと。ほかは、刻みの倍数 |
| `open rate= channels= first= buffer= bits= bytes= float= latency=` | `play`: 開いた形式。`latency` は、アプリが音を作ってから聞こえるまで (フレーム)。作り直すと、もう一度出る |
| `started` | 鳴り始めた |
| `need <フレーム>` | この分の音を作って送ってほしい |
| `latency <フレーム>`・`gaps <回数>`・`overload <回数>`・`speed <Hz>`・`nopanel` | 遅れが変わった・間に合わずに途切れた・ドライバーが遅れを知らせた・言っているレートと本当の速さが違う・設定画面がない |
| `follow` | ドライバーの設定画面でバッファの大きさを変えたので、`--buffer` ではなく、ドライバーの勧めるものを使うことにした |
| `error <言葉> <くわしいこと>` | できなかった。このあと、ドライバーを片付けて終わる (返ってこないドライバーもあるので、終わるのを待たずに伝える)。`unknown` 登録がない・`load` 読み込めない・`init` 始められない・`outputs` 出力がない・`format` 知らない形式・`rate`・`buffers`・`start`・`changed <Hz>` レートか出力の数、使うビット数 (`--steady` なら除く) が変わったので開き直してほしい・`stalled` 音を受け取らなくなった・`hung` 返ってこない・`nopanel`・`args` |
| `end` | `list`・`info`・`panel` が、最後までできた |

送る行 (`play` の標準入力。`info`・`panel` は `quit` だけ):

| 行 | 意味 |
|---|---|
| `start` | `open` のあとで。鳴らし始める |
| `pcm <バイト数>` と、続けて f32 (リトルエンディアン) の音 | `need` の分。チャンネルごとに交互に。-1〜1 |
| `panel` | ドライバーの設定画面を開く |
| `quit` | 終わる。標準入力を閉じても同じ |

### 遅れと途切れ

- はじめに `--ahead` の分の無音を溜め、ドライバーのバッファが切り替わるたびに、同じだけを `need` で頼みます。そのため遅れはいつも同じで、「溜めてある分 + ドライバーの言う出力の遅れ」です
- 間に合わなかった分は無音で鳴らし、あとから届いても鳴らしません (順番も遅れも変わりません)。10 秒のうちに 2 回以上間に合わないときだけ、溜める分を 1 バッファずつ増やして `latency` で知らせます (`--steady` なら増やしません)
- ドライバーに作り直しを頼まれたとき (設定画面でバッファの大きさを変えたなど) は、続きから鳴らします
- アプリがいなくなったら、ドライバーを止めてから終わります。設定画面を開いたままなら、閉じてから終わります。ドライバーが返ってこなければ、終わるように言われてから 6 秒 (ドライバーの関数に入ってから 15 秒) で、
  できるだけのことをして、自分から終わります
