#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/home/dev/.cache/moldura-target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"

ARTIFACTS_DIR="${MOLDURA_ARTIFACTS_DIR:-$REPO_ROOT/test-artifacts}"
mkdir -p "$ARTIFACTS_DIR/screenshots/web" "$ARTIFACTS_DIR/recordings"

TMP_ROOT="$(mktemp -d)"
DATA_DIR="$TMP_ROOT/data"
RUN_DIR="$TMP_ROOT/run"
PIN_DATA_DIR="$TMP_ROOT/pin-data"
PIN_RUN_DIR="$TMP_ROOT/pin-run"
mkdir -p "$DATA_DIR" "$RUN_DIR" "$PIN_DATA_DIR" "$PIN_RUN_DIR"

WEB_PID=""
PIN_WEB_PID=""

cleanup() {
    set +e
    for pid in "$WEB_PID" "$PIN_WEB_PID"; do
        if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    rm -rf "$TMP_ROOT"
}
trap cleanup EXIT INT TERM

wait_for_http() {
    local url="$1"
    local tries=60
    while [ "$tries" -gt 0 ]; do
        if curl -sf "$url" >/dev/null 2>&1; then
            return 0
        fi
        sleep 0.1
        tries=$((tries - 1))
    done
    echo "Timed out waiting for $url" >&2
    return 1
}

echo "==> 1/3 Running Web UI unit tests..."
node --experimental-default-type=module --test "$REPO_ROOT/tests/web/unit/"*.test.mjs

echo "==> 2/3 Running Web UI integration tests..."
npx --prefix "$REPO_ROOT/tests/visual" playwright test \
    --config="$REPO_ROOT/tests/visual/playwright.integration.config.mjs"

echo "==> 3/3 Building moldura-web and running live Web UI E2E tests..."
(cd "$REPO_ROOT" && cargo build --bin moldura-web)
WEB_BIN="$CARGO_TARGET_DIR/debug/moldura-web"

printf 'ok\n' > "$RUN_DIR/data-status"
printf '{"state":"connected","interface":"eth0","ip":"192.168.1.42","hostname":"moldura"}\n' > "$RUN_DIR/network.json"
printf '{"width":800,"height":480,"rotation_deg":0}\n' > "$RUN_DIR/display.json"
printf 'ok\n' > "$PIN_RUN_DIR/data-status"
printf '{"state":"connected","interface":"eth0","ip":"192.168.1.42","hostname":"moldura"}\n' > "$PIN_RUN_DIR/network.json"

WEB_PORT="${MOLDURA_WEB_TEST_PORT:-18086}"
PIN_PORT="${MOLDURA_WEB_TEST_PIN_PORT:-18087}"
WEB_URL="http://127.0.0.1:${WEB_PORT}"
PIN_WEB_URL="http://127.0.0.1:${PIN_PORT}"

MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
MOLDURA_HTTP_PORT="$WEB_PORT" \
MOLDURA_DISABLE_MDNS=1 \
    "$WEB_BIN" >"$TMP_ROOT/web.log" 2>&1 &
WEB_PID="$!"
wait_for_http "$WEB_URL/api/status"

MOLDURA_DATA_DIR="$PIN_DATA_DIR" \
MOLDURA_RUN_DIR="$PIN_RUN_DIR" \
MOLDURA_HTTP_PORT="$PIN_PORT" \
MOLDURA_ADMIN_PIN="2468" \
MOLDURA_DISABLE_MDNS=1 \
    "$WEB_BIN" >"$TMP_ROOT/pin-web.log" 2>&1 &
PIN_WEB_PID="$!"
wait_for_http "$PIN_WEB_URL/api/session"

MOLDURA_WEB_URL="$WEB_URL" \
MOLDURA_PIN_WEB_URL="$PIN_WEB_URL" \
MOLDURA_ADMIN_PIN="2468" \
MOLDURA_ARTIFACTS_DIR="$ARTIFACTS_DIR" \
    npx --prefix "$REPO_ROOT/tests/visual" playwright test \
    --config="$REPO_ROOT/tests/visual/playwright.config.mjs"

echo "==> All Web UI unit, integration, and E2E tests passed!"
