#!/bin/bash
set -euo pipefail
version=$1
source_dir="$RUNNER_TEMP/build-$version"
output="$PWD/dist/$version"
python3 -B solver-bench/prepare.py "$version" "$source_dir"
cd "$source_dir"
cargo build --release --lib --locked -p solver-bench --config .cargo/config_wasm.toml
wasm-bindgen --target web --no-typescript --keep-lld-exports --out-dir "$output" \
  target/wasm32-unknown-unknown/release/solver_bench.wasm
wasm-opt -O2 --enable-threads --enable-bulk-memory --enable-simd --enable-mutable-globals \
  --enable-sign-ext --enable-nontrapping-float-to-int --enable-reference-types --enable-multivalue \
  "$output/solver_bench_bg.wasm" -o "$output/solver_bench_bg.wasm"
sha256sum "$output/solver_bench_bg.wasm"
