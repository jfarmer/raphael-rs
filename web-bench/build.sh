#!/bin/sh
# build.sh <stock|tropical>: builds that solver from `source` for the browser into `site/<stock|tropical>`.
set -eu
cd "$(dirname "$0")"
cargo build --release --features "$1" --config ../.cargo/config_wasm.toml
wasm-bindgen --target web --no-typescript --keep-lld-exports --out-dir "site/$1" \
    target/wasm32-unknown-unknown/release/web_bench.wasm
wasm-opt -O2 --enable-threads --enable-bulk-memory --enable-simd --enable-mutable-globals \
    --enable-sign-ext --enable-nontrapping-float-to-int --enable-reference-types --enable-multivalue \
    "site/$1/web_bench_bg.wasm" -o "site/$1/web_bench_bg.wasm"
