#!/bin/sh
set -eu
cd "$(dirname "$0")"
export PATH="$(dirname "$(rustup which --toolchain 1.100.1 rustc)"):$PWD/target/tools/bin:$PATH"
cargo build --locked --target wasm32-unknown-unknown
wasm-bindgen --target web --no-typescript --out-name app --out-dir target/site target/wasm32-unknown-unknown/debug/kodrik_gpui.wasm
cp web/* target/site/
