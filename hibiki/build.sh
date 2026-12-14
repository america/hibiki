#!/bin/sh
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

KAZE_DIR="${KAZE_DIR:-$ROOT/../Kaze}"
KAZE_BIN="${KAZE_BIN:-$KAZE_DIR/target/debug/kaze}"

# Stage 1（selfhost 製コンパイラ）をブートストラップする。
# KAZE_BIN は Stage 0（target/debug/kaze）でも既存の Stage 1 / Stage 2 でもよい。
STAGE1="$(mktemp /tmp/kaze_m16d_stage1_XXXXXX)"
trap 'rm -f "$STAGE1"' EXIT INT TERM
"$KAZE_BIN" "$KAZE_DIR/selfhost/main.kz" -o "$STAGE1"

wayland-scanner server-header \
    /usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml \
    hibiki/xdg-shell-protocol.h

# cinclude の探索は -I だけ（use と違って .kz の隣は見ない。M16c 設計 D2）。
# gcc 内蔵ヘッダ（stddef.h 等）のために gcc 自身の include を 1 本足す。
GCCINC="$(gcc -print-file-name=include)"

(cd "$KAZE_DIR" && "$STAGE1" "$ROOT/hibiki/main.kz" \
    -I "$ROOT/hibiki" \
    -I /usr/include/scenefx-0.4 \
    -I /usr/include/wlroots-0.19 \
    -I /usr/include/pixman-1 \
    -I /usr/include/libdrm \
    -I "$GCCINC" \
    -I /usr/local/include \
    -I /usr/include \
    -D WLR_USE_UNSTABLE \
    -D _GNU_SOURCE \
    --pkg-config scenefx-0.4 \
    --pkg-config wlroots-0.19 \
    --pkg-config wayland-server \
    --pkg-config xkbcommon \
    --pkg-config libinput \
    -o "$ROOT/hibiki/hibiki")
