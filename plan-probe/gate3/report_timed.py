"""report_timed.py <folder>: paired log ratios per craft against the base in Chrome, and the total time of a random sample."""
import collections,glob,json,math,random,statistics as st,sys
rng=random.Random(1); V=('calculated','rule','again'); jobs={}; failed=collections.Counter(); differ=collections.Counter(); examples=[]; pages=collections.Counter()
for f in sorted(glob.glob(sys.argv[1]+'/**/chrome-*.jsonl',recursive=True)):
    c=collections.defaultdict(dict)
    for x in map(json.loads,open(f)): c[x['craft'],x['kind']][x['version']]=x; pages[x['version']]+=1
    keep=[]
    for (craft,kind),r in c.items():
        for v,x in r.items():
            if x['end']!='finished': failed[v,x['end'][:60].replace('\n',' ')]+=1; examples.append((v,craft,f[-15:],x['end'][-300:]))
        if len(r)<4 or any(x['end']!='finished' for x in r.values()): continue
        b=r['base']; short=lambda a:a.split(',')[:3]
        for v in V:
            for name,same in (('quality, steps or duration',short(b['answers'][1])==short(r[v]['answers'][1])),('actions',b['answers'][1]==r[v]['answers'][1]),('work counts',b['stats'][1]==r[v]['stats'][1])):
                if not same: differ[v,name,craft]+=1
        keep.append(r)
    jobs[f]=keep
print(len(jobs),'machines',collections.Counter(j[0]['base']['cpu'] for j in jobs.values() if j),'threads',{x['threads'] for j in jobs.values() for r in j for x in r.values()}); print('pages',dict(pages),'failed',dict(failed)); [print('  ',e) for e in examples]
print('other results (version, what, craft): machines'); [print('  ',*k,n) for k,n in sorted(differ.items())]
ends=lambda b:(sorted(b)[50],sorted(b)[1949]); pc=lambda v:100*(math.exp(v)-1)
def boot(kind,f):
    g=[[f(r) for r in j if r['base']['kind']==kind] for j in jobs.values()]; g=[x for x in g if x]
    return [y for x in g for y in x],[[y for x in rng.choices(g,k=len(g)) for y in rng.choices(x,k=len(x))] for _ in range(2000)]
print('\n| Crafts | Solve | Version | Geometric mean of the ratios [95%] | Mean time, base | Mean difference [95%] | Of the total |\n|---|---|---|---:|---:|---:|---:|')
for kind in ('unused, normal','unused, charges','no plan, normal','no plan, charges'):
    n=len({r['base']['craft'] for j in jobs.values() for r in j if r['base']['kind']==kind})
    for s in (1,0):
        for v in V:
            a,b=boot(kind,lambda r:(r['base']['seconds'][s],r[v]['seconds'][s])); ratio=lambda z:st.fmean(math.log(y/x) for x,y in z); diff=lambda z:1000*st.fmean(y-x for x,y in z)
            lo,hi=ends([ratio(z) for z in b]); dl,dh=ends([diff(z) for z in b]); base=1000*st.fmean(x for x,_ in a); print(f'| {kind} ({n}) | {("first","second")[s]} | {v} | {pc(ratio(a)):+.1f}% [{pc(lo):+.1f}, {pc(hi):+.1f}] | {base:.1f} ms | {diff(a):+.1f} ms [{dl:+.1f}, {dh:+.1f}] | {100*diff(a)/base:+.1f}% |')
print('\nCrafts with other decisions, second solve, median of the machines in ms')
for craft in sorted({r['base']['craft'] for j in jobs.values() for r in j if r['base']['kind']=='other decision'}):
    x=[r for j in jobs.values() for r in j if r['base']['craft']==craft and r['base']['kind']=='other decision']; print('  ',craft,len(x),'machines',{v:round(1000*st.median(r[v]['seconds'][1] for r in x),1) for v in('base',)+V})
def total(kinds,s):
    """The weighted totals of each version. The mean of the machines of a craft counts, and the bootstrap draws crafts in each group."""
    groups=[]
    for kind in kinds:
        c=collections.defaultdict(list)
        for j in jobs.values():
            for r in j:
                if r['base']['kind']==kind: c[r['base']['craft']].append(r)
        groups.append([(x[0]['base']['weight'],[st.fmean(r[v]['seconds'][s] for r in x) for v in('base',)+V]) for x in c.values()])
    def add(gs): return [sum(sum(t[i] for _,t in g)/len(g)*W for g,W in gs) for i in range(4)]
    planned={'random, under 10 ms':60,'random, 10 to 100 ms':120,'random, 0.1 to 1 s':120,'random, 1 s and more':25,'random, charges list':80}; W=[g[0][0]*planned[k] for g,k in zip(groups,kinds)]
    whole=[k=='random, 1 s and more' for k in kinds]; draws=[add([(g if a else rng.choices(g,k=len(g)),w) for g,w,a in zip(groups,W,whole)]) for _ in range(2000)]
    return add(list(zip(groups,W))),draws,sum(W)
N=['random, under 10 ms','random, 10 to 100 ms','random, 0.1 to 1 s','random, 1 s and more']
print('\n| Random sample, weighted | Crafts it stands for | Solve | Base [95%] | '+' | '.join(V)+' |\n|---|---:|---|---:|'+'---:|'*3)
for name,kinds in [(k,[k]) for k in N]+[('all normal',N),('charges list',['random, charges list'])]:
    for s in (1,0):
        a,b,w=total(kinds,s); lo,hi=ends([x[0] for x in b]); cell=[]
        for i in (1,2,3): d=[x[i]-x[0] for x in b]; p=[100*(x[i]/x[0]-1) for x in b]; cell.append(f'{a[i]-a[0]:+.1f} s [{ends(d)[0]:+.1f}, {ends(d)[1]:+.1f}], {100*(a[i]/a[0]-1):+.2f}% [{ends(p)[0]:+.2f}, {ends(p)[1]:+.2f}]')
        print(f'| {name} | {w:.0f} | {("first","second")[s]} | {a[0]:.0f} s [{lo:.0f}, {hi:.0f}] | '+' | '.join(cell)+' |')
