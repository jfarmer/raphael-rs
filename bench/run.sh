#!/bin/bash
# run.sh <shard>: solve each part of the list with each version, in rotating order.
set -uo pipefail
export RAYON_NUM_THREADS=4; i=$1; mkdir -p out parts; split -l 7 -d "bench/$i.txt" parts/p
v=(today three derived noslow); n=0
for p in parts/p*; do
  for k in 0 1 2 3; do
    x=${v[$(((n+k)%4))]}; b=$x; [ "$x" = again ] && b=today
    "bin/$b" "$x" "$p" >> "out/$i.$x" || echo "$x $p failed" >> "out/$i.errors"
  done
  n=$((n+1))
done
wc -l out/*; cat out/*.errors 2>/dev/null; true
