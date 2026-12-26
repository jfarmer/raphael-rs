#!/bin/bash
# run.sh <shard>: solve the crafts of the shard with every version.
export RAYON_NUM_THREADS=4; mkdir -p out
while read -r c _; do
  [ -x "bin/$c" ] && timeout 900 "bin/$c" "$c" "lookback/$1.txt" 2>>"out/$1.err" >> "out/$1.jsonl"
done < lookback/versions.txt
wc -l "out/$1.jsonl"; tail -c 500 "out/$1.err"; true
