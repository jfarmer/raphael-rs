"""small_report.py <folder>: compares numbers from the table with only the progress actions with the real work of Contour's table."""
import collections,glob,json,statistics as st,sys
from read import *
q=lambda v,p:sorted(v)[min(len(v)-1,int(p*len(v)))]; rows=[]
for f in glob.glob(sys.argv[1]+'/**/small-*.jsonl',recursive=True):
    for x in map(json.loads,open(f)):
        s=parse(x['log'],1); n=[]; t=[]; log=x['log']
        for i,e in enumerate(log):
            if e[0]=='small': j=next(j for j in range(i,len(log)) if log[j][0]=='small_numbers'); n.append(log[j][3]+[log[j-1][3] if log[j-1][0]=='small_parts' else [0]*32]); t.append((log[i+1][1]-e[1],log[j][1]-log[i+1][1]))
        s.graph=next(e[3] for e in log if e[0]=='horizon_graph') if n else None
        if n and s.plans: rows.append((x,s,n,t))
print(len(rows),'crafts with a plan')
V=x=None
def cands(x,s,n):
    c=x['craft'].split(','); ch=max(int(c[7]),1); small=(s.enough or [[0,0]])[0][1]; layers=int(c[0])//2; moves=small/(ch*8*layers); columns=(1000*int(c[2])//(300*int(c[4]))+1)//8*8+8
    o={'small_work':small,'0.3 rule':max(small,.3*small*columns/8)}
    for k,name in enumerate(('with charges','no charges')):
        _,nodes,mv,cells,up,lay,parts=n[k]
        if nodes: o[f'cells per node, {name}']=moves*ch*cells/nodes; o[f'updates per move, {name}']=moves*ch*up/mv
        else: o[f'cells per node, {name}']=o[f'updates per move, {name}']=0
    
    _,nodes,mv,cells,up,lay,parts=n[1]; hn,hm,hw,pairs=s.graph; ok=nodes or 1e99
    o['distinct moves, no charges']=hm*ch*cells/ok; p=s.plans[-1]; o['pairs of nodes, no charges']=pairs*ch*cells/ok
    for f in(26,28,30): o[f'moves, layers up to {f}/32']=hm*ch*parts[f-1]/(mv or 1e99); o[f'pairs, layers up to {f}/32']=pairs*ch*parts[f-1]/(mv or 1e99)
    if p.sketch: o['Contour moves, no charges']=p.sketch[1]*cells/ok; o['Horizon distinct x real average']=hm*ch*p.work/p.sketch[1]
    return o
for label,keep in (('normal',lambda x:x['group'] not in('charges list','strict')),('charges list',lambda x:x['group']=='charges list')):
    R=[r for r in rows if keep(r[0])]; Q=[r for r in R if r[1].enough]; P=[r for r in Q if r[1].plans[-1].width]
    print(f'\n## {label}: {len(R)} with a plan, {len(Q)} ask')
    for k,name in enumerate(('with charges','no charges')):
        print('  small table',name,'nodes',[q([r[2][k][1] for r in R],p) for p in(0,.5,.9,1)],'explore ms',[round(q([r[3][k][0] for r in R],p)/1e6,3) for p in(0,.5,.9,1)],'layout ms',[round(q([r[3][k][1] for r in R],p)/1e6,3) for p in(0,.5,.9,1)],'; plan ms',[round(q([r[1].plans[-1].total for r in R],p)/1e6,2) for p in(0,.5,.9,1)])
    U=[r for r in Q if r[1].plans[-1].fate in UNUSED]; tu=sum(r[1].plans[-1].total for r in U)/1e9
    for name in cands(*Q[0][:3]):
        ratio=[cands(x,s,n)[name]/s.plans[-1].work for x,s,n,t in P]
        av=[r for r in U if all(v[0]<=max(v[1],cands(*r[:3])[name]) for v in r[1].enough)]
        wrong=[r for r in P if any(v[2] and v[0]<=cands(*r[:3])[name] for v in r[1].enough)]
        print(f'  {name:32} / real: '+' '.join(f'{q(ratio,p):.2f}' for p in(0,.01,.1,.5,.9,.99,1))+f' | above real {sum(v>1 for v in ratio)}/{len(ratio)} | avoids {len(av)}/{len(U)} unused, {sum(r[1].plans[-1].total for r in av)/1e9:.2f} of {tu:.2f} s | other answers {len(wrong)}')
        if label=='normal' and 0<len(wrong)<9:
            for r in wrong: print('        ',r[0]['craft'],'real',round(r[1].plans[-1].work/1e6),'M number',round(cands(*r[:3])[name]/1e6),'M asked at',[round(v[0]/1e6) for v in r[1].enough])
