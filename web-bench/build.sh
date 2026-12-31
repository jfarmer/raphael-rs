#!/bin/sh
# build.sh <version> <output>: builds the solver of this checkout for the browser into `<output>/<version>`.
set -eu
out=$(mkdir -p "$2/$1" && cd "$2/$1" && pwd)
cd "$(dirname "$0")"
cargo build --release --config ../.cargo/config_wasm.toml
wasm-bindgen --target web --no-typescript --keep-lld-exports --out-dir "$out" \
    target/wasm32-unknown-unknown/release/web_bench.wasm
wasm-opt -O2 -g --enable-threads --enable-bulk-memory --enable-simd --enable-mutable-globals \
    --enable-sign-ext --enable-nontrapping-float-to-int --enable-reference-types --enable-multivalue \
    "$out/web_bench_bg.wasm" -o "$out/web_bench_bg.wasm"
