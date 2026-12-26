#!/bin/sh
set -eu

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"

DEV_TMP="$(mktemp -d "${TMPDIR:-/tmp}/moldura-dev.XXXXXX")"
MOLDURA_DATA_DIR="$DEV_TMP/data"
MOLDURA_RUN_DIR="$DEV_TMP/run"
mkdir -p "$MOLDURA_DATA_DIR" "$MOLDURA_RUN_DIR"

cat > "$MOLDURA_RUN_DIR/network.json" <<'EOF'
{"state":"connected","interface":"eth0","ip":"127.0.0.1","hostname":"moldura"}
EOF

export MOLDURA_DATA_DIR
export MOLDURA_RUN_DIR
export MOLDURA_HTTP_PORT="${MOLDURA_HTTP_PORT:-8080}"
export MOLDURA_DISABLE_MDNS=1

WEB_PID=""
DISPLAY_PID=""

cleanup() {
    trap - EXIT INT TERM
    if [ -n "$DISPLAY_PID" ] && kill -0 "$DISPLAY_PID" 2>/dev/null; then
        kill "$DISPLAY_PID" 2>/dev/null || true
    fi
    if [ -n "$WEB_PID" ] && kill -0 "$WEB_PID" 2>/dev/null; then
        kill "$WEB_PID" 2>/dev/null || true
    fi
    wait 2>/dev/null || true
    rm -rf "$DEV_TMP"
}
trap cleanup EXIT INT TERM

cd "$REPO_ROOT"

echo "Building moldura-web and moldura-display ..."
cargo build -p moldura-web -p moldura-display

TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
WEB_BIN="$TARGET_DIR/debug/moldura-web"
DISPLAY_BIN="$TARGET_DIR/debug/moldura-display"

echo "Starting Moldura dev environment:"
echo "  MOLDURA_DATA_DIR=$MOLDURA_DATA_DIR"
echo "  MOLDURA_RUN_DIR=$MOLDURA_RUN_DIR"
echo "  Web UI: http://127.0.0.1:${MOLDURA_HTTP_PORT}"

"$WEB_BIN" &
WEB_PID=$!

"$DISPLAY_BIN" --desktop --size 800x480 &
DISPLAY_PID=$!

wait "$WEB_PID" "$DISPLAY_PID"
