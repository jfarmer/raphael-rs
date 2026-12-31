"""report.py <folder with the results>: the share of the solve that unused and used plans take, by group and weighted to all normal crafts."""
import collections,glob,json,os,random,statistics as st,sys
H=os.path.dirname(os.path.abspath(__file__)); sys.path.insert(0,H+'/..'); from read import *
S=json.load(open(H+'/sample.json')); X={x['craft']:x for x in S['crafts']}; ORDER=['under 10 ms','10 to 100 ms','0.1 to 1 s','1 s and more','charges list']
def rows(prefix):
    for f in glob.glob(f'{sys.argv[1]}/**/{prefix}-*.jsonl',recursive=True):
        for l in open(f): yield json.loads(l)
def collect(prefix,threads,k,solve=0):
    """craft -> total, unused, used, number of plans; means over the repeats."""
    o=collections.defaultdict(list)
    for r in rows(prefix):
        if r['threads']==threads and len(r['solves'])>solve:
            s=parse(r['solves'][solve]['log'],k); o[r['craft']].append((s.total/1e9,sum(p.total for p in s.plans if p.fate in UNUSED)/1e9,sum(p.total for p in s.plans if p.fate=='filled')/1e9,s))
    return {c:(*[st.fmean(x[i] for x in v) for i in range(3)],v[0][3]) for c,v in o.items()}
def kinds(c):
    v=c.split(','); yield 'specialist' if int(v[8])&3 else 'not specialist'
def table(title,D,unit):
    rng=random.Random(1); print(f'\n### {title}\n'); print(f'| Group | Crafts | With a plan | With an unused plan | Solve time ({unit}) | Unused plans ({unit}) | Share [95%] | Share in their own solves | Used plans ({unit}) | Share | All crafts of the group: unused plans |'); print('|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|')
    G={g:[D[c] for c in X if X[c]['group']==g and c in D] for g in ORDER}
    def draw(v,g): return v if g=='1 s and more' else rng.choices(v,k=len(v))
    def share(v,i): return 100*sum(x[i] for x in v)/sum(x[0] for x in v)
    def ends(b): b.sort(); return f'[{b[50]:.2f}, {b[1949]:.2f}]'
    for g in ORDER:
        v=G[g]
        if not v: continue
        a=[x for x in v if x[1]>0]; N=S['groups'][g]['crafts']; n=len(v)
        b=[share(draw(v,g),1) for _ in range(2000)]; own=share(a,1) if a else 0
        print(f'| {g} | {n} | {sum(x[1]+x[2]>0 for x in v)} | {len(a)} ({100*len(a)/n:.1f}%) | {sum(x[0] for x in v):.3f} | {sum(x[1] for x in v):.3f} | {share(v,1):.2f}% {ends(b)} | {own:.1f}% | {sum(x[2] for x in v):.3f} | {share(v,2):.2f}% | {N/n*sum(x[1] for x in v):.2f} of {N/n*sum(x[0] for x in v):.1f} |')
    normal=[g for g in ORDER if g!='charges list' and G[g]]; w={g:S['groups'][g]['crafts']/len(G[g]) for g in normal}
    def total(H,i): return sum(w[g]*sum(x[i] for x in H[g]) for g in normal)
    b=[]; sec=[]; bu=[]
    for _ in range(2000): H={g:draw(G[g],g) for g in normal}; t=total(H,0); sec.append(total(H,1)); b.append(100*sec[-1]/t); bu.append(100*total(H,2)/t)
    t=total(G,0); print(f'| **All 21,187, weighted** | {sum(len(G[g]) for g in normal)} | {total({g:[(int(x[1]+x[2]>0),)*3 for x in G[g]] for g in normal},0):.0f} | {total({g:[(int(x[1]>0),)*3 for x in G[g]] for g in normal},0):.0f} | {t:.1f} | {total(G,1):.2f} {ends(sec)} | {100*total(G,1)/t:.2f}% {ends(b)} | | {total(G,2):.2f} | {100*total(G,2)/t:.2f}% {ends(bu)} | |')
allrows=[r for p in('time','count') for r in rows(p)]; print(len(allrows),'solves; other answers or work counts:',sum(not r['same'] for r in allrows)); print('machines',collections.Counter(r['machine'] for r in allrows))
T4=collect('time',4,1); table('x86, 4 threads, wall time',T4,'s'); table('x86, 4 threads, second solve of the process (only crafts under 100 ms have one)',collect('time',4,1,1),'s'); T1=collect('time',1,1); table('x86, 1 thread, wall time',T1,'s'); C=collect('count',1,2)
if C and sum(x[0] for x in C.values())>0: table('ARM, 1 thread, instructions',C,'G'); BASE=C
else: BASE=T1; print('no instruction counts')
print('\n### By crafter type (4 threads, sample not weighted)\n')
for name,keep in (('normal',lambda c:X[c]['group']!='charges list'),('charges list',lambda c:X[c]['group']=='charges list')):
    G=collections.defaultdict(list)
    for c in T4:
        v=c.split(',')
        if keep(c):
            G['specialist' if int(v[8])&3 else 'not specialist'].append(c)
            if name!='normal': G[f'{v[7]} charges, '+('adversarial' if v[9]=='1' else 'normal mode')].append(c); G['strict' if v[10]=='1' else 'not strict'].append(c)
    for g,cs in sorted(G.items()): v=[T4[c] for c in cs]; t=sum(x[0] for x in v); print(f'- {name}, {g}: {len(cs)} crafts, {t:.2f} s, unused plans in {sum(x[1]>0 for x in v)}: {sum(x[1] for x in v):.3f} s ({100*sum(x[1] for x in v)/t:.2f}%), used {sum(x[2] for x in v):.3f} s ({100*sum(x[2] for x in v)/t:.2f}%)')
print('\n### The ten crafts of the sample that lose the most (4 threads)\n')
for c,x in sorted(T4.items(),key=lambda y:-y[1][1])[:10]: s=x[3]; print(f'- {c} ({X[c]["group"]}): {1000*x[1]:.1f} of {1000*x[0]:.1f} ms ({100*x[1]/x[0]:.1f}%), asked by {[CALLER[p.caller] for p in s.plans]}, refused widths {[len(p.widths)-bool(p.width) for p in s.plans]}, '+{1:'Horizon solved it',2:'Contour solved it',3:'error'}[s.horizon])
