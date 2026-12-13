#!/usr/bin/env bash
# Builds the npm/JSR package into bindings/wasm/pkg.
set -euo pipefail
cd "$(dirname "$0")"
export CARGO_PROFILE_RELEASE_OPT_LEVEL=s CARGO_PROFILE_RELEASE_PANIC=abort
cargo build --release --locked -p sqlrender-wasm --target wasm32-unknown-unknown
rm -rf pkg
wasm-bindgen --target web --out-dir pkg --out-name sqlrender_wasm \
  ../../target/wasm32-unknown-unknown/release/sqlrender_wasm.wasm
cp js/index.js js/index.d.ts package.json README.md pkg/
