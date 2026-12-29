#!/bin/bash
# run.sh <shard>: solve each part of the list with each pair of prices, in rotating order. An X counts the uses of that action.
set -uo pipefail
export RAYON_NUM_THREADS=4; i=$1; mkdir -p out parts; split -l 4 -d -a 3 "recipes/$i.txt" parts/p
modes=(merged 34/8 26/8 44/8 34/4 34/12 34/18 44/12 26/4 X/8 X/12 34/X X/X); n=0; count=${#modes[@]}
run() {
  export HEART=${1%/*} INNOVATION=${1#*/}; name=${1/\//-}; program=priced; [ "$1" = merged ] && program=merged
  "bin/$program" "$name" "$2" >> "out/$i.$name" || echo "$1 $2 failed" >> "out/$i.errors"
}
for p in parts/p*; do
  for ((k = 0; k < count; k++)); do run "${modes[$(((n * 5 + k) % count))]}" "$p"; done
  n=$((n+1))
done
wc -l out/*; cat out/*.errors 2>/dev/null; true
