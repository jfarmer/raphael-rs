"""report.py <folder with counts-*.jsonl>: gate 1. Sums by type, and the best possible saving."""
import collections,glob,json,statistics as st,sys
NAMES=['full','specialist','below','charges','adversarial','most search']; V=['duration','steps','duration,steps','duration,steps,ties']
C=collections.defaultdict(dict)
for f in glob.glob(sys.argv[1]+'/**/counts-*.jsonl',recursive=True):
    for r in map(json.loads,open(f)): C[r['group'],r['craft']][r['variant']]=r
print(len(C),'crafts'); bad=[(k,{v:r['answer'][-120:] for v,r in x.items()}) for k,x in C.items() if len(x)<5 or not all(r['counts'] for r in x.values())]
print('without counts:',bad)
G=[[x for k,x in sorted(C.items()) if k[0]==g and len(x)==5 and all(r['counts'] for r in x.values())] for g in range(6)]
total=lambda r:r['phases'][1]; search=lambda r:r['phases'][1]-r['phases'][0]-float(r['extend'] or 0); n=lambda r,k='processed':r['counts'][k]
for g,name in enumerate(NAMES):
    X=G[g]; T=sum(total(x['']) for x in X); S=sum(search(x['']) for x in X); shares=[search(x[''])/total(x['']) for x in X]
    print(f"\n== {name}: {len(X)} crafts, {T:.2f} s, search {S:.2f} s = {100*S/T:.1f}% (mean share {100*st.fmean(shares):.1f}%), extension {sum(float(x['']['extend']) for x in X):.2f} s, full quality reached on {sum(x['']['answer'].split(',')[0]==k.split(',')[3] for x in X for k in [x['']['craft']])}")
    for v in ['']+V:
        c=[sum(n(x[v],'classes')[i] for x in X) for i in range(5)]; p=sum(n(x[v]) for x in X); p0=sum(n(x['']) for x in X)
        avoided=[1-n(x[v])/n(x['']) for x in X]; saved=[a*search(x['']) for a,x in zip(avoided,X)]
        print(f"{v or 'today':20} processed {p:>11,} {100*(p/p0-1):+6.1f}% | inserted {sum(n(x[v],'inserted') for x in X):>13,} {100*(sum(n(x[v],'inserted') for x in X)/sum(n(x[''],'inserted') for x in X)-1):+6.1f}% | dropped {sum(n(x[v],'dropped') for x in X):,}, popped {sum(n(x[v],'popped') for x in X):,}")
        print(f"{'':20} better quality/steps/seconds, equal, worse: "+', '.join(f'{100*k/p:.1f}%' for k in c)+f" | median craft {100*st.median(-a for a in avoided):+.1f}%, more nodes on {sum(a<0 for a in avoided)}")
        if v:
            d=lambda k:sum((x[v][k] or '')!=(x[''][k] or '') for x in X)
            print(f"{'':20} BEST SAVING sum {sum(saved):.3f} s = {100*sum(saved)/T:.2f}%, mean craft {100*st.fmean(s/total(x['']) for s,x in zip(saved,X)):.2f}% | search measured {sum(search(x[v]) for x in X):.2f} s ({100*(sum(search(x[v]) for x in X)/S-1):+.1f}%) | other answer {d('answer')}, other uncapped quality {d('uncapped')}, other macro {d('actions')}")
    top=sorted(X,key=lambda x:-search(x['']))[:4]
    for x in top: print('   ',x['']['craft'],x['']['answer'],f"{total(x['']):.2f} s, search {search(x['']):.2f} s",[f"{n(x[v]):,}" for v in ['']+V],n(x[''],'classes'))
print('\n== limit for a better bound on the seconds: processed nodes that `duration,steps` still expands only because their seconds could be lower than those of the answer')
for g,name in enumerate(NAMES):
    X=G[g]; v='duration,steps'; T=sum(total(x['']) for x in X); saved=[n(x[v],'classes')[2]/n(x[v])*search(x['']) for x in X]
    slack=[int(x['']['answer'].split(',')[2])-2*int(x['']['answer'].split(',')[1])-1 for x in X]
    print(f"  {name:13} {sum(n(x[v],'classes')[2] for x in X):,} of {sum(n(x[v]) for x in X):,} nodes; {sum(saved):.2f} s of {T:.2f} s = {100*sum(saved)/T:.1f}%, mean craft {100*st.fmean(s/total(x['']) for s,x in zip(saved,X)):.1f}%; seconds of the answer above 2 x steps + 1: median {st.median(slack):.0f}, {min(slack)} to {max(slack)}")
