#!/bin/bash
# run.sh <shard>: solve each part of the list with each version, in rotating order.
set -uo pipefail
export RAYON_NUM_THREADS=4; i=$1; mkdir -p out parts; split -l 25 -d -a 3 "recipes/$i.txt" parts/p
run() { "bin/$1" "$1" "$2" >> "out/$i.$1" || echo "$1 $2 failed" >> "out/$i.errors"; }
n=0
for p in parts/p*; do
  case $((n%3)) in 0) order="old new count";; 1) order="new count old";; *) order="count old new";; esac
  for v in $order; do run $v "$p"; done
  n=$((n+1))
done
wc -l out/*; cat out/*.errors 2>/dev/null; true
