# Count instructions and packed vector instructions of each solver function in two programs.
import collections,re,subprocess,sys
def count(path):
    n=collections.Counter(); v=collections.Counter(); f=None
    p=subprocess.Popen(['objdump','-d','--no-show-raw-insn','-C',path],stdout=subprocess.PIPE,text=True)
    for l in p.stdout:
        m=re.match(r'^[0-9a-f]+ <(.*)>:$',l)
        if m: f=re.sub(r'::h[0-9a-f]{16}|\.llvm\.\d+','',m[1]); continue
        if f is None or 'tropical' not in f or '\t' not in l: continue
        op=l.split('\t')[1].split()[0]; n[f]+=1
        v[f]+= bool(re.match(r'v?(p(?!op|ush|ause)|(add|sub|mul|and|or|xor|min|max|unpck|shuf)\w*p[sd]$)',op))
    return n,v
(a,av),(b,bv)=map(count,sys.argv[1:3])
print('total instructions',sum(a.values()),sum(b.values()),'vector',sum(av.values()),sum(bv.values()))
for f in sorted(set(a)|set(b),key=lambda f:-max(av[f],bv[f])):
    if max(av[f],bv[f])>=20 : print(f'{av[f]:6}{bv[f]:6} of {a[f]:6}{b[f]:6}', '  ' if av[f]==bv[f] else '* ', f[:170])
