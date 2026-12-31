#!/bin/sh
# build.sh: builds the solver of this branch for the browser into `site/solver`.
set -eu
cd "$(dirname "$0")"
cargo build --release --config ../.cargo/config_wasm.toml
wasm-bindgen --target web --no-typescript --keep-lld-exports --out-dir site/solver \
    target/wasm32-unknown-unknown/release/web_bench.wasm
wasm-opt -O2 --enable-threads --enable-bulk-memory --enable-simd --enable-mutable-globals \
    --enable-sign-ext --enable-nontrapping-float-to-int --enable-reference-types --enable-multivalue \
    site/solver/web_bench_bg.wasm -o site/solver/web_bench_bg.wasm
