"""analyze.py <folder with results-*.jsonl>: the second solve of each craft, as paired log ratios with bootstrap intervals that resample machines and then crafts."""
import collections,glob,json,math,random,statistics as st,sys
sys.path.insert(0,sys.path[0]+'/../bench-reads'); import run
NAMES=['under 10 ms','10 to 100 ms','0.1 to 1 s','1 s and more']; PAIRS=[('needed','base'),('skip','base'),('base-again','base'),('needed','base-again'),('skip','base-again')]
S=run.saved(); T=[sum(r['seconds'] for r in S.values() if run.group(r['seconds'])==g) for g in range(4)]; C=[sum(run.group(r['seconds'])==g for r in S.values()) for g in range(4)]
jobs=collections.defaultdict(lambda:collections.defaultdict(dict)); ends=collections.Counter()
for f in sorted(glob.glob(sys.argv[1]+'/**/results-*.jsonl',recursive=True)):
    for r in map(json.loads,open(f)): jobs[r['job']][r['craft']][r['version']]=r; ends[r['group'],r['version'],r['end'][:60]]+=1
print('ends:',{k:v for k,v in ends.items() if k[2]!='finished'} or 'all finished',sum(ends.values()),'pages; machines',collections.Counter((r['cpu'],r['cpus'],r['threads']) for j in jobs.values() for c in j.values() for r in c.values()))
good={j:[c for c in v.values() if len(c)==4 and all(r['end']=='finished' for r in c.values())] for j,v in jobs.items()}
all_=[c for v in good.values() for c in v]; print(len(all_),'crafts with all four versions')
wrong=[c['base']['craft'] for c in all_ if len({(a,*s[:2]) for r in c.values() for a,s in zip(r['answers'],r['stats'])})!=1]; print('crafts with another answer or search:',wrong)
second=lambda r:r['seconds'][1]; later=lambda r:st.median(r['seconds'][1:]); rng=random.Random(3)
def boots(keep,n=4000):
    g=[[c for c in v if keep(c)] for v in good.values()]; g=[x for x in g if x]
    return [[c for x in rng.choices(g,k=len(g)) for c in rng.choices(x,k=len(x))] for _ in range(n)]
def span(v): v=sorted(v); return v[len(v)//40],v[-len(v)//40]
def change(x): return f'{100*(math.exp(x)-1):+.1f}%'
B=[boots(lambda c,g=g:c['base']['group']==g) for g in range(4)]; G=[[c for c in all_ if c['base']['group']==g] for g in range(4)]
for title,f in(('second solve',second),('median of all solves after the first',later)):
    print(f'\n== {title}')
    for a,b in PAIRS:
        print(f'{a} against {b}')
        for g,n in enumerate(NAMES):
            m=lambda v:st.fmean(math.log(f(c[a])/f(c[b])) for c in v); d=lambda v:sum(f(c[a])-f(c[b]) for c in v)/sum(f(c[b]) for c in v); lo,hi=span([m(x) for x in B[g]]); l2,h2=span([d(x) for x in B[g]])
            ms=[1000*(f(c[a])-f(c[b])) for c in G[g]]
            print(f'  {n:13}{len(G[g]):4} crafts, mean ratio {change(m(G[g]))} [{change(lo)}, {change(hi)}], median {st.median(1000*f(c[b]) for c in G[g]):8.1f} -> {st.median(1000*f(c[a]) for c in G[g]):8.1f} ms, median difference {st.median(ms):+.1f} ms | sum {sum(f(c[b]) for c in G[g]):7.2f} -> {sum(f(c[a]) for c in G[g]):7.2f} s {100*d(G[g]):+.1f}% [{100*l2:+.1f}, {100*h2:+.1f}]')
        # Chrome seconds of all crafts of a group: mean of the sample x number of crafts.
        w=lambda v,x:sum(C[g]*st.fmean(f(c[x]) for c in v[g]) for g in range(4)); r=[[B[g][i] for g in range(4)] for i in range(4000)]; dd=[w(x,a)-w(x,b) for x in r]; pp=[100*(w(x,a)/w(x,b)-1) for x in r]; x,y=w(G,a),w(G,b)
        print(f'  weighted to {sum(C)} crafts: {y:.0f} -> {x:.0f} s, {x-y:+.0f} s [{span(dd)[0]:+.0f}, {span(dd)[1]:+.0f}], {100*(x/y-1):+.1f}% [{span(pp)[0]:+.1f}, {span(pp)[1]:+.1f}]')
print('\n== phases of the second solve, share of the sum (graph, table, step table, search, rest) and median ms')
for g,n in enumerate(NAMES):
    for v in('base','needed','skip'):
        R=[c[v] for c in G[g] if len(c[v]['phases'][1])==4]; t=sum(second(r) for r in R); p=[sum(r['phases'][1][i] for r in R) for i in range(4)]; p.append(t-sum(p))
        print(f'  {n:13}{v:8}'+' '.join(f'{x/t:7.1%}' for x in p)+'   '+' '.join(f'{1000*st.median(r["phases"][1][i] for r in R):8.2f}' for i in range(4))+f'   filled states {sum(r["stats"][1][2] for r in R)/sum(c["base"]["stats"][1][2] for c in G[g]):.1%}')
print('\n== skip by kind of craft (whether the search only got max quality)')
for g,n in enumerate(NAMES):
    for k in(True,False):
        v=[c for c in G[g] if (c['skip']['stats'][1][2]==0)==k]
        if v: print(f'  {n:13}{"no table" if k else "table   "} {len(v):3} crafts '+', '.join(f'{x} {change(st.fmean(math.log(second(c[x])/second(c["base"])) for c in v))}' for x in('needed','skip','base-again')))
print('\n== chosen after seeing the results: another version only on some crafts, base-again on the others, against base')
counts={r['craft']:r for r in map(json.loads,open(run.H+'/data/reads.jsonl')) if 'solved' in r}
def passes(craft,limit): r=counts.get(craft); return bool(r) and r['initial']>=r['max'] and r['recursive'][0][0]<=limit
rules={'recorded states if under half of the states are needed':lambda c:c['needed' if c['needed']['stats'][1][2]<.5*c['base']['stats'][1][2] else 'base-again']}
for limit in(300,1000,3000,10000): rules[f'no table if the first bound needs at most {limit} states and every answer is max quality']=lambda c,limit=limit:c['skip' if passes(c['base']['craft'],limit) and c['skip']['stats'][1][2]==0 else 'base-again']
for name,rule in rules.items():
    print(name)
    for g,n in enumerate(NAMES):
        d=lambda v:sum(second(rule(c))-second(c['base']) for c in v)/sum(second(c['base']) for c in v); m=lambda v:st.fmean(math.log(second(rule(c))/second(c['base'])) for c in v); lo,hi=span([d(x) for x in B[g]])
        print(f'  {n:13} used on {sum(rule(c)["version"]!="base-again" for c in G[g]):3} of {len(G[g])}, mean ratio {change(m(G[g]))}, sum {100*d(G[g]):+.1f}% [{100*lo:+.1f}, {100*hi:+.1f}], median {1000*st.median(second(c["base"]) for c in G[g]):.1f} -> {1000*st.median(second(rule(c)) for c in G[g]):.1f} ms')
    w=lambda v,f:sum(C[g]*st.fmean(second(f(c)) for c in v[g]) for g in range(4)); r=[[B[g][i] for g in range(4)] for i in range(4000)]; dd=span([w(x,rule)-w(x,lambda c:c['base']) for x in r]); y=w(G,lambda c:c['base']); x=w(G,rule)
    print(f'  weighted: {y:.0f} -> {x:.0f} s, {x-y:+.0f} s [{dd[0]:+.0f}, {dd[1]:+.0f}], {100*(x/y-1):+.1f}%')
print('\nmemory of the page after the first solve is not compared, because the first solve always builds the table')
