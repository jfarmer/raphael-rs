"""rules.py <folder> <count|time> [charges]: who asked for the unused plans, the stages of a plan, and whether early numbers give the same answers."""
import collections,statistics as st,sys
from read import *
STAGES=['explore','make_graph','merge_equal','record_rule','node_layers','node_order','width','round_covers','rows','row_order','pack_moves','merge_rows','reach','strips','cell_bytes','earns','estimate','rest']
G=1e9; pct=lambda v,q:sorted(v)[min(len(v)-1,int(q*len(v)))]
folder,prefix=sys.argv[1:3]; charges=len(sys.argv)>3
D={c:s for c,(g,s) in load(folder,prefix,1,2 if prefix=='count' else 1).items() if (g=='charges list')==charges}; P=[(c,s,p) for c,s in D.items() for p in s.plans]; U=[x for x in P if x[2].fate in UNUSED]; W=[x for x in P if x[2].fate=='filled']
total=sum(s.total for s in D.values()); print(sys.argv[1:],len(D),'crafts,',len(P),'plans,',len(U),'unused,',len(W),'filled; all solves',round(total/G,1),'G')
print('\nUnused plans by the caller that asked first, what became of them, and who ended the solve')
C=collections.defaultdict(list)
for c,s,p in U: C[CALLER[p.caller],p.fate,{1:'Horizon solved',2:'handed to Contour',3:'error'}.get(s.horizon)].append((c,s,p))
def changed(s): return any(v[2] for v in s.enough) or s.wide is not None or any(v[3] for v in s.due)
for k,v in sorted(C.items(),key=lambda x:-len(x[1])): print('  ',k,len(v),'plans',round(sum(p.total for *_,p in v)/G,2),'G; answer changed what Horizon did:',sum(changed(s) for _,s,_ in v))
print('\nAnswers of the first-tables question (all plans)'); A=collections.Counter()
for c,s,p in P:
    if p.caller==1: A['yes' if any(v[2] for v in s.enough) else 'no',p.fate]+=1
print('  ',dict(A)); print('   questions per craft that asks',collections.Counter(len(s.enough) for _,s,p in P if p.caller==1).most_common(8))
print('   column width: wide',sum(s.wide is not None for s in D.values()),'; asked',sum(any(a[0]==2 for a in s.asks) for s in D.values()))
print('   the later question about the search (work of the search):',sum(bool(s.due) for s in D.values()),'crafts ask,',sum(any(v[3] for v in s.due) for s in D.values()),'get yes')
print('\nStages, G (instructions or ns) and share'); 
for name,X in (('unused',U),('filled',W)):
    t=sum(p.total for *_,p in X) or 1; a=0; print('  ',name,round(t/G,2))
    for n in STAGES:
        v=sum(p.stages.get(n,0) for *_,p in X); a+=v
        if v>.002*t: print(f'      {n:13}{v/G:9.2f}{100*v/t:6.1f}%   so far {100*a/t:5.1f}%')
    r=[sum(w['cost'] for w in p.widths[:-1 if p.width else None]) for *_,p in X]; n=collections.Counter(len(p.widths)-bool(p.width) for *_,p in X); print('      refused widths per plan',dict(sorted(n.items())),f'their instructions {sum(r)/G:.2f} ({100*sum(r)/t:.1f}%)')
    print('      budgets that share cells',dict(collections.Counter(p.widths[-1]['estimates'][-1][0] for *_,p in X if p.width)),' wide columns',sum(p.width==2 for *_,p in X))
    print('      sketch itself',round(sum(p.sketch_cost for *_,p in X if p.sketch)/G,3))
def cols(d): return (int(d)//8+1)*8
def demand(p,step): # from the demand of the first width that was laid out
    for w in p.widths:
        if 'numbers' in w: return -(-w['numbers'][2]*w['step']//step)
def sketch(p,room=1.2e9*1.193): # `room`: TABLE_BYTES
    """Work and width from the graph and the layers of its nodes, as if every layer had all columns."""
    for i,w in enumerate(p.widths):
        d=demand(p,w['step'])
        if d is None: return None
        if p.sketch[2]*cols(d)*2/3*FIT<=ROOM: return p.sketch[4]*cols(d),i
    return (p.sketch[4]*cols(demand(p,p.widths[-1]['step'])),len(p.widths)-1) if p.widths else None
ROOM=((1<<32)//10*9)//3; FIT=.6
def way(s,c):
    small=s.enough[0][1] if s.enough else s.first[3] if s.first else None
    return small
R=collections.defaultdict(list)
for c,s,p in P:
    if not p.width: continue
    e=sketch(p); d=cols(demand(p,p.widths[-1]['step'])); R['sketch / real updates'].append((e[0]/p.work,c)); R['same width as the plan'].append((e[1]==len(p.widths)-1,c))
    R['layout (before earns) / real updates'].append((p.widths[-1]['numbers'][1]/p.work,c)); R['real / (moves x layers x 8 columns)'].append((p.work/(8*p.sketch[4]),c))
    if way(s,c): R['real / small_work'].append((p.work/way(s,c),c)); R['real / (small_work x columns / 8)'].append((p.work/(way(s,c)*cols(demand(p,p.widths[0]['step']))/8),c))
print('\nEarly numbers against the real number of cell updates')
for n,v in R.items():
    x=[a for a,_ in v]
    if n.startswith('same'): print(f'   {n}: {sum(x)} of {len(x)}'); continue
    print(f'   {n:40} least {min(x):7.3f}  1% {pct(x,.01):7.3f}  10% {pct(x,.1):7.3f}  median {pct(x,.5):7.3f}  90% {pct(x,.9):7.3f}  99% {pct(x,.99):7.3f}  most {max(x):8.3f}')
def answers(s,cost):
    """Whether `cost` gives the recorded answers to both kinds of question about the work."""
    a=[(v[0],bool(v[2])) for v in s.enough]+[(v[0],bool(v[3])) for v in s.due]
    return all((cost<=w)==yes for w,yes in a)
def report(name,cost):
    same=wrong=0; bad=[]; harm=0
    for c,s,p in P:
        if not p.width or not(s.enough or s.due) or len(s.plans)>1: continue
        e=cost(c,s,p)
        if e is None: continue
        if answers(s,e): same+=1
        else: wrong+=1; bad.append((s.total,c,[(v[0]/p.work,bool(v[2])) for v in s.enough][:4],round(e/p.work,2)))
    print(f'   {name:52} same answers {same}, other {wrong} ({100*wrong/max(1,same+wrong):.1f}%), those solves take {sum(b[0] for b in bad)/G:.1f} G'); return bad
print('\nDo early numbers give the same answers on every craft that asks about the work?')
b=report('sketch',lambda c,s,p:sketch(p)[0]); [print('       ',x) for x in sorted(b,reverse=True)[:4]]
for f in (.9,.8,.7,.6,.5,.4): report(f'sketch x {f}',lambda c,s,p:f*sketch(p)[0])
report('layout of the accepted width, before earns',lambda c,s,p:p.widths[-1]['numbers'][1])
for f in (1,2,3,4,6,8,12,20): report(f'small_work x {f}',lambda c,s,p:f*way(s,c) if way(s,c) else None)
for f in (.3,.5,.7,1,1.5): report(f'small_work x columns / 8 x {f}',lambda c,s,p:f*way(s,c)*cols(demand(p,p.widths[0]['step']))/8 if way(s,c) else None)
print('\nA "no" without a plan if the work is under a multiple of small_work, else plan as now')
qs=[(c,s,p) for c,s,p in P if s.enough and p.caller==1 and len(s.plans)==1]
for f in (1,1.5,2,3,4,5,6,8,10,15,20,1e9):
    avoided=[(c,s,p) for c,s,p in qs if p.fate in UNUSED and all(v[0]<=f*v[1] for v in s.enough) and not s.due and not any(a[0]==2 for a in s.asks)]
    wrong=[(c,s,p) for c,s,p in qs if any(v[2] and v[0]<=f*v[1] for v in s.enough)]
    print(f'   x {f:<6g} avoids {len(avoided):5} unused plans, {sum(p.total for *_,p in avoided)/G:8.2f} G; wrong "no" on {len(wrong)} crafts, which take {sum(s.total for _,s,_ in wrong)/G:.1f} G')
print('\nThe same with small_work x columns / 8 (all columns at the finest width that is tried first)')
def big(c,s,p): return way(s,c)*cols(demand(p,p.widths[0]['step']))/8
for f in (.1,.15,.2,.25,.3,.35,.4,.45,.5,.6,.7,.85):
    avoided=[(c,s,p) for c,s,p in qs if p.fate in UNUSED and all(v[0]<=max(v[1],f*big(c,s,p)) for v in s.enough) and not s.due and not any(a[0]==2 for a in s.asks)]
    wrong=[(c,s,p) for c,s,p in qs if any(v[2] and v[0]<=f*big(c,s,p) for v in s.enough)]
    print(f'   x {f:<5g} avoids {len(avoided):5} unused plans, {sum(p.total for *_,p in avoided)/G:8.2f} G of {sum(p.total for *_,p in qs if p.fate in UNUSED)/G:.2f}; wrong "no" on {len(wrong)} crafts, which take {sum(s.total for _,s,_ in wrong)/G:.1f} G')
print('\nAfter the graph (sketch): "no" if the work is under f x sketch, "yes" from the sketch on, else plan on. Saves the rest of the plan')
for f in (.1,.2,.3,.4,.5,.6,.7,.8,.9,1):
    late=lambda p:sum(p.stages.get(n,0) for n in STAGES[6:]); sk=lambda p:sketch(p)[0]
    saved=[(c,s,p) for c,s,p in qs if p.fate in UNUSED and p.width and all(v[0]<=f*sk(p) for v in s.enough)]
    wrong=[(c,s,p) for c,s,p in qs if p.width and any(v[2] and v[0]<=f*sk(p) for v in s.enough)]
    print(f'   x {f:<4g} saves {sum(late(p) for *_,p in saved)/G:8.2f} G on {len(saved)} unused plans; wrong "no" on {len(wrong)}')
print('\nNearest questions: work / real updates at the last "no" and the first "yes"')
no=sorted((max(v[0]/p.work for v in s.enough if not v[2]),c) for c,s,p in qs if p.width and any(not v[2] for v in s.enough)); yes=sorted((min(v[0]/p.work for v in s.enough if v[2]),c) for c,s,p in qs if p.width and any(v[2] for v in s.enough))
print('   last no: ',[round(pct([x for x,_ in no],q),2) for q in(0,.1,.25,.5,.75,.9,1)]); print('   first yes:',[round(pct([x for x,_ in yes],q),2) for q in(0,.1,.25,.5,.75,.9,1)] if yes else None)
