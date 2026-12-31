import json,glob,collections,statistics as st,sys,random
rows=[json.loads(l) for p in sys.argv[1:] for l in open(p)]
print(len(rows))
ORDER=['full','specialist','below','charges','adversarial','most work','most work, other modes']
mean=st.mean
for g in ORDER:
    R=[r for r in rows if r['group']==g]
    if not R: continue
    S=[r for r in R if 'time' in r['runs']]
    solve=sum(mean(x['seconds'] for x in r['runs']['base']) for r in R)
    print(f"\n== {g}: {len(R)} crafts, {len(S)} with passes, solve {solve:.2f} s")
    if not S: continue
    base=sum(mean(x['seconds'] for x in r['runs']['base']) for r in S)
    for m in ['time','known','known-wide']:
        t=sum(mean(x['seconds'] for x in r['runs'][m]) for r in S)
        bad=[r['craft'] for r in S if any(x['answer']!=r['runs']['base'][0]['answer'] for x in r['runs'][m])]
        diffm=sum(any(x['actions']!=r['runs']['base'][0]['actions'] for x in r['runs'][m]) for r in S)
        ex=sum(r['runs'][m][0]['expanded'] for r in S); eb=sum(r['runs']['base'][0]['expanded'] for r in S)
        ge=sum(r['runs'][m][0]['generated'] for r in S); gb=sum(r['runs']['base'][0]['generated'] for r in S)
        pk=max(r['runs'][m][0]['peak'] for r in S)/2**20; pb=max(r['runs']['base'][0]['peak'] for r in S)/2**20
        print(f"  {m:11} {base:.2f} -> {t:.2f} s  {t-base:+.2f} s = {100*(t-base)/solve:+.1f}% of the solve; expanded {eb/1e6:.1f}->{ex/1e6:.1f} M, generated {gb/1e6:.1f}->{ge/1e6:.1f}; peak {pb:.2f}->{pk:.2f}; other answers {len(bad)} {bad[:3]} other macros {diffm}")
    ph=collections.Counter(); con=0; pas=0
    for r in S:
        for x in r['runs']['time']:
            k=1/len(r['runs']['time'])
            con+=x['contour_ns']*k/1e9
            for p in x['passes']:
                pas+=p[3]*k/1e9
                for n,v in zip(x['phases'],p[4]): ph[n]+=v*k/1e9
    print(f"  contour {con:.2f} passes {pas:.2f} "+", ".join(f"{k} {v:.2f} ({100*v/solve:.1f}%)" for k,v in ph.items()))
    c=collections.Counter()
    late=collections.Counter()
    for r in S:
        x=r['runs']['count'][0]
        if x.get('failed'): print('failed',r['craft'],x['answer']); continue
        for p in x['passes']:
            for n,v in zip(x['counts'],p[5]): c[n]+=v
        final=tuple(map(int,x['answer'].split(',')[:2])); e=dict()
        tot=0; before=0; steps_before=0
        for p in x['passes']:
            q=dict(zip(x['counts'],p[5])); tot+=q['expanded']
            if (p[1],p[2])!=final: before+=q['expanded']
            if p[1]!=final[0]: steps_before+=q['expanded']
        late['tot']+=tot; late['before answer']+=before; late['before quality']+=steps_before
    pc=lambda a,b: f"{a} {c[a]/1e6:.2f}M {100*c[a]/max(1,c[b]):.1f}%"
    print("  "+", ".join(pc(a,'expanded') for a in ['expanded','expanded_below','expanded_late','expanded_equal','stale']), dict(late))
    print("  "+", ".join(pc(a,'children') for a in ['children','children_below','children_late','finishes']))
    print("  "+", ".join(pc(a,'runs') for a in ['batches','runs','short_runs','actions']), pc('short_labels','expanded'))
    print("  "+", ".join(pc(a,'lanes') for a in ['lanes','unpaid','finished']))
    print("  "+", ".join(pc(a,'kept') for a in ['kept','fast','slow_live','slow_dead','slow_error','slow_finish_low','slow_finish','cut']))
    print("  "+", ".join(pc(a,'short') for a in ['short','short_live','short_dead','short_error','short_finish_low','short_finish']))
    for i in '012': print("  order",i,", ".join(pc(a+i,'blocks'+i) for a in ['blocks','dropped','dropped_low','corner']))
    print("  ",pc('run_corner','run_blocks'),pc('corner_wrong','blocks0'))
