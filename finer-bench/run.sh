#!/bin/bash
# run.sh <shard>: solve each craft of the shard with each version in turn.
awk -v s="$1" '$1 == s' finer-bench/crafts.txt | while read -r _ kind craft; do
  if [ "$kind" = slow ]; then runs="base wait1 wait2 wait3"; else runs="base wait1 wait2 wait3 wait3 wait2 wait1 base"; fi
  for run in $runs; do
    echo "run $kind $craft $run"
    FINER_WAIT="${run#wait}" /usr/bin/time -f "memory %M KB" timeout 200 "bin/${run%[0-9]}" "$craft" 2>&1 < /dev/null | grep -E "Contour\"|Finest|finest|solved|panicked|memory|status"
  done
done
