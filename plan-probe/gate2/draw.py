"""draw.py <folder with the results of gate 1>: writes crafts.json for the timed run and check.json, fresh crafts for the check that the decisions stay the same."""
import collections,json,os,random,sys
H=os.path.dirname(os.path.abspath(__file__)); sys.path.insert(0,H+'/..'); from read import *
rng=random.Random(20261231); D=load(sys.argv[1],'time',1,1); normal=lambda c:D[c][0]!='charges list'
unused=sorted(c for c,(g,s) in D.items() if any(p.fate in UNUSED for p in s.plans)); without=sorted(c for c,(g,s) in D.items() if not s.plans)
a=[c for c in unused if normal(c)]; b=[c for c in unused if not normal(c)]; picked=[(c,'unused, charges') for c in b]+[(c,'unused, normal') for c in rng.sample(a,120-len(b))]
picked+=[(c,'no plan, normal') for c in rng.sample([c for c in without if normal(c)],30)]+[(c,'no plan, charges') for c in rng.sample([c for c in without if not normal(c)],10)]; rng.shuffle(picked)
json.dump([dict(craft=c,kind=k,group=D[c][0]) for c,k in picked],open(H+'/crafts.json','w'),indent=0); print(collections.Counter((k,D[c][0]) for c,k in picked))
R=os.path.expanduser('~/github/raphael-rs/sessions/'); fresh=collections.defaultdict(list)
for r in map(json.loads,open(R+'2026-12-30-stock-419/data/mac.jsonl')):
    if r['arm']=='tropical' and r['round']==0 and r['craft'] not in D:
        t=r['seconds']; g='10 to 100 ms' if .01<=t<.1 else '0.1 to 1 s' if .1<=t<1 else None
        if g: fresh[g].append(r['craft'])
charges=set(open(R+'2026-12-30-all-recipes-dp-tables/charges.txt').read().split())-set(D)-{'757,70,9700,17300,269,304,100,1,3,1,0,0'}
picked=[dict(craft=c,group=g) for g,n in (('10 to 100 ms',500),('0.1 to 1 s',250)) for c in rng.sample(sorted(fresh[g]),n)]+[dict(craft=c,group='charges list') for c in rng.sample(sorted(charges),250)]
strict=[x['craft'].split(',') for x in picked if x['group']!='charges list']   # no list has crafts that need full quality
picked+=[dict(craft=','.join([*v[:10],'1',v[11]]),group='strict') for v in rng.sample(strict,200)]
rng.shuffle(picked); json.dump(picked,open(H+'/check.json','w'),indent=0); print(len(picked),'fresh crafts for the check')
