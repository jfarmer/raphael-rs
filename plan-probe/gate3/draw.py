"""draw.py: writes check.json, the crafts for the check of the decisions of the prototype. None of them was used before, except those of 1 s and more."""
import collections,json,os,random
H=os.path.dirname(os.path.abspath(__file__)); R=os.path.expanduser('~/github/raphael-rs/sessions/'); rng=random.Random(20270101)
used={x['craft'] for x in json.load(open(H+'/../gate1/sample.json'))['crafts']}|{x['craft'] for x in json.load(open(H+'/../gate2/check.json'))}; groups=collections.defaultdict(list)
for r in map(json.loads,open(R+'2026-12-30-stock-419/data/mac.jsonl')):
    if r['arm']=='tropical' and r['round']==0:
        t=r['seconds']; g='under 10 ms' if t<.01 else '10 to 100 ms' if t<.1 else '0.1 to 1 s' if t<1 else '1 s and more'
        if g=='1 s and more' or r['craft'] not in used: groups[g].append(r['craft'])
charges=sorted(set(open(R+'2026-12-30-all-recipes-dp-tables/charges.txt').read().split())-used-{'757,70,9700,17300,269,304,100,1,3,1,0,0'})
picked=[dict(craft=c,group=g) for g,n in (('10 to 100 ms',500),('0.1 to 1 s',250),('1 s and more',25)) for c in rng.sample(sorted(groups[g]),n)]+[dict(craft=c,group='charges list') for c in rng.sample(charges,250)]
pool=[c for g in('10 to 100 ms','0.1 to 1 s') for c in groups[g] if c not in {x['craft'] for x in picked}]
def changed(c,i): v=c.split(','); v[i]='1'; return ','.join(v)
for kind,i in (('strict',10),('adversarial',9)): picked+=[dict(craft=changed(c,i),group=kind) for c in rng.sample(sorted(pool),200)]
rng.shuffle(picked); json.dump(picked,open(H+'/check.json','w'),indent=0); print(collections.Counter(x['group'] for x in picked),{g:len(v) for g,v in groups.items()})
