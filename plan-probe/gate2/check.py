"""check.py <part> <parts> <program> <output>: solves fresh crafts twice in one process with each mode and compares every decision of the second solve."""
import json,os,re,subprocess,sys
H=os.path.dirname(os.path.abspath(__file__)); part,parts,program,output=int(sys.argv[1]),int(sys.argv[2]),sys.argv[3],sys.argv[4]; different=0
with open(output,'w') as out:
    for x in json.load(open(H+'/check.json'))[part::parts]:
        r={}
        for mode in ('base','replay','early'):
            p=subprocess.run([program,x['craft'],'600',mode],env=dict(os.environ,RAYON_NUM_THREADS='4'),capture_output=True,text=True).stdout
            results=re.findall(r'RESULT (\S+) ([\d.]+) threads \d+ (.*)',p); d=re.findall(r'DECISIONS (\d+) ([\d.]+) (\S*)',p); a,t,s=results[1]; n,q,e=d[1]
            r[mode]=dict(answer=a,seconds=float(t),stats=s,plans=int(n),plan_seconds=float(q),decisions=e,enough=[json.loads(v) for v in re.findall(r'P enough \d+ \d+ (\[.*\])',p.split('RESULT')[2])],filled=e.count('filled'))
        same={m:all(r[m][k]==r['base'][k] for k in ('answer','stats','decisions')) for m in ('replay','early')}
        if not all(same.values()): different+=1; print('DIFFERENT',x['craft'],same,{m:(v['answer'],v['stats'],v['decisions']) for m,v in r.items()},flush=True)
        out.write(json.dumps(dict(x,part=part,same=same,modes=r))+'\n')
print('crafts with another decision, answer or work count:',different)
