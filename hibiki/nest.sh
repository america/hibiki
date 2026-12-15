#!/bin/sh
# 親の hibiki を落とさずに複数モニター構成でネスト起動する確認用スクリプト。
# 使い方: ./hibiki/nest.sh [出力数(既定: 2)]
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/hibiki/hibiki"
OUTPUTS="${1:-2}"
TERM_CMD="${HIBIKI_TERM:-wezterm}"

if [ ! -x "$BIN" ]; then
    echo "nest.sh: $BIN が見つかりません。先に ./hibiki/build.sh を実行してください。" >&2
    exit 1
fi

CONF="$(mktemp /tmp/hibiki_nest_XXXXXX.conf)"
CHILD=""
cleanup() {
    if [ -n "$CHILD" ]; then
        kill "$CHILD" 2>/dev/null || true
    fi
    rm -f "$CONF"
}
trap cleanup EXIT INT TERM

cat > "$CONF" <<EOF
set \$mod Mod1
bindsym \$mod+Return exec $TERM_CMD
bindsym \$mod+Shift+p exec ~/.local/bin/sway-scratchpad-menu
bindsym \$mod+Shift+minus move scratchpad
bindsym \$mod+minus scratchpad show
bindsym \$mod+Shift+space floating toggle
bindsym \$mod+f fullscreen
bindsym \$mod+Shift+q kill
bindsym \$mod+Shift+e exit
bindsym \$mod+1 workspace number 1
bindsym \$mod+2 workspace number 2
bindsym \$mod+3 workspace number 3
EOF

WLR_WL_OUTPUTS="$OUTPUTS" "$BIN" -c "$CONF" &
CHILD=$!
wait "$CHILD"
