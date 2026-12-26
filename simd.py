import re,sys
from collections import Counter
PAD=re.compile(r'^(nop|int3|xchg %ax,%ax|data16|cs nop|ud2$)')
def load(p):
    fs=[];cur=None
    for l in open(p,errors='replace'):
        m=re.match(r'^[0-9a-f]+ <(.*)>:',l)
        if m: cur=(m[1],[]);fs.append(cur);continue
        m=re.match(r'^\s*[0-9a-f]+:\s+(.*)',l)
        if m and cur:
            t=re.sub(r'\s+',' ',m[1].split(' <')[0]).strip()
            if t and not PAD.match(t): cur[1].append(t)
    return fs
def is_simd(i):
    m=i.split()[0]
    return bool(re.search(r'%[xy]mm|\bv\d+\b|\bq\d+\b|\bv\d+\.',i)) and not re.search(r'(ss|sd|sdl|sdq|ssl|ssq)$',m)
def is_move(i):
    m=i.split()[0]
    if re.match(r'^v?mov(aps|ups|apd|upd|dqa|dqu)$',m): return True
    return bool(re.match(r'^(ldr|str|ldp|stp|ldur|stur|mov|ldnp|stnp)(\.16b)?$',m))
op=lambda i:i.split()[0]
o,n=load(sys.argv[1]),load(sys.argv[2])
for name,f in(('old',o),('new',n)):
    a=[i for _,b in f for i in b]; s=[i for i in a if is_simd(i)]
    print(name,'functions',len(f),'instructions',len(a),'SIMD',len(s),'SIMD moves',sum(map(is_move,s)),'other SIMD',sum(not is_move(i) for i in s))
def ops(f): return Counter(op(i) for _,b in f for i in b if is_simd(i))
a,b=ops(o),ops(n)
print('SIMD opcodes that differ',{k:(a[k],b[k]) for k in sorted(a.keys()|b.keys()) if a[k]!=b[k]})
seq=lambda b:tuple(map(op,b))
co,cn=Counter(seq(b) for _,b in o),Counter(seq(b) for _,b in n)
def rest(f,c):
    c=c.copy();r=[]
    for x in f:
        if c[seq(x[1])]>0:c[seq(x[1])]-=1
        else:r.append(x)
    return r
ro,rn=rest(o,cn),rest(n,co)
print('functions with another opcode sequence',len(ro),len(rn))
short=lambda s:re.sub(r'17h[0-9a-f]{16}E?.*','',s)[-90:]
ar=lambda b:tuple(op(i) for i in b if is_simd(i) and not is_move(i))
for name,r in(('old',ro),('new',rn)):
    for s,b in sorted(r,key=lambda x:-len(x[1])): print(name,len(b),'SIMD',sum(map(is_simd,b)),'without moves',len(ar(b)),short(s))
xa,xb=Counter(ar(b) for _,b in ro if ar(b)),Counter(ar(b) for _,b in rn if ar(b))
print('SIMD sequences without moves: only old',[len(q) for q in (xa-xb).elements()],'only new',[len(q) for q in (xb-xa).elements()])
