#!/usr/bin/env bash
# Build the GPUI wasm bundle and the JS glue into ./dist
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

TARGET=wasm32-unknown-unknown
WASM="target/$TARGET/release/camelup_web.wasm"

cargo rustc -p camelup-web --target "$TARGET" --release -- -C link-arg=-zstack-size=8388608

mkdir -p dist
wasm-bindgen "$WASM" --target web --no-typescript --out-dir dist --out-name camelup
cp web/index.html dist/index.html
cp web/debug.html dist/debug.html

ls -lh dist
