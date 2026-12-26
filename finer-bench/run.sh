#!/bin/bash
# run.sh <shard>: solve each craft of the shard with each version in turn.
awk -v s="$1" '$1 == s' finer-bench/crafts.txt | while read -r _ kind craft; do
  if [ "$kind" = slow ]; then runs="prev new"; else runs="base prev new new prev base"; fi
  for run in $runs; do
    echo "run $kind $craft $run"
    /usr/bin/time -f "memory %M KB" timeout 200 "bin/$run" "$craft" 2>&1 < /dev/null | grep -E "Contour\"|Finest|finest|solved|panicked|memory|status"
  done
done
