#!/bin/bash
# run.sh <shard>: solve each part of the list with all versions, in an order that rotates.
set -uo pipefail
export RAYON_NUM_THREADS=4; i=$1; mkdir -p out parts; split -l 25 -d "recipes/$i.txt" parts/p
run() {
  case $1 in
    old) bin/old old "$2";;
    beam) bin/new beam "$2";;
    wide) BEAM_WIDTH=1024 bin/new wide "$2";;
    fast) BEAM_GROWTH=4 bin/new fast "$2";;
  esac >> "out/$i.$1" || echo "$1 $2 failed" >> "out/$i.errors"
}
V=(old beam wide fast); n=0
for p in parts/p*; do
  for k in 0 1 2 3; do run "${V[$(((n+k)%4))]}" "$p"; done; n=$((n+1))
done
wc -l out/*; cat out/*.errors 2>/dev/null; true
