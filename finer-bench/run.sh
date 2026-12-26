#!/bin/bash
# run.sh <shard> <run>...: solve every 13th craft with each run in turn. A run is base, new, or a value of UPDATES.
shard=$1; shift
awk -v s="$shard" 'NR % 13 == s' finer-bench/crafts.txt | while read -r kind craft; do
  for run in "$@"; do
    case $run in
      base | new) program=bin/$run; unset UPDATES ;;
      *) program=bin/new; export UPDATES=$run ;;
    esac
    echo "run $kind $craft $run"
    /usr/bin/time -f "memory %M KB" timeout 400 "$program" "$craft" 2>&1 < /dev/null | grep -E "Contour |Contour\"|Finest|switch|starts|solved|panicked|memory|status"
  done
done
