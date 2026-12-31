"""draw.py: draws the crafts of gate 1 and writes sample.json. The groups are Tropical's saved times on the Mac (8 threads).
Each craft has the answer and the work counts that the program without the probe gave."""
import collections,json,os,random,re
H=os.path.dirname(os.path.abspath(__file__)); R=os.path.expanduser('~/github/raphael-rs/sessions/'); SEED=20261230; EACH=250
rng=random.Random(SEED); G=collections.defaultdict(list)
for r in map(json.loads,open(R+'2026-12-30-stock-419/data/mac.jsonl')):
    if r['arm']=='tropical' and r['round']==0:
        t=r['seconds']; g='under 10 ms' if t<.01 else '10 to 100 ms' if t<.1 else '0.1 to 1 s' if t<1 else '1 s and more'
        G[g].append(dict(craft=r['craft'],group=g,seconds=t,answer=r['answer'],stats=[int(x) for x in re.findall(r': (\d+)',r['stats'])]))
for r in map(json.loads,open(H+'/../data/plain-charges.jsonl')): s=r['solves'][0]; G['charges list'].append(dict(craft=r['craft'],group='charges list',seconds=None,answer=s['answer'],stats=s['stats']))
saved={r['craft']:r['seconds'] for r in map(json.loads,open(R+'2026-12-30-all-recipes-time/data/mac.jsonl')) if r['list']=='charges' and r['arm']=='zeroed'}
for x in G['charges list']: x['seconds']=saved[x['craft']]
groups={g:dict(crafts=len(v),seconds=round(sum(x['seconds'] for x in v),3)) for g,v in G.items()}
picked=[x for g in sorted(G) for x in rng.sample(sorted(G[g],key=lambda x:x['craft']),min(EACH,len(G[g])))]; rng.shuffle(picked)
json.dump(dict(seed=SEED,groups=groups,crafts=picked),open(H+'/sample.json','w'),indent=0)
for g,v in groups.items(): print(g,v,'picked',sum(x['group']==g for x in picked))
