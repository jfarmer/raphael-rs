"""sample.py: writes the crafts of the comparison with stock (compare/crafts.txt) and of the timed run (web-bench/crafts.txt).
Normal crafts come from the same random order as reads.jsonl, after place 2,560. No craft is in both files, except the special ones."""
import json,random,run
A='/Users/jesse/github/raphael-rs/sessions/2026-12-28-stock-415/data/web-adversarial.jsonl'
S=run.saved(); order=sorted(S.values(),key=lambda r:r['craft']); random.Random(1).shuffle(order); fresh=order[2561:]
used=set(); timed=[]
for g in range(4):
    v=[r['craft'] for r in fresh if run.group(r['seconds'])==g][:60]; timed+=[(g,c) for c in v]; used|=set(v)
adversarial=sorted({r['craft']+',0,0' for r in map(json.loads,open(A)) if r['version']=='stock' and r['end']=='finished' and r['craft'].endswith(',1') and max(r['seconds'])<60})
timed+=[(4,c) for c in random.Random(2).sample(adversarial,60)]; hit=open(run.H+'/cap.txt').read().split(); timed+=[(5,c) for c in hit]
rest=[r for r in fresh if r['craft'] not in used]; mode=lambda craft,*m:','.join(craft.split(',')[:9]+[str(x) for x in m]); compare=[('normal',r['craft']) for r in rest[:2000]]
MODES=dict(adversarial=(1,0,0),backload=(0,0,1),full=(0,1,0),adversarial_backload=(1,0,1)); easy=[r for r in rest[2000:] if r['seconds']<1]
for i,(name,m) in enumerate(MODES.items()): compare+=[(name,mode(r['craft'],*m)) for r in easy[400*i:400*i+400]]
for c in open(run.H+'/unsolvable.txt').read().split(): compare+=[('unsolvable',mode(c,*m)) for m in[(0,0,0),(0,1,0),(0,0,1),(1,0,0)]]
for c in hit: compare+=[('cap',mode(c,*m)) for m in[(0,0,0),(0,1,0),(0,0,1)]]
for f,v in(('web-bench',timed),('compare',compare)): open(f'{run.H}/../{f}/crafts.txt','w').write(''.join(f'{a} {b}\n' for a,b in v))
import collections; print(len(adversarial),collections.Counter(a for a,_ in timed),collections.Counter(a for a,_ in compare))
