#!/bin/bash
# run.sh <shard>: solve the crafts at the current prices, then those with a priced table at other prices.
set -uo pipefail
export RAYON_NUM_THREADS=4; i=$1; mkdir -p out
HEART=34 INNOV=8 bin/new 34_8 "recipes/$i.txt" > "out/$i.34_8" || echo "34 8 failed" >> "out/$i.errors"
grep 'table priced' "out/$i.34_8" | sed 's/.*"craft":"\([^"]*\)".*/\1/' > priced.txt
wc -l priced.txt
for bits in 1 2 3; do
  awk -F, -v b=$bits '$9%4==b' priced.txt > part.txt
  [ -s part.txt ] || continue
  hs="22 26 34 44 60"; qs="0 4 8 12 18 26"
  [ $bits = 1 ] && qs=8; [ $bits = 2 ] && hs=34
  [ $bits = 3 ] && { hs="26 34 44 60"; qs="4 8 12 18"; }
  for h in $hs; do for q in $qs; do
    [ $h.$q = 34.8 ] && continue
    HEART=$h INNOV=$q bin/new ${h}_$q part.txt >> "out/$i.${h}_$q" || echo "$h $q failed" >> "out/$i.errors"
  done; done
done
wc -l out/*; cat out/*.errors 2>/dev/null; true
