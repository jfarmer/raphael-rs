#!/bin/sh
# Build the program of each version in its own folder. The third column of versions.txt is SMALL_LAYER.
set -e
export RUSTFLAGS=-Ctarget-cpu=x86-64-v2
mkdir -p program
probe=$PWD/label-probe
while read -r name commit limit; do
    git worktree add -q "../$name" "$commit"
    cp -r "$probe" "../$name/"
    file="../$name/raphael-solver/src/tropical/layer.rs"
    sed -i "s/SMALL_LAYER: usize = 1 << 15;/SMALL_LAYER: usize = $limit;/" "$file"
    grep "SMALL_LAYER: usize = $limit;" "$file"
    (cd "../$name/label-probe" && rustup toolchain install > /dev/null && cargo build --release)
    cp "../$name/label-probe/target/release/label-probe" "program/$name"
done < label-probe/versions.txt
sha256sum program/*
