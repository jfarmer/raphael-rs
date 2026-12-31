"""draw_timed.py <folder with the results of the check> <machines>: writes crafts.json for the timed run.

The crafts with an unused plan and the crafts without one come from the check, so none was used before it. The random crafts come from all
normal crafts, grouped by their time on the Mac, and from the charges list. `weight` is the number of crafts that one of them stands for.
"""
import collections,glob,json,os,random,sys
H=os.path.dirname(os.path.abspath(__file__)); R=os.path.expanduser('~/github/raphael-rs/sessions/'); rng=random.Random(20270102); machines=int(sys.argv[2])
rows=[json.loads(l) for f in sorted(glob.glob(sys.argv[1]+'/**/check-*.jsonl',recursive=True)) for l in open(f)]; rows.sort(key=lambda x:x['craft'])
normal=[x for x in rows if x['group'] in('10 to 100 ms','0.1 to 1 s')]; charges=[x for x in rows if x['group']=='charges list']
unused=lambda x:x['modes']['base']['plans'] and not x['modes']['base']['filled']; none=lambda x:not x['modes']['base']['plans']
take=lambda v,n:[x['craft'] for x in rng.sample(v,min(n,len(v)))]
picked=[]
for kind,v,n in (('unused, normal',[x for x in normal if unused(x)],80),('unused, charges',[x for x in charges if unused(x)],40),('no plan, normal',[x for x in normal if none(x)],60),('no plan, charges',[x for x in charges if none(x)],20)): print(kind,len(v)); picked+=[dict(craft=c,kind=kind,weight=0,sets=6) for c in take(v,n)]
other=[x for x in rows if any(x['modes']['calculated'][k]!=x['modes']['base'][k] for k in('answer','actions','stats','decisions'))]; picked=[x for x in picked if x['craft'] not in {y['craft'] for y in other}]+[dict(craft=x['craft'],kind='other decision',weight=0,sets=6) for x in other]
groups=collections.defaultdict(list)
for r in map(json.loads,open(R+'2026-12-30-stock-419/data/mac.jsonl')):
    if r['arm']=='tropical' and r['round']==0: t=r['seconds']; groups['under 10 ms' if t<.01 else '10 to 100 ms' if t<.1 else '0.1 to 1 s' if t<1 else '1 s and more'].append(r['craft'])
groups['charges list']=sorted(set(open(R+'2026-12-30-all-recipes-dp-tables/charges.txt').read().split()))
for g,n in (('under 10 ms',60),('10 to 100 ms',120),('0.1 to 1 s',120),('1 s and more',25),('charges list',80)): v=sorted(groups[g]); picked+=[dict(craft=c,kind='random, '+g,weight=len(v)/n,sets=2) for c in rng.sample(v,n)]
# Each craft goes to `sets` machines.
for x in picked: x['rounds']=sorted(rng.sample(range(machines),x.pop('sets')))
json.dump(picked,open(H+'/crafts.json','w'),indent=0); print(collections.Counter(x['kind'] for x in picked)); print('crafts per machine',sorted(collections.Counter(r for x in picked for r in x['rounds']).values()))
