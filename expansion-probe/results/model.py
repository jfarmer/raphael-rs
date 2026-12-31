"""Estimate: what if the search removed the limit after pass k? From the runs of `orders`."""
import json,sys,math,collections,statistics as st
rows=[json.loads(l) for p in sys.argv[1:] for l in open(p)]
mode='off'
if '--estimate' in sys.argv: mode='estimate'
def curve(r):
    b=int(r['craft'].split(',')[5]); pts=[]
    for m,g in [('wide',0),('wide-quarter',.25),('wide-half',.5),('wide-one',1)]:
        x=r['runs'][m]; pts.append((g*b,st.mean(sum(p[3] for p in y['passes']) for y in x)/1e9,x[0]['expanded']))
    def f(g,i):
        for a,c in zip(pts,pts[1:]):
            if g<=c[0] or c is pts[-1]:
                s=(math.log(max(c[i],1e-6))-math.log(max(a[i],1e-6)))/(c[0]-a[0])
                return a[i]*math.exp(max(s,0)*(g-a[0]))
    return f
RULES={
 'best k':None,
 'no better macro in 1 pass':lambda P,k:k>0 and P[k][1]>0 and P[k][1:3]==P[k-1][1:3],
 'same quality in 1 pass':lambda P,k:k>0 and P[k][1]>0 and P[k][1]==P[k-1][1],
 'same in 2 passes':lambda P,k:k>1 and P[k][1]>0 and P[k][1]==P[k-1][1]==P[k-2][1],
}
G=collections.defaultdict(lambda:collections.defaultdict(float)); N=collections.Counter()
for r in rows:
    if 'runs' not in r: continue
    g=r['group']; f=curve(r); N[g]+=1
    x=r['runs'][mode][0]; P=x['passes']; q=int(x['answer'].split(',')[0])
    total=sum(p[3] for p in P)/1e9; G[g]['now']+=st.mean(sum(p[3] for p in y['passes']) for y in r['runs']['off'])/1e9; G[g]['seconds']+=st.mean(y['seconds'] for y in r['runs']['off'])
    G[g]['wide']+=f(0,1)
    def cost(k):
        t=sum(p[3] for p in P[:k+1])/1e9; e=P[k][6]; w=f(q-P[k][1],2); 
        if P[k][1]==0: return 1e9
        # The labels that were already expanded are not expanded again.
        return t+f(q-P[k][1],1)*max(0.0,1-e/w)
    costs=[cost(k) for k in range(len(P))]
    G[g]['best k']+=min(min(costs),total)
    for n,rule in RULES.items():
        if rule is None: continue
        k=next((k for k in range(len(P)) if rule(P,k)),None)
        G[g][n]+=total if k is None else min(costs[k],1e6)
for g,v in G.items(): print(g,N[g],{k:f"{x:.2f}" + ('' if k in('now','seconds') else f" ({100*(x-v['now'])/v['seconds']:+.0f}%)") for k,x in v.items()})
