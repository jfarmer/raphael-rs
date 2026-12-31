"""report.py: tables from data/reads.jsonl. Shares are sums over the crafts of a group, and medians of the share of each craft."""
import collections,json,statistics
import run
S=run.saved(); R=[json.loads(l) for l in open(run.H+'/data/reads.jsonl')]; NAMES=['under 10 ms','10 to 100 ms','0.1 to 1 s','1 s and more']
bad=[r for r in R if not r['same']]; none=[r for r in R if 'error' in r]; R=[r for r in R if 'solved' in r]
print(len(R),'crafts with counts, statistics differ on',len(bad),', first bound says no solution on',len(none),none and sorted(r['text'] for r in none)[-1])
def kind(r): return 'full' if r['text']!='NoSolution' and r['answer'][0]>=r['max'] else 'missed' if r['initial']>=r['max'] else 'out of reach'
for r in R: r['t']=S[r['craft']]['seconds']; r['g']=run.group(r['t']); r['kind']=kind(r); r['initial_lookup']=None
sets=[('all',R)]+[(n,[r for r in R if r['g']==g]) for g,n in enumerate(NAMES)]+[(k,[r for r in R if r['kind']==k]) for k in('full','missed','out of reach')]
MEASURES=[(0,'states'),(1,'values'),(2,'edges'),(3,'edges x values')]
def pick(r,name,i): v=r[name]; return v if i is None else v[i]
def show(title,name,i):
    print('\n'+title); print(f'{"":14}{"crafts":>7}'+''.join(f'{n:>32}' for _,n in MEASURES)+f'{"templates":>12}')
    for n,v in sets:
        if v: print(f'{n:14}{len(v):7}'+''.join(f'{sum(pick(r,name,i)[m] for r in v)/1e6:12.1f} M {sum(pick(r,name,i)[m] for r in v)/sum(r["solved"][m] for r in v):7.2%} {statistics.median(pick(r,name,i)[m]/r["solved"][m] for r in v):7.2%}' for m,_ in MEASURES)+f'{sum(pick(r,name,i)[4] for r in v)/sum(r["solved"][4] for r in v):12.1%}')
show('Solved by stock','solved',None)
show('Floor, initial state','floor',0); show('Floor, all lookups','floor',1); show('Recursive, initial state','recursive',0); show('Recursive, all lookups','recursive',1); show('Every edge, initial state','all_edges',None)
print('\nStates looked up directly / solved')
for n,v in sets:
    if v: print(f'{n:14}{sum(r["direct"] for r in v):12} {sum(r["direct"] for r in v)/sum(r["solved"][0] for r in v):.2%} median {statistics.median(r["direct"]/r["solved"][0] for r in v):.2%}')
print('\nAnswers of the lookups, crafts where all are max quality, and stock seconds of those')
for n,v in sets:
    if not v: continue
    c=[sum(r['lookups'][i] for r in v) for i in range(3)]; a=[r for r in v if r['lookups'][0]==r['lookups'][1]==0]; b=[r for r in v if r['lookups'][1]==0]
    print(f'{n:14}{len(v):6} crafts {sum(r["t"] for r in v):8.2f} s | cannot finish, below, max: '+' '.join(f'{x/sum(c):.1%}' for x in c)+f' | all max {len(a)} ({len(a)/len(v):.1%}) {sum(r["t"] for r in a):.2f} s | none below max {len(b)} ({len(b)/len(v):.1%}) {sum(r["t"] for r in b):.2f} s')
print('\nCrafts that reach full quality, searched without the quality table')
for g,n in list(enumerate(NAMES))+[(None,'all')]:
    v=[r for r in R if r['kind']=='full' and g in(r['g'],None)]
    if not v: continue
    w=[r for r in v if r['without_table']['finished']]; same=[r for r in w if r['without_table']['answer']==r['answer']]; nodes=lambda r:run.numbers(S[r['craft']]['stats'])
    equal=[r for r in w if r['without_table']['nodes'][1]==nodes(r)[1]]
    print(f'{n:14}{len(v):6} crafts {sum(r["t"] for r in v):8.2f} s, stopped at the limit {len(v)-len(w)} ({sum(r["t"] for r in v if r not in w):.2f} s), same score {len(same)}, same number of nodes {len(equal)} | processed {sum(nodes(r)[1] for r in w)} -> {sum(r["without_table"]["nodes"][1] for r in w)}, inserted {sum(nodes(r)[0] for r in w)} -> {sum(r["without_table"]["nodes"][0] for r in w)}, median ratio {statistics.median(r["without_table"]["nodes"][1]/nodes(r)[1] for r in w):.2f}, step values {sum(r["without_table"]["step_values"][0] for r in w)} -> {sum(r["without_table"]["step_values"][1] for r in w)}')
print('\nParallel steps'); 
for n,v in sets:
    if v: print(f'{n:14} batches median {statistics.median(r["batches"] for r in v)}; share of edges x values that 8 threads cannot split fully: '+', '.join(f'{k} {sum(pick(r,k,i)[7] for r in v)*8/max(1,sum(pick(r,k,i)[3] for r in v))-1:.1%}' for k,i in (('solved',None),('recursive',1),('all_edges',None))))
