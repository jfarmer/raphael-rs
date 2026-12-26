#!/bin/bash
# Solve one craft with each choice of tables: today's, a full exact table, the repair plans, both, and the repair plans within today's limit.
for mode in "- -" "2300 -" "- 1400" "2300 1400" "- 536"; do
  /usr/bin/time -f "memory %M KB" timeout 400 "${2:-./repair-plans}" "$1" time $mode 2>&1 | grep -E "mode_table|timed|panicked|memory|status"
done
