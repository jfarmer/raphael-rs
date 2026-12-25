#!/bin/sh
# build.sh <stock|tropical> [name]: builds that solver from `source` for the browser into `site/<name>`.
set -eu
cd "$(dirname "$0")"
name=${2:-$1}
cargo build --release --features "$1" --config ../.cargo/config_wasm.toml
wasm-bindgen --target web --no-typescript --keep-lld-exports --out-dir "site/$name" \
    target/wasm32-unknown-unknown/release/web_bench.wasm
# The app uses -O2.
case $name in none) exit ;; o3) level=-O3 ;; *) level=-O2 ;; esac
wasm-opt $level --enable-threads --enable-bulk-memory --enable-simd --enable-mutable-globals \
    --enable-sign-ext --enable-nontrapping-float-to-int --enable-reference-types --enable-multivalue \
    "site/$name/web_bench_bg.wasm" -o "site/$name/web_bench_bg.wasm"
