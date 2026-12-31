"""gate1.py: the best possible saving of a lazy quality table, from the counts, weighted back to all crafts."""
import collections,glob,json,random,statistics
import run
N=2561; S=run.saved(); order=sorted(S.values(),key=lambda r:r['craft']); random.Random(1).shuffle(order); R={r['craft']:r for r in map(json.loads,open(run.H+'/data/reads.jsonl'))}
crafts=[R[r['craft']] for r in order[:N]]; assert all(r['same'] for r in crafts); NAMES=['under 10 ms','10 to 100 ms','0.1 to 1 s','1 s and more']
P=collections.defaultdict(list)
for f in glob.glob('/Users/jesse/github/raphael-rs/sessions/2026-12-29-dp-tables-design/measure/earlier/phases-*.jsonl'):
    for r in map(json.loads,open(f)):
        if r['v']=='stock' and 'search' in r['ph'] and r['sec']: a,q,_,z=[r['ph'][k][0] for k in('start','quality','steps','search')]; P[run.group(r['sec'])].append((r['sec'],(q-a)/z))
share={g:sum(t*x for t,x in v)/sum(t for t,_ in v) for g,v in P.items()}; print('share of the quality phase:',{NAMES[g]:f'{share[g]:.1%} ({len(P[g])} crafts)' for g in sorted(share)})
rng=random.Random(2)
def numbers(r):
    """Stock seconds, seconds saved by a lazy table, seconds saved without a table, needed and all work."""
    t=S[r['craft']]['seconds']; p=t*share[run.group(t)]
    if 'solved' not in r: return t,0,0,0,0  # The first bound says no solution, and nothing was counted. Taken as no saving.
    needed=r['recursive'][1][3]; work=r['solved'][3]
    return t,p*(1-needed/work),p*(r['lookups'][0]==r['lookups'][1]==0),needed,work
G=[[numbers(r) for r in crafts if run.group(S[r['craft']]['seconds'])==g] for g in range(4)]; T=[sum(r['seconds'] for r in S.values() if run.group(r['seconds'])==g) for g in range(4)]
def ratio(v,a,b): return sum(x[a] for x in v)/sum(x[b] for x in v)
B=[[rng.choices(v,k=len(v)) for v in G] for _ in range(4000)]
def span(f): v=sorted(f(b) for b in B); return v[100],v[3899]
for g,n in enumerate(NAMES):
    out=f'{n:13} {len(G[g]):5} of {sum(run.group(r["seconds"])==g for r in S.values()):5} crafts, stock {T[g]:7.2f} s'
    out+=f' | needed work {ratio(G[g],3,4):6.1%} [{span(lambda b:ratio(b[g],3,4))[0]:.1%}, {span(lambda b:ratio(b[g],3,4))[1]:.1%}]'
    for name,a in(('lazy',1),('no table',2)): lo,hi=span(lambda b:ratio(b[g],a,0)); x=ratio(G[g],a,0); out+=f' | {name} -{x*T[g]:.1f} s (-{x:.1%}) [{lo:.1%}, {hi:.1%}]'
    print(out)
for name,a in(('lazy',1),('no table',2)):
    f=lambda b:sum(T[g]*ratio(b[g],a,0) for g in range(4)); lo,hi=span(f); print(f'all, {name}: -{f(G):.1f} s of {sum(T):.1f} s (-{f(G)/sum(T):.1%}) [{lo/sum(T):.1%}, {hi/sum(T):.1%}]')
