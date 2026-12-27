#!/bin/bash
# run.sh <shard>: solve each part of the list with each version, in rotating order.
set -uo pipefail
export RAYON_NUM_THREADS=4; i=$1; mkdir -p out parts; split -l 1 -d "recipes/$i.txt" parts/p
run() { [ $1 != new ] && export ONLY=1 || unset ONLY; "bin/$1" "$1" "$2" >> "out/$i.$1" || echo "$1 $2 failed" >> "out/$i.errors"; }
n=0
for p in parts/p*; do
  [ $((n%2)) = 0 ] && order="new only delta delta only new" || order="delta only new new only delta"
  for v in $order; do run $v "$p"; done
  n=$((n+1))
done
wc -l out/*; cat out/*.errors 2>/dev/null; true
