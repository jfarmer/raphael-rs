import json,sys,collections
rows=[json.loads(l) for p in sys.argv[1:] for l in open(p)]
for g in ['specialist','below','charges','adversarial','most work','most work, other modes']:
    R=[r for r in rows if r['group']==g]
    if not R: continue
    T=sum(r['total'] for r in R); M=sum(r['misses'] for r in R)
    f=collections.Counter(); m=collections.Counter(); fn=collections.Counter(); ln=collections.Counter(); lm=collections.Counter()
    for r in R:
        for a,b,n in r['lines']: f[a]+=n; ln[a,b]+=n
        for a,b,n in r['line_misses']: m[a]+=n; lm[a,b]+=n
        for a,b,n in r['functions']: fn[b]+=n
    print('==',g,len(R),'crafts',round(T/1e9,1),'G instructions',round(M/1e6,1),'M last level misses')
    print('  files:',', '.join(f"{a} {100*n/T:.1f}%" for a,n in f.most_common(22)))
    print('  misses:',', '.join(f"{a} {100*n/M:.1f}%" for a,n in m.most_common(10)))
    print('  miss lines:',', '.join(f"{a}:{b} {100*n/M:.1f}%" for (a,b),n in lm.most_common(8)))
    print('  functions:',' | '.join(f"{a[:90]} {100*n/T:.1f}%" for a,n in fn.most_common(16)))
    if len(sys.argv)>1 and g.startswith('most'): print('  lines:',', '.join(f"{a}:{b} {100*n/T:.1f}%" for (a,b),n in ln.most_common(60)))
