"""policy.py: how many states a recursive check of the first bound solves before it can say "max quality", and what a search without the table would do on the same crafts."""
import json,random,statistics
import run
S=run.saved(); order=sorted(S.values(),key=lambda r:r['craft']); random.Random(1).shuffle(order); R={r['craft']:r for r in map(json.loads,open(run.H+'/data/reads.jsonl'))}
v=[R[r['craft']] for r in order[:2561] if 'solved' in R[r['craft']]]; t=lambda r:S[r['craft']]['seconds']; NAMES=['under 10 ms','10 to 100 ms','0.1 to 1 s','1 s and more']
allmax=lambda r:r['lookups'][0]==r['lookups'][1]==0
for limit in(300,1000,3000,10000,10**9):
    print('at most',limit,'states')
    for g,n in enumerate(NAMES):
        w=[r for r in v if run.group(t(r))==g]; p=[r for r in w if r['initial']>=r['max'] and r['recursive'][0][0]<=limit]; a=[r for r in p if allmax(r)]; b=[r for r in p if not allmax(r)]; ok=[r for r in b if 'without_table' in r and r['without_table']['finished']]
        q=sum(allmax(r) for r in w)
        print(f'  {n:13}{len(w):5} crafts, pass {len(p):4}: every answer max {len(a):4} of {q:4}; others {len(b):3} ({sum(map(t,b)):.2f} s of {sum(map(t,w)):.2f} s), of them a search without the table finishes on {len(ok)}, nodes {sum(run.numbers(S[r["craft"]]["stats"])[1] for r in ok)} -> {sum(r["without_table"]["nodes"][1] for r in ok)}; misses full quality {sum("without_table" not in r for r in b)}')
