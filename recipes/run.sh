#!/bin/bash
set -uo pipefail
mkdir -p out; lscpu | grep -E "Model name|L1d|L2|L3|Thread|Core" | tee out/cpu
for t in 4 2 1; do for hot in all 256; do
  export RAYON_NUM_THREADS=$t
  if [ $hot = all ]; then HOT=99999999 bin/new $t recipes/0.txt > out/$t.all; else HOT=$hot bin/new $t recipes/0.txt > out/$t.$hot; fi
done; done
wc -l out/*
