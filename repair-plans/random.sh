#!/bin/bash
# Time today's tables and the switch to the compressed table on every 12th random craft, starting at line $1.
awk -v s="$1" 'NR % 12 == s' repair-plans/random.txt | while read -r kind craft; do
  for main in - due due -; do
    echo "craft $kind $craft"
    /usr/bin/time -f "memory %M KB" timeout 240 ./bin/repair-plans "$craft" time $main - 2>&1 < /dev/null | grep -E "finer|mode_filled|timed|panicked|memory|status"
  done
done
