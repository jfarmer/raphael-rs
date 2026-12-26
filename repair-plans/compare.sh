#!/bin/bash
# Time today's table, the full exact table and the compressed exact table twice, in opposite orders.
for main in - 2300 compressed compressed 2300 -; do
  /usr/bin/time -f "memory %M KB" timeout 500 "${2:-./repair-plans}" "$1" time $main - 2>&1 | grep -E "mode_filled|timed|panicked|memory|status"
done
