import json,sys
rows=[json.loads(l) for p in sys.argv[1:] for l in open(p)]
for g in ['specialist','below','charges','adversarial','most work','most work, other modes']:
    print('==',g)
    for r in rows:
        if r['group']!=g or 'count' not in r['runs']: continue
        x=r['runs']['count'][0]; t=r['runs']['time'][0]
        if x.get('failed'): continue
        final=tuple(map(int,x['answer'].split(',')[:2]))
        i=x['counts'].index('expanded'); tot=sum(p[5][i] for p in x['passes'])
        if tot<100000: continue
        s=[]; done=0; prev=None
        for p in x['passes']:
            done+=p[5][i]
            gap=final[0]-p[1]
            if gap!=prev or p is x['passes'][-1]: s.append(f"{100*done/tot:.0f}%:{gap}" + ("" if gap else f"/{p[2]-final[1]:+d}"))
            prev=gap
        f=lambda m:sum(y['seconds'] for y in r['runs'][m])/3
        print(r['craft'],'final',final,f"{f('base'):.2f} known {f('known'):.2f} wide {f('known-wide'):.2f} s, {tot/1e6:.2f} M, {len(x['passes'])} passes;",' '.join(s[-9:]))
