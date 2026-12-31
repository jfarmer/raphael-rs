"""cost.py <results of the check> <results of the timed run>: the calculated number against the 0.3 rule, split by which of them avoids the plan. If both avoid it, the difference is what the calculation costs."""
import collections,glob,json,math,random,statistics as st,sys
rng=random.Random(1); rows={}
for f in glob.glob(sys.argv[1]+'/**/check-*.jsonl',recursive=True):
    for x in map(json.loads,open(f)): rows[x['craft']]=x['modes']
pairs=collections.defaultdict(lambda:collections.defaultdict(list))
for f in sorted(glob.glob(sys.argv[2]+'/**/chrome-*.jsonl',recursive=True)):
    c=collections.defaultdict(dict)
    for x in map(json.loads,open(f)):
        if x['end']=='finished' and not x['kind'].startswith('random'): c[x['craft']][x['version']]=x
    for craft,r in c.items():
        if len(r)<4 or r['base']['kind']=='other decision': continue
        m=rows[craft]; k=r['base']['kind']
        if k.startswith('unused'): k+=': '+{(0,0):'both avoid it',(0,1):'only the calculated number',(1,0):'only the rule',(1,1):'neither'}[bool(m['calculated']['plans']),bool(m['rule']['plans'])]
        elif m['calculated']['estimate'] is not None: k+=', calculated'
        for name in(k,k.split(':')[0]+' (all)'): pairs[name][craft].append(r)
print('| Crafts | Solve | Rule, mean | Calculated − rule, mean [95%] | Median | Geometric mean of the ratios [95%] |\n|---|---|---:|---:|---:|---:|')
for k,c in sorted(pairs.items()):
    for s in(1,0):
        v=[(st.fmean(r['rule']['seconds'][s] for r in x)*1000,st.fmean(r['calculated']['seconds'][s]-r['rule']['seconds'][s] for r in x)*1000,st.fmean(math.log(r['calculated']['seconds'][s]/r['rule']['seconds'][s]) for r in x)) for x in c.values()]
        B=[rng.choices(v,k=len(v)) for _ in range(2000)]; e=lambda i:(lambda z:(z[50],z[1949]))(sorted(st.fmean(y[i] for y in b) for b in B)); d,p=e(1),e(2); pc=lambda q:100*(math.exp(q)-1)
        print(f'| {k} ({len(v)}) | {("first","second")[s]} | {st.fmean(y[0] for y in v):.1f} ms | {st.fmean(y[1] for y in v):+.1f} ms [{d[0]:+.1f}, {d[1]:+.1f}] | {st.median(y[1] for y in v):+.1f} ms | {pc(st.fmean(y[2] for y in v)):+.1f}% [{pc(p[0]):+.1f}, {pc(p[1]):+.1f}] |')
