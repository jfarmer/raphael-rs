#!/bin/bash
# run.sh <shard>: solve each part of the list with each version, in rotating order. Crafts without Heart and Soul do not differ between `new` and `nosplit`.
set -uo pipefail
export RAYON_NUM_THREADS=4; i=$1; mkdir -p out parts; split -l 25 -d -a 3 "recipes/$i.txt" parts/p
run() { "bin/$1" "$1" "$2" >> "out/$i.$1" || echo "$1 $2 failed" >> "out/$i.errors"; }
n=0
for p in parts/p*; do
  awk -F, '$9 % 2' "$p" > heart.txt
  case $((n%3)) in 0) order="old new nosplit";; 1) order="new nosplit old";; *) order="nosplit old new";; esac
  for v in $order; do
    if [ $v != nosplit ]; then run $v "$p"; elif [ -s heart.txt ]; then run $v heart.txt; fi
  done
  n=$((n+1))
done
wc -l out/*; cat out/*.errors 2>/dev/null; true
