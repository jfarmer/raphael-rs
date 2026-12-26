#!/bin/bash
# Time today's table, the switch to the compressed exact table, and that table from the start, in opposite orders.
for main in - due compressed compressed due -; do
  /usr/bin/time -f "memory %M KB" timeout 500 "${2:-./repair-plans}" "$1" time $main - 2>&1 | grep -E "finer|mode_filled|timed|panicked|memory|status"
done
