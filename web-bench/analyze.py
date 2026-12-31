"""analyze.py <folder with results-*.jsonl> [runs, such as 1,2]: the times of a craft are the means of the runs. With `types` instead of runs: the sample of scenarios.py, which is not weighted. the first and the second solve of each craft, as paired log ratios with bootstrap intervals that resample machines and then crafts."""
import collections,glob,json,math,random,re,statistics as st,sys
sys.path.insert(0,sys.path[0]+'/../bench-reads'); import run
TYPES=sys.argv[2:]==['types']
NAMES=['full quality','specialist','below full','charges','adversarial','node limit'] if TYPES else ['under 10 ms','10 to 100 ms','0.1 to 1 s','1 s and more','adversarial','node limit']; N=len(NAMES); PAIRS=[('new','base'),('base-again','base'),('new','base-again')]
S=run.saved(); C=[sum(run.group(r['seconds'])==g for r in S.values()) for g in range(4)]
jobs=collections.defaultdict(lambda:collections.defaultdict(dict)); ends=collections.Counter()
for f in sorted(glob.glob(sys.argv[1]+'/**/results-*.jsonl',recursive=True)):
    for r in map(json.loads,open(f)):
        if len(sys.argv)>2 and not TYPES and str(r.get('run',0)) not in sys.argv[2].split(','): continue
        jobs[r['job']][r['craft']].setdefault(r['version'],[]).append(r); ends[NAMES[r['group']],r['version'],r['end'][:60]]+=1
def merge(v): return dict(v[0],end='finished' if all(r['end']=='finished' for r in v) else 'failed',answers=[a for r in v for a in r['answers']],seconds=[st.fmean(r['seconds'][i] for r in v) for i in(0,1)] if all(len(r['seconds'])>1 for r in v) else [],bytes=max(r['bytes'] for r in v))
jobs={j:{c:{k:merge(v) for k,v in x.items()} for c,x in y.items()} for j,y in jobs.items()}
print('ends:',{k:v for k,v in ends.items() if k[2]!='finished'} or 'all finished',sum(ends.values()),'pages; machines',collections.Counter((r['cpu'],r['cpus'],r['threads']) for j in jobs.values() for c in j.values() for r in list(c.values())[:1]))
good={j:[c for c in v.values() if len(c)==3 and all(r['end']=='finished' for r in c.values())] for j,v in jobs.items()}
all_=[c for v in good.values() for c in v]; print(len(all_),'crafts with all three versions')
score=lambda a:a.split(',[')[0]
print('other score:',[c['base']['craft'] for c in all_ if len({score(a) for r in c.values() for a in r['answers']})!=1]); print('other actions:',[c['base']['craft'] for c in all_ if len({a for r in c.values() for a in r['answers']})!=1])
solve={'first solve':lambda r:r['seconds'][0],'second solve':lambda r:r['seconds'][1]}; rng=random.Random(3); K=4000
def boots(keep):
    g=[[c for c in v if keep(c)] for v in good.values()]; g=[x for x in g if x]
    return [[c for x in rng.choices(g,k=len(g)) for c in rng.choices(x,k=len(x))] for _ in range(K)]
def span(v): v=sorted(v); return v[len(v)//40],v[-len(v)//40]
change=lambda x:f'{100*(math.exp(x)-1):+.1f}%'
B=[boots(lambda c,g=g:c['base']['group']==g) for g in range(N)]; G=[[c for c in all_ if c['base']['group']==g] for g in range(N)]
first=lambda c:next(l for l in c['new']['logs'][1] if l.startswith('First Bound:')).split(); checked=lambda c:int(first(c)[3]); passed=lambda c:first(c)[2]=='true'
def timer(r,name,i=1): return sum(float(m[1]) for l in r['logs'][i] if (m:=re.match(rf'Timer "{name}" elapsed: ([\d.e-]+)',l)))
restarted=lambda c:any(l.startswith('Restarting') for l in c['new']['logs'][1])
def compare(title,f,pick):
    print(f'\n== {title}')
    for a,b in PAIRS:
        print(f'{a} against {b}')
        for g,n in enumerate(NAMES):
            if not G[g]: continue
            x=lambda c:f(pick(c,a)); y=lambda c:f(c[b]); m=lambda v:st.fmean(math.log(x(c)/y(c)) for c in v); d=lambda v:sum(x(c)-y(c) for c in v)/sum(y(c) for c in v); lo,hi=span([m(v) for v in B[g]]); l2,h2=span([d(v) for v in B[g]])
            print(f'  {n:13}{len(G[g]):4} crafts, mean ratio {change(m(G[g]))} [{change(lo)}, {change(hi)}], median {1000*st.median(map(y,G[g])):8.1f} -> {1000*st.median(map(x,G[g])):8.1f} ms | sum {sum(map(y,G[g])):7.2f} -> {sum(map(x,G[g])):7.2f} s {100*d(G[g]):+.1f}% [{100*l2:+.1f}, {100*h2:+.1f}]')
        if TYPES: continue
        # Chrome seconds of all crafts of a group: mean of the sample x number of crafts.
        w=lambda v,h:sum(C[g]*st.fmean(h(c) for c in v[g]) for g in range(4)); r=[[B[g][i] for g in range(4)] for i in range(K)]; dd=[w(v,x)-w(v,y) for v in r]; pp=[100*(w(v,x)/w(v,y)-1) for v in r]; p,q=w(G,x),w(G,y)
        print(f'  weighted to {sum(C)} crafts: {q:.0f} -> {p:.0f} s, {p-q:+.0f} s [{span(dd)[0]:+.0f}, {span(dd)[1]:+.0f}], {100*(p/q-1):+.1f}% [{span(pp)[0]:+.1f}, {span(pp)[1]:+.1f}]')
for t,f in solve.items(): compare(t,f,lambda c,v:c[v])
def limited(c,v):
    if v!='new' or passed(c) and checked(c)<=3000: return c[v]
    r=c['base-again']; return dict(r,seconds=[x+timer(c['new'],'First Bound',i)*min(1,3000/checked(c)) for i,x in enumerate(r['seconds'])])
compare('second solve, derived for a limit of 3,000 states: `new` if the check passes within it, otherwise base-again and that part of the check',solve['second solve'],limited)
print('\n== the check in the second solve')
for g,n in enumerate(NAMES):
    for k in(True,False):
        v=[c for c in G[g] if passed(c)==k]
        if not v: continue
        t=[1000*timer(c['new'],'First Bound') for c in v]; ub=lambda x:sum(timer(c[x],'Quality UB Solver') for c in v); s=sum(c['base']['seconds'][1] for c in v)
        print(f'  {n:13}{"passes" if k else "fails ":7}{len(v):4} crafts, started over {sum(map(restarted,v))}; states of the check median {st.median(map(checked,v)):.0f}, most {max(map(checked,v))}; check median {st.median(t):.2f} ms, most {max(t):.1f} ms, {sum(t)/10/s:.2f}% of the time of base; quality phase {ub("base"):.2f} -> {ub("new"):.2f} s; mean ratio {change(st.fmean(math.log(c["new"]["seconds"][1]/c["base"]["seconds"][1]) for c in v))}, base-again {change(st.fmean(math.log(c["base-again"]["seconds"][1]/c["base"]["seconds"][1]) for c in v))}')
print('\n== most lost in the second solve, ms (base, new, base again)')
for c in sorted(all_,key=lambda c:min(c['base']['seconds'][1],c['base-again']['seconds'][1])-c['new']['seconds'][1])[:12]: print('  ',NAMES[c['base']['group']],c['base']['craft'],[round(1000*c[v]['seconds'][1],1) for v in('base','new','base-again')],'passes' if passed(c) else 'fails','restarted' if restarted(c) else '',f'check {1000*timer(c["new"],"First Bound"):.1f} ms')
print('\n== memory of the page after the first solve, MiB (median, largest)')
for g,n in enumerate(NAMES):
    if G[g]: print(f'  {n:13}'+'; '.join(f'{v} {st.median(c[v]["bytes"] for c in G[g])/2**20:.1f}, {max(c[v]["bytes"] for c in G[g])/2**20:.0f}' for v in('base','new','base-again'))+f'; new larger than both others on {sum(c["new"]["bytes"]>max(c["base"]["bytes"],c["base-again"]["bytes"]) for c in G[g])} crafts, by at most {max(c["new"]["bytes"]-max(c["base"]["bytes"],c["base-again"]["bytes"]) for c in G[g])/2**20:.1f}')
