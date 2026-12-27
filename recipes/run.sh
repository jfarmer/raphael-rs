#!/bin/bash
set -uo pipefail
mkdir -p out; lscpu | grep -E "Model name|L1d|L2|L3|Thread|Core" | tee out/cpu
export RAYON_NUM_THREADS=4
for v in old new new old; do for hot in 99999999 8; do
  HOT=$hot bin/$v $v recipes/0.txt >> out/$v.$hot
done; done
wc -l out/*
