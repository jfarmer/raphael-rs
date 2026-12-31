"""check.py <part> <parts> <base program> <prototype program> <output>: solves fresh crafts twice in one process with the base, the 0.3 rule and the prototype, and compares the answers, the actions and every decision of the second solve."""
import json,os,re,subprocess,sys
H=os.path.dirname(os.path.abspath(__file__)); part,parts=map(int,sys.argv[1:3]); base,prototype,output=sys.argv[3:]
with open(output,'w') as out:
    for x in json.load(open(H+'/check.json'))[part::parts]:
        r={}
        for name,program,mode in (('base',base,'base'),('rule',base,'early'),('calculated',prototype,'base')):
            p=subprocess.run([program,x['craft'],'600',mode],env=dict(os.environ,RAYON_NUM_THREADS='4'),capture_output=True,text=True); t=p.stdout
            results=re.findall(r'RESULT (\S+) ([\d.]+) threads \d+ (.*)',t)
            if len(results)<2: r[name]=dict(error=p.stderr[-300:],answer=None); continue
            log=t.split('RESULT')[-1]; d=re.search(r'DECISIONS (\d+) ([\d.]+) (\S*)',log); notes=[(n,int(a),json.loads(v)) for n,a,v in re.findall(r'^P (\S+) (\d+) \d+ (\[.*\])$',log,re.M)]
            get=lambda name:[(a,v) for n,a,v in notes if n==name]; a=get('estimate_start'); b=get('estimate_work')
            r[name]=dict(answer=results[1][0],seconds=float(results[1][1]),stats=results[1][2],actions=(re.findall(r'^ACTIONS (.*)$',t,re.M) or [None])[-1],plans=int(d[1]),plan_seconds=float(d[2]),decisions=d[3],enough=[v for _,v in get('enough')],planned=[v for _,v in get('planned')],filled=len(get('filled')),estimate=b[0][1][0] if b else None,estimate_seconds=(b[0][0]-a[0][0])/1e9 if b else 0)
        for m in('rule','calculated'):
            k=[k for k in('answer','actions','stats','decisions') if r[m].get(k)!=r['base'].get(k)]
            if k: print('DIFFERENT',x['craft'],x['group'],m,k,r['base']['answer'],r[m]['answer'],r[m].get('error','')[-200:],flush=True)
        out.write(json.dumps(dict(x,modes=r))+'\n')
print('done')
