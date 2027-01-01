# vendor

外のクレートのソースを写して、少しだけ変えたもの (`Cargo.toml` の `[patch.crates-io]` で使う)。

## egui-wgpu 0.38.1

元: <https://github.com/emilk/egui/tree/main/crates/egui-wgpu> (MIT OR Apache-2.0。ここでは MIT で使う。`LICENSE-MIT`)

変えた所: `src/winit.rs` に `CONFIGURE_GUARD` を足し、`Surface::configure` をその中で呼ぶ。
画面のサーフェスを設定する間に、合成のスレッドが同じ GPU に仕事を出すと wgpu が失敗にするので、その間だけ待たせるため
(遅い GPU で再生中に新しい窓を開くと落ちた)。

変えた所 (2): 画面の装置を失ったとき (GPU のリセットなど) に、パニックで落ちずに別の装置を開き直して描き続ける (`DEVICE_RECOVERY` を決めたアプリだけ)。

- `src/lib.rs`: `DeviceRecovery`・`RenderState::reopen` (選ぶ順にアダプターを試し、動くか確かめる)
- `src/renderer.rs`: egui の持つテクスチャの中身を覚えておき (`kept`)、新しい装置に送り直す (`rebuild`)。書けなければ `failed`
- `src/winit.rs`: 装置を失ったことを知り (`watch_device`)、描く前に開き直す (`recover`)。ほかの窓のサーフェスは、その窓を描くときに作り直す
- `Cargo.toml`: `pollster`
- `src/winit.rs` の先頭: 使わない機能 (`windows-present-above-child-windows`) の警告を消す
- スクリーンショットの読み戻しを待つスレッド (0.38.1 で増えた `readback_waiter`) も、開き直すときに捨てる (失った装置を待ち続けないように)

変えた所 (3): 画面の空き (スワップチェーンの、待つためのオブジェクト) を、アプリが先に待てるようにする (`FRAME_PACER` を決めたアプリだけ。Windows の DirectX 12)。
待ってから入力を読む順にして、画面の遅れを減らすため (`lemonteavideo-ui` の `pace.rs`)。

- `src/winit.rs`: `FramePacer`・`FRAME_PACER`・`SurfaceState::pacer`。描くところ (`paint_and_update_textures`) で、空きを待つのと、画面に渡したことを知らせる

egui を新しい版に上げるときは、同じ版の egui-wgpu を写し直して、`LemonTea Video Tool` と書いた所を全部移す。
`git merge-file -p <ここのファイル> <元の古い版> <元の新しい版>` で突き合わせると早い (元は `~/.cargo/registry/src` にある)。
