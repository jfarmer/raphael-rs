#!/bin/bash
# run.sh <shard>: solve the crafts with the new version, then those that can differ with the original too.
set -uo pipefail
export RAYON_NUM_THREADS=4; f=recipes/$1.txt; mkdir -p out
bin/new new "$f" > "out/$1.new" || echo "new failed" >> "out/$1.errors"
python3 - "$1" <<'P'
import json,sys
i=sys.argv[1]
X=[json.loads(l) for l in open(f'out/{i}.new') if l.endswith('}\n')]
open(f'out/{i}.list','w').writelines(x['craft']+'\n' for x in X if x['finest'] or x['work'][0]>=1e6)
open(f'out/{i}.again','w').writelines(x['craft']+'\n' for x in X if x['finest'])
P
bin/old old "out/$1.list" > "out/$1.old" || echo "old failed" >> "out/$1.errors"
bin/new new "out/$1.again" > "out/$1.new2"
bin/old old "out/$1.again" > "out/$1.old2"
wc -l out/*; cat out/*.errors 2>/dev/null; true
