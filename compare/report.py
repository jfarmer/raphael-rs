"""report.py <folder with crafts-*.jsonl and stress-*.jsonl>: scores, actions and restarts of this branch against stock."""
import collections,glob,json,os,sys
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))+'/../bench-reads')
H=os.path.dirname(os.path.abspath(__file__)); modes=[l.split() for l in open(H+'/crafts.txt')]
def rows():
    for f in sorted(glob.glob(sys.argv[1]+'/**/*.jsonl',recursive=True)):
        name,job=os.path.basename(f)[:-6].split('-')
        for i,l in enumerate(open(f)):
            try: r=json.loads(l)
            except ValueError: print('cut line in',f); continue
            if name=='crafts': r['mode'],c=modes[int(job)+10*i]; assert c==r['craft']
            else: r['mode']='stress '+('first' if i%8==0 else 'near the best')
            yield r
G=collections.defaultdict(list)
for r in rows(): G[r['mode']].append(r)
rank=lambda s:(int(s.split(',')[0]),-int(s.split(',')[1]),-int(s.split(',')[2])) if s[0].isdigit() else (-1,0,0)
three=lambda s:s.split(',')[:3]
for m,v in G.items():
    table=[r for r in v if r['stats'][1][2]>=r['stats'][0][2]]; none=[r for r in v if r['stats'][1][2]<r['stats'][0][2]]
    w=[r for r in v if three(r['scores'][0])!=three(r['scores'][1])]; a=[r for r in v if not r['same_actions']]
    print(f"{m}: {len(v)} crafts, {len(none)} without the full table, {sum(r['restarts']>0 for r in v)} started over; unsolved by stock {sum(not r['scores'][0][0].isdigit() for r in v)}; other score {len(w)}, worse {sum(rank(r['scores'][1])<rank(r['scores'][0]) for r in w)}; same score, other actions {len(a)-len([r for r in w if not r['same_actions']])}; seconds {sum(r['seconds'][0] for r in v):.1f} -> {sum(r['seconds'][1] for r in v):.1f}")
    for r in w[:5]: print('   SCORE',r['craft'],r['scores'],r['restarts'],r['stats'])
    for r in a[:3]: print('   actions',r['craft'],r['scores'],r['restarts'],r['stats'],r.get('actions'))
    slow=sorted(v,key=lambda r:r['seconds'][0]-r['seconds'][1])[:3]; print('   most lost:',[(r['craft'],[round(x,3) for x in r['seconds']],r['restarts'],r['stats']) for r in slow])
