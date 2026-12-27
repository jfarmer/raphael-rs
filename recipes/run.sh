#!/bin/bash
# run.sh <shard>: solve each part of the list with both versions, in alternating order.
set -uo pipefail
export RAYON_NUM_THREADS=4; i=$1; mkdir -p out parts; split -l 25 -d "recipes/$i.txt" parts/p
run() { "bin/$1" "$1" "$2" >> "out/$i.$1" || echo "$1 $2 failed" >> "out/$i.errors"; }
n=0
for p in parts/p*; do
  if [ $((n%2)) = 0 ]; then run old "$p"; run new "$p"; else run new "$p"; run old "$p"; fi
  n=$((n+1))
done
wc -l out/*; cat out/*.errors 2>/dev/null; true
