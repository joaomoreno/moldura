#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"
OUT_DIR="$REPO_ROOT/web/wasm"

if [ -d "${HOME:-}/.cargo/bin" ]; then
    export PATH="${HOME}/.cargo/bin:${PATH}"
fi

if ! rustup target list --installed | grep -qx 'wasm32-unknown-unknown'; then
    echo "error: rustup target wasm32-unknown-unknown is not installed." >&2
    echo "Run: rustup target add wasm32-unknown-unknown" >&2
    exit 1
fi

if ! command -v wasm-bindgen >/dev/null 2>&1; then
    echo "error: wasm-bindgen CLI is not installed." >&2
    echo "Run: cargo install wasm-bindgen-cli --locked" >&2
    exit 1
fi

echo "==> Building moldura-wasm (wasm32-unknown-unknown, release + simd128)..."
RUSTFLAGS="-C target-feature=+simd128" \
    cargo build \
        --manifest-path "$REPO_ROOT/Cargo.toml" \
        -p moldura-wasm \
        --target wasm32-unknown-unknown \
        --release

WASM_IN="${CARGO_TARGET_DIR:-$REPO_ROOT/target}/wasm32-unknown-unknown/release/moldura_wasm.wasm"
if [ ! -f "$WASM_IN" ]; then
    echo "error: expected built wasm at $WASM_IN" >&2
    exit 1
fi

mkdir -p "$OUT_DIR"
rm -f "$OUT_DIR"/moldura_wasm*

echo "==> Running wasm-bindgen -> $OUT_DIR..."
wasm-bindgen \
    --target web \
    --out-dir "$OUT_DIR" \
    --no-typescript \
    "$WASM_IN"

if command -v wasm-opt >/dev/null 2>&1; then
    echo "==> Optimizing with wasm-opt -Oz --enable-simd..."
    wasm-opt -Oz --enable-simd "$OUT_DIR/moldura_wasm_bg.wasm" -o "$OUT_DIR/moldura_wasm_bg.wasm"
fi

ls -lh "$OUT_DIR/moldura_wasm.js" "$OUT_DIR/moldura_wasm_bg.wasm"
