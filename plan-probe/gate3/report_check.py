"""report_check.py <folder>: the decisions, the unused plans and the estimates of the prototype and of the 0.3 rule beside the base."""
import collections,glob,json,sys
rows=[json.loads(l) for f in glob.glob(sys.argv[1]+'/**/check-*.jsonl',recursive=True) for l in open(f)]; q=lambda v,p:sorted(v)[min(len(v)-1,int(p*len(v)))]
bad=[x for x in rows if any(r['answer'] is None for r in x['modes'].values())]; rows=[x for x in rows if x not in bad]; print(len(rows),'crafts, failed',[(x['craft'],{m:r.get('error') for m,r in x['modes'].items()}) for x in bad])
unused=lambda r:r['plans']>0 and not r['filled']
print('| Group | Crafts | With a plan | Unused plans | Their time | Avoided by the 0.3 rule | Avoided by the calculated number | Time of the calculation | Other decisions, rule / calculated | Other answers or actions, rule / calculated |'); print('|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|')
for g in ['10 to 100 ms','0.1 to 1 s','1 s and more','charges list','strict','adversarial']:
    v=[x for x in rows if x['group']==g]; b=[x['modes']['base'] for x in v]; t=sum(r['seconds'] for r in b); U=[x for x in v if unused(x['modes']['base'])]; u=sum(x['modes']['base']['plan_seconds'] for x in U) or 1e-9
    def saved(m): s=[x for x in U if not x['modes'][m]['plans']]; k=sum(x['modes']['base']['plan_seconds'] for x in s); return f"{len(s)}, {k:.3f} s ({100*k/u:.0f}%)"
    cost=[x['modes']['calculated']['estimate_seconds'] for x in v if x['modes']['calculated']['estimate'] is not None]
    other=lambda m,ks:sum(any(x['modes'][m][k]!=x['modes']['base'][k] for k in ks) for x in v)
    D=('decisions','stats'); A=('answer','actions'); print(f"| {g} | {len(v)} | {sum(r['plans']>0 for r in b)} | {len(U)} | {u:.3f} of {t:.1f} s ({100*u/t:.2f}%) | {saved('rule')} | {saved('calculated')} | {len(cost)} crafts, {sum(cost):.3f} s | {other('rule',D)} / {other('calculated',D)} | {other('rule',A)} / {other('calculated',A)} |")
print('\nEstimate / real work (crafts with both), by group')
for g in sorted({x['group'] for x in rows}):
    r=[x['modes']['calculated']['estimate']/x['modes']['base']['planned'][-1][0] for x in rows if x['group']==g and x['modes']['calculated']['estimate'] is not None and x['modes']['base']['planned'] and x['modes']['base']['planned'][-1][0]]
    if r: print(f'  {g:13} {len(r):4}: least, 1%, 10%, median, 90%, 99%, most '+' '.join(f'{q(r,p):.2f}' for p in(0,.01,.1,.5,.9,.99,1))+f'; above the real work {sum(v>1 for v in r)}, no estimate {sum(v==0 for v in r)}')
print('\nCrafts with another decision, answer or actions')
for x in rows:
    b=x['modes']['base']
    for m in('rule','calculated'):
        r=x['modes'][m]; k=[k for k in('answer','actions','stats','decisions') if r[k]!=b[k]]
        if k: print(f"  {x['craft']} ({x['group']}) {m}: {k}; {b['answer']} -> {r['answer']}; {1000*b['seconds']:.1f} -> {1000*r['seconds']:.1f} ms; asked {[(round(v[0]/1e6),v[2]) for v in b['enough']]}, real {[round(v[0]/1e6) for v in b['planned']]} M, estimate {round((r.get('estimate') or 0)/1e6)} M\n      {b['decisions']}\n      {r['decisions']}")
