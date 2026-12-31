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
NAMES=['progress only','and a touch','and Innovation','and Great Strides']
def cands(x,s,n):
    c=x['craft'].split(','); ch=max(int(c[7]),1); small=(s.enough or [[0,0]])[0][1]; columns=(1000*int(c[2])//(300*int(c[4]))+1)//8*8+8
    o={'small_work':small,'0.3 rule':max(small,.3*small*columns/8)}; hn,hm,hw,pairs=s.graph
    for k,name in enumerate(NAMES):
        _,nodes,mv,cells,up,lay,parts=n[k]; ok=nodes or 1e99; o['pairs, '+name]=pairs*ch*cells/ok; o['moves, '+name]=hm*ch*cells/ok; o['ways, '+name]=hw*ch*cells/ok
    o['pairs of nodes, no charges']=o['pairs, progress only']
    return o
for label,keep in (('normal',lambda x:x['group'] not in('charges list','strict')),('charges list',lambda x:x['group']=='charges list')):
    R=[r for r in rows if keep(r[0])]; Q=[r for r in R if r[1].enough]; P=[r for r in Q if r[1].plans[-1].width]
    print(f'\n## {label}: {len(R)} with a plan, {len(Q)} ask')
    for k,name in enumerate(NAMES):
        print('  small table',name,'nodes',[q([r[2][k][1] for r in R],p) for p in(0,.5,.9,1)],'explore ms',[round(q([r[3][k][0] for r in R],p)/1e6,3) for p in(0,.5,.9,1)],'layout ms',[round(q([r[3][k][1] for r in R],p)/1e6,3) for p in(0,.5,.9,1)],'; plan ms',[round(q([r[1].plans[-1].total for r in R],p)/1e6,2) for p in(0,.5,.9,1)])
    U=[r for r in Q if r[1].plans[-1].fate in UNUSED]; tu=sum(r[1].plans[-1].total for r in U)/1e9
    for name in cands(*Q[0][:3]):
        ratio=[cands(x,s,n)[name]/s.plans[-1].work for x,s,n,t in P]
        av=[r for r in U if all(v[0]<=max(v[1],cands(*r[:3])[name]) for v in r[1].enough)]
        wrong=[r for r in P if any(v[2] and v[0]<=cands(*r[:3])[name] for v in r[1].enough)]
        print(f'  {name:32} / real: '+' '.join(f'{q(ratio,p):.2f}' for p in(0,.01,.1,.5,.9,.99,1))+f' | above real {sum(v>1 for v in ratio)}/{len(ratio)} | avoids {len(av)}/{len(U)} unused, {sum(r[1].plans[-1].total for r in av)/1e9:.2f} of {tu:.2f} s | other answers {len(wrong)}')
        if label=='normal' and 0<len(wrong)<9:
            for r in wrong: print('        ',r[0]['craft'],'real',round(r[1].plans[-1].work/1e6),'M number',round(cands(*r[:3])[name]/1e6),'M asked at',[round(v[0]/1e6) for v in r[1].enough])
print('\nCrafts whose number of pairs is above the real work: craft, ratio, layers, nodes Contour reaches / Horizon nodes, mean last layer of Contour / layers, same for the small table, real M, asked at, answer')
for x,s,n,t in rows:
    if not(s.enough and s.plans[-1].width): continue
    r=cands(x,s,n)['pairs of nodes, no charges']/s.plans[-1].work
    r=cands(x,s,n)['moves, and a touch']/s.plans[-1].work
    if r>1:
        k=s.plans[-1].sketch; m=n[1]; print(f"  {x['craft']:52} {r:.2f} {k[5]:4} {k[0]:5}/{s.graph[0]:5} {k[2]/k[0]/k[5]:.2f} moves possible {k[4]/k[3]:.2f} refused {len(s.plans[-1].widths)-1} {s.plans[-1].work/1e6:8.1f}",[(round(v[0]/1e6,1),v[2]) for v in s.enough],s.plans[-1].fate)
