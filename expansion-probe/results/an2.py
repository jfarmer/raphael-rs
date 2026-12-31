import json,sys,statistics as st,random,math
rows=[json.loads(l) for p in sys.argv[1:] for l in open(p)]
rng=random.Random(1)
full=dict(specialist=7.24-6.05,below=16.69-16.32,charges=59.66-46.27,adversarial=4.94-3.43)
full['most work']=0; full['most work, other modes']=0
for g in ['specialist','below','charges','adversarial','most work','most work, other modes']:
    R=[r for r in rows if r['group']==g and 'runs' in r]
    if not R: continue
    print('==',g,len(R))
    sec=lambda r,m:st.mean(x['seconds'] for x in r['runs'][m])
    base=sum(sec(r,'off') for r in R)
    def found(x):
        q=int(x['answer'].split(',')[0]); p=x['passes']
        for y in p:
            if y[1]==q: return y[6]
        return p[-1][6]
    for m in R[0]['runs']:
        t=sum(sec(r,m) for r in R); d=[(sec(r,'off'),sec(r,m)) for r in R]
        boot=sorted((lambda s:100*(sum(b for a,b in s)/sum(a for a,b in s)-1))(rng.choices(d,k=len(d))) for _ in range(2000))
        bad=[r['craft'] for r in R if any(x['answer']!=r['runs']['off'][0]['answer'] for x in r['runs'][m])]
        ex=sum(r['runs'][m][0]['expanded'] for r in R); ge=sum(r['runs'][m][0]['generated'] for r in R)
        f=[found(r['runs'][m][0])/found(r['runs']['off'][0]) if not m.startswith('wide') else 1 for r in R]
        share=[found(r['runs'][m][0])/r['runs'][m][0]['passes'][-1][6] for r in R]
        worst=max((b/a,r['craft']) for (a,b),r in zip(d,R))
        print(f"  {m:13} {base:.2f} -> {t:.2f} s {t-base:+.2f} ({100*(t/base-1):+.1f}% [{boot[50]:+.1f},{boot[1949]:+.1f}] of these, {100*(t-base)/(base+full[g]):+.1f}% of all) expanded {ex/1e6:.1f} M generated {ge/1e6:.1f} M; found after {100*st.median(share):.0f}% (median), labels to find it x{st.median(f):.2f}; worst {worst[0]:.2f} {worst[1]}; bad {len(bad)} peak {max(x['peak'] for r in R for x in r['runs'][m])/2**20:.2f}")
