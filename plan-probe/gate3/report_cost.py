"""report_cost.py <folder>: the time of the calculation in Chrome before and after the change of the parallel steps."""
import collections,glob,json,random,statistics as st,sys
rng=random.Random(1); D=collections.defaultdict(dict); bad=0
for f in glob.glob(sys.argv[1]+'/**/chrome-*.jsonl',recursive=True):
    for x in map(json.loads,open(f)):
        if x['end']=='finished': D[x['kind'],x['craft'],x['round']][x['version']]=x
        else: bad+=1
print('failed pages',bad)
def ci(v): b=sorted(st.fmean(rng.choices(v,k=len(v))) for _ in range(2000)); return f'{st.fmean(v):+.2f} [{b[50]:+.2f}, {b[1949]:+.2f}]'
for kind in sorted({k[0] for k in D}):
    for s in (1,0):
        c=collections.defaultdict(list)
        for (k,craft,_),r in D.items():
            if k==kind and len(r)==2: c[craft].append([[1000*float(r[v]['stats'][s].split(',')[i]) for i in(0,2)]+[1000*r[v]['seconds'][s]] for v in('before','after')])
        mean=lambda v,i:[st.fmean(x[v][i] for x in q) for q in c.values()]; diff=lambda i:[a-b for a,b in zip(mean(1,i),mean(0,i))]
        a,b=mean(0,0),mean(1,0); print(kind,('first','second')[s],len(c),f'crafts: calculation mean {st.fmean(a):.2f} -> {st.fmean(b):.2f} ms, median {st.median(a):.2f} -> {st.median(b):.2f}; difference {ci(diff(0))}; solve {st.fmean(mean(0,2)):.1f} ms, difference {ci(diff(2))}')
