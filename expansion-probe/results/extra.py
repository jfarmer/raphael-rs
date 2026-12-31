import json,sys,statistics as st,collections
rows=[json.loads(l) for p in sys.argv[1:] for l in open(p)]
for g in ['specialist','below','charges','adversarial','most work','most work, other modes']:
    R=[r for r in rows if r['group']==g and 'runs' in r]
    if not R: continue
    off=sum(st.mean(x['seconds'] for x in r['runs']['off']) for r in R)
    ex=sum(p[7] for r in R for p in r['runs']['prefixes'][0]['passes'])/1e9; el=sum(p[8] for r in R for p in r['runs']['prefixes'][0]['passes'])
    pa=sum(p[3] for r in R for p in r['runs']['prefixes'][0]['passes'])/1e9; po=sum(p[3] for r in R for p in r['runs']['off'][0]['passes'])/1e9
    print(g,f"off {off:.2f}; searches from prefixes {ex:.2f} s, {el/1e6:.1f} M labels; passes {po:.2f} -> {pa:.2f} s")
    for f in (32,8,4,2):
        out={}
        for m in ['off','path','mix','prefixes']:
            v=[]
            for r in R:
                b=int(r['craft'].split(',')[5]); q=int(r['runs']['off'][0]['answer'].split(',')[0]); tot=r['runs']['off'][0]['passes'][-1][6]
                v.append((q-max([p[1] for p in r['runs'][m][0]['passes'] if p[6]<=tot/f]+[0]))/b)
            out[m]=tuple(round(x,2) for x in st.quantiles(v,n=4))
        print('   gap at 1/%d'%f,out)
