"""sum.py <run> <time|count> [run that gives the times for the groups]: how much the used and the unused plans take, by group."""
import collections,sys
from read import *
run,kind=sys.argv[1:3]; k=1 if kind=='time' else 2; unit,scale=('s',1e9) if k==1 else ('G instructions',1e9)
D=load(run,k); T=load(sys.argv[3],1) if len(sys.argv)>3 else D
bad=[c for c,(r,x,s) in D.items() if s is None]; print(run,len(D),'crafts, without a result:',bad[:5]); D={c:v for c,v in D.items() if v[2]}
fates=collections.Counter(p.fate for _,_,s in D.values() for p in s.plans); print('plans by fate',dict(fates),'; crafts with two plans',sum(len(s.plans)>1 for *_,s in D.values()))
UNUSED={'unused','proof','no table'}
def line(name,cs):
    v=[D[c][2] for c in cs]; tot=sum(s.total for s in v); n=len(v)
    if not n: return
    u=[(s,p) for s in v for p in s.plans if p.fate in UNUSED]; w=[(s,p) for s in v for p in s.plans if p.fate=='filled']; have=sum(bool(s.plans) for s in v)
    cu=len({id(s) for s,_ in u}); cw=len({id(s) for s,_ in w}); tu=sum(p.total for _,p in u); tw=sum(p.total for _,p in w); au=sum({id(s):s.total for s,_ in u}.values()); aw=sum({id(s):s.total for s,_ in w}.values())
    f=lambda x:f'{x/scale:9.3f}'; q=lambda a,b:f'{100*a/b:5.2f}%' if b else '    - '
    print(f'{name:26}{n:6}{f(tot)} | plan {have:5} ({100*have/n:4.1f}%) | unused {cu:5} ({100*cu/n:4.1f}%) {f(tu)} {q(tu,tot)} of all, {q(tu,au)} of their solves{f(au)} | used {cw:5}{f(tw)} {q(tw,tot)} of all, {q(tw,aw)} of theirs')
def seconds(c): return T[c][1]['seconds'] if c in T and T[c][1] else None
def kinds(c):
    v=c.split(','); a=int(v[8]); yield 'specialist' if a&3 else 'not specialist'
    yield 'charges' if v[7]!='0' else 'no charges'; yield 'strict' if v[10]=='1' else 'not strict'; yield 'adversarial' if v[9]=='1' else 'normal mode'
if __name__=='__main__':
    print(f'in {unit}'); line('all',D)
    for lo,hi in ((0,.01),(.01,.1),(.1,1),(1,1e9)): line(f'{1000*lo:.0f} to {1000*hi:.0f} ms' if hi<1e9 else '1 s and more',[c for c in D if (t:=seconds(c)) is not None and lo<=t<hi])
    G=collections.defaultdict(list)
    for c in D:
        for n in kinds(c): G[n].append(c)
        v=c.split(',')
        if v[7]!='0': G['charges: '+('4' if v[7]=='4' else v[7])+(' adversarial' if v[9]=='1' else ' normal')].append(c)
    for n in sorted(G): line(n,G[n])
    print('crafts that lose the most')
    worst=sorted(((sum(p.total for p in s.plans if p.fate in UNUSED),c) for c,(_,_,s) in D.items()),reverse=True)[:10]
    for t,c in worst: s=D[c][2]; print(f'  {c:52}{t/scale:8.4f} of {s.total/scale:8.4f} {unit} ({100*t/s.total:4.1f}%), asked by {[CALLER[p.caller] for p in s.plans]}, '+('Horizon solved it' if s.horizon==1 else 'Contour solved it' if s.horizon==2 else 'error'))
