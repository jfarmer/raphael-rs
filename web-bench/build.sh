#!/bin/sh
# build.sh <version> <checkout>: builds that checkout for the browser into `site/<version>`. Version `stock` uses the stock solver.
set -eu
site=$(cd "$(dirname "$0")" && pwd)/site
if [ "$2" -ef "$site/../.." ]; then :; else cp -r "$site/.." "$2/web-bench"; fi
cd "$2/web-bench"
features=
if [ "$1" = stock ]; then features="--features stock"; fi
cargo build --release --config ../.cargo/config_wasm.toml $features
wasm-bindgen --target web --no-typescript --keep-lld-exports --out-dir "$site/$1" \
    target/wasm32-unknown-unknown/release/web_bench.wasm
wasm-opt -O2 --enable-threads --enable-bulk-memory --enable-simd --enable-mutable-globals \
    --enable-sign-ext --enable-nontrapping-float-to-int --enable-reference-types --enable-multivalue \
    "$site/$1/web_bench_bg.wasm" -o "$site/$1/web_bench_bg.wasm"
