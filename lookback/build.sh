#!/bin/bash
# build.sh <part> <parts>: build the test program for a part of the versions.
set -e
mkdir -p bin; i=0; git worktree add -q ../v HEAD
while read -r c _; do
  i=$((i+1)); [ $((i % $2)) = "$1" ] || continue
  git -C ../v checkout -q -f "$c"; mkdir -p ../v/raphael-solver/examples; cp lookback/due.rs ../v/raphael-solver/examples/due.rs
  (cd ../v && cargo build --release -q -p raphael-solver --example due 2>&1 | grep -E "^error" -A5 || true)
  if [ ../v/target/release/examples/due -nt ../v/raphael-solver/examples/due.rs ]; then cp ../v/target/release/examples/due "bin/$c"; else echo "no program for $c"; fi
done < lookback/versions.txt
ls bin
