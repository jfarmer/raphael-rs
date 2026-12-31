"""report.py <folder with the results>: paired log ratios per craft in Chrome, and the check of the decisions on fresh crafts."""
import collections,glob,json,math,random,statistics as st,sys
rng=random.Random(1); D=sys.argv[1]; KINDS=['unused, normal','unused, charges','no plan, normal','no plan, charges']
jobs={}; bad=collections.Counter(); differ=[]
for f in sorted(glob.glob(D+'/**/chrome-*.jsonl',recursive=True)):
    c=collections.defaultdict(dict)
    for x in map(json.loads,open(f)): c[x['craft']][x['version']]=x
    keep={}
    for craft,r in c.items():
        if len(r)<4 or any(x['end']!='finished' for x in r.values()): bad[tuple(sorted((v,x['end'][:40]) for v,x in r.items() if x['end']!='finished'))]+=1; continue
        for v in('replay','early','again'):
            if (r[v]['answers'][1],r[v]['decisions'][1])!=(r['base']['answers'][1],r['base']['decisions'][1]): differ.append((craft,v,f))
        keep[craft]=r
    jobs[f]=keep
print(len(jobs),'machines',collections.Counter(next(iter(j.values()))['base']['cpu'] for j in jobs.values() if j),'threads',{x['threads'] for j in jobs.values() for r in j.values() for x in r.values()})
print('complete sets',sum(map(len,jobs.values())),'dropped',dict(bad)); print('other answers, decisions or work counts:',len(differ),differ[:5])
def boot(kind,f):
    g=[[f(r) for r in j.values() if r['base']['kind']==kind] for j in jobs.values()]; g=[x for x in g if x]; out=[]
    for _ in range(2000): out.append([y for x in rng.choices(g,k=len(g)) for y in rng.choices(x,k=len(x))])
    return [y for x in g for y in x],out
def ends(b): b=sorted(b); return b[50],b[1949]
pc=lambda v:100*(math.exp(v)-1)
print('\n| Crafts | Version | Time, geometric mean of the ratios [95%] | Mean per solve, base | Difference per solve [95%] | Of the total |\n|---|---|---:|---:|---:|---:|')
for kind in KINDS:
    for v in('replay','early','again'):
        pair=lambda r:(r['base']['seconds'][1],r[v]['seconds'][1]); a,b=boot(kind,pair); ratio=lambda v:st.fmean(math.log(y/x) for x,y in v); diff=lambda v:1000*st.fmean(y-x for x,y in v)
        lo,hi=ends(map(ratio,b)); dl,dh=ends(map(diff,b)); base=1000*st.fmean(x for x,_ in a); print(f'| {kind} ({len({c for j in jobs.values() for c,r in j.items() if r["base"]["kind"]==kind})}) | {v} | {pc(ratio(a)):+.2f}% [{pc(lo):+.2f}, {pc(hi):+.2f}] | {base:.1f} ms | {diff(a):+.2f} ms [{dl:+.2f}, {dh:+.2f}] | {100*diff(a)/base:+.2f}% |')
print('\nPlans in the timed solve and their time')
for kind in KINDS:
    for v in('base','replay','early'): x=[r[v] for j in jobs.values() for r in j.values() if r['base']['kind']==kind]; print(f'  {kind:17} {v:7} with a plan {100*sum(y["plans"][1]>0 for y in x)/len(x):5.1f}%, plan {1000*st.fmean(y["plan_seconds"][1] for y in x):7.2f} ms of {1000*st.fmean(y["seconds"][1] for y in x):7.1f} ms')
print('\nCheck on fresh crafts (native, second solve)')
rows=[json.loads(l) for f in glob.glob(D+'/**/check-*.jsonl',recursive=True) for l in open(f)]; groups=collections.defaultdict(list)
for x in rows: groups[x['group']].append(x)
for g,v in sorted(groups.items()):
    b=[x['modes']['base'] for x in v]; un=[x for x in v if x['modes']['base']['plans'] and not x['modes']['base']['filled']]; saved=[x for x in un if not x['modes']['early']['plans']]
    t=sum(x['seconds'] for x in b); u=sum(x['modes']['base']['plan_seconds'] for x in un); s=sum(x['modes']['base']['plan_seconds'] for x in saved)
    print(f'  {g}: {len(v)} crafts, {t:.1f} s; {sum(x["plans"]>0 for x in b)} with a plan, {len(un)} unused, {u:.3f} s ({100*u/t:.2f}%); early avoids {len(saved)}, {s:.3f} s; other decisions: replay {sum(not x["same"]["replay"] for x in v)}, early {sum(not x["same"]["early"] for x in v)}')
    for x in v:
        for m in('replay','early'):
            if not x['same'][m]: a,c=x['modes']['base'],x['modes'][m]; print('     ',x['craft'],m,'answers',a['answer'],c['answer'],f'{a["seconds"]:.3f} {c["seconds"]:.3f} s',a['decisions'],'|',c['decisions'])
