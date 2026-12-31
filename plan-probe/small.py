"""small.py: solves the crafts of gate1/sample.json that made a plan, and keeps the notes about the small table."""
import json,os,re,subprocess,sys
H=os.path.dirname(os.path.abspath(__file__)); part,parts,program,output=int(sys.argv[1]),int(sys.argv[2]),sys.argv[3],sys.argv[4]
crafts=[x for x in json.load(open(H+'/gate1/sample.json'))['crafts'] if x['group'] not in('under 10 ms','1 s and more')]+[dict(craft=x['craft'],group=x['group'],answer=None) for x in json.load(open(H+'/gate2/check.json'))[:400]]
with open(output,'w') as out:
    for x in crafts[part::parts]:
        p=subprocess.run([program,x['craft'],'600','sketch'],env=dict(os.environ,RAYON_NUM_THREADS='4'),capture_output=True,text=True).stdout; log=[]
        for l in p.split('RESULT')[-1].splitlines():   # the last solve
            if l.startswith('P '): _,n,t,i,v=l.split(' ',4); log.append([n,int(t),int(i),json.loads(v)])
        log=[e for e in log if e[0]!='due']; out.write(json.dumps(dict(x,log=log))+'\n')
print('done')
