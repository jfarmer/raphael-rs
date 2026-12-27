#!/bin/bash
# run.sh <shard>: solve each part of the list with each version, in rotating order.
set -uo pipefail
export RAYON_NUM_THREADS=4; i=$1; mkdir -p out parts; split -l 1 -d "recipes/$i.txt" parts/p
run() { "bin/$1" "$1" "$2" >> "out/$i.$1" || echo "$1 $2 failed" >> "out/$i.errors"; }
n=0
for p in parts/p*; do
  case $((n%4)) in 0) order="old beam finer new";; 1) order="beam new old finer";; 2) order="new finer beam old";; 3) order="finer old new beam";; esac
  for v in $order; do run $v "$p"; done
  n=$((n+1))
done
wc -l out/*; cat out/*.errors 2>/dev/null; true
