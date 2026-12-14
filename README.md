# hibiki

**hibiki** はプログラミング言語 [Kaze](../Kaze) で 100% 実装された Wayland タイリングコンポジタです（`hibiki/` 配下に C ソースファイルはありません）。`wlroots-0.19` + `scenefx-0.4` + `wayland-server` + `xkbcommon` + `libinput` を Kaze の `cinclude` / `extern` / `c_offsetof` で直接呼び出して動作します。

## 主な機能

- **Sway 互換設定ファイル** (`~/.config/hibiki/config`): `output`, `workspace ... output`, `assign`, `for_window`, `set`, `include`, `exec`, `bindsym`, `reload`
- **マルチモニタ・ワークスペース**: 出力ごとの独立ワークスペース表示、フォーカス追従（focus-follows-mouse）、Windows 風スナップ
- **Sway/i3 互換 IPC (`SWAYSOCK` / `I3SOCK`)**: `GET_WORKSPACES`, `GET_TREE`（`__i3_scratch` 対応）, `RUN_COMMAND`, `SUBSCRIBE`, `GET_BINDING_STATE`（Waybar / `swaymsg` 対応）
- **scenefx 視覚効果**: 角丸 (`HIBIKI_CORNER_RADIUS`)、背景ぼかし (`HIBIKI_BLUR`)、ドロップシャドウ (`HIBIKI_SHADOW`)、アプリ別透過 (`HIBIKI_OPACITY_RULES`)
- **デスクトッププロトコル**: `xdg-shell` v5、`xdg-decoration` / `server-decoration`、`wlr-layer-shell` v4、`wlr-screencopy`、`data-control` / `primary-selection`、`text-input-v3` + `input-method-v2`（IME 候補ポップアップ対応）、`virtual-keyboard-v1`、XWayland

## ビルド

事前に隣ディレクトリ `../Kaze` で Kaze コンパイラをビルドしておきます（別の場所にある場合は `KAZE_DIR` または `KAZE_BIN` で指定できます）。

```sh
sh hibiki/build.sh
```

ヘッドレス起動:

```sh
XDG_RUNTIME_DIR=/tmp WLR_BACKENDS=headless WLR_RENDERER=pixman ./hibiki/hibiki
```

## テスト

```sh
HOME=/tmp cargo test --offline --test m17c_config_wm --test m18_multi_output
```

## ライセンス

MIT
