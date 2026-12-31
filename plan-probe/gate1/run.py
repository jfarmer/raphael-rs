"""run.py <part> <parts> <program> <output> <threads:repeats[:sketch]>...: solves a part of sample.json, a new process for each solve."""
import json,os,platform,re,subprocess,sys
H=os.path.dirname(os.path.abspath(__file__)); part,parts,program,output=int(sys.argv[1]),int(sys.argv[2]),sys.argv[3],sys.argv[4]
def cpu():
    try: return next(l.split(':')[1].strip() for l in open('/proc/cpuinfo') if l.startswith('model name'))
    except OSError: return platform.processor()
def shorten(entries):
    """Of the questions about the work of the search, keeps the first one, the last one with the answer no and the first one with yes."""
    due=[i for i,e in enumerate(entries) if e[0]=='due']; no=[i for i in due if not entries[i][3][3]]; yes=[i for i in due if entries[i][3][3]]
    drop=set(due)-set(due[:1]+no[-1:]+yes[:1]); drop|={i-1 for i in drop if entries[i-1][0]=='ask'}
    return [e for i,e in enumerate(entries) if i not in drop]
def solve(craft,threads,sketch):
    p=subprocess.run([program,craft,'600']+['sketch']*sketch,env=dict(os.environ,RAYON_NUM_THREADS=threads),capture_output=True,text=True); solves=[]
    for l in p.stdout.splitlines():
        if m:=re.match(r'RESULT (\S+) ([\d.]+) threads \d+ .*?(\d+), .*?(\d+), .*?(\d+) ',l): solves.append(dict(answer=m[1],seconds=float(m[2]),stats=[int(m[i]) for i in (3,4,5)],log=[]))
        elif l.startswith('P '): _,n,t,i,v=l.split(' ',4); solves[-1]['log'].append([n,int(t),int(i),json.loads(v)])
    for s in solves: s['log']=shorten(s['log'])
    return dict(exit=p.returncode,error=p.stderr[-200:],solves=solves)
crafts=json.load(open(H+'/sample.json'))['crafts'][part::parts]; wrong=0
with open(output,'w') as out:
    for x in crafts:
        for mode in sys.argv[5:]:
            threads,repeats,*sketch=mode.split(':')
            for repeat in range(int(repeats)):
                r=solve(x['craft'],threads,bool(sketch)); s=r['solves']; same=bool(s) and all(y['answer']==x['answer'] and y['stats']==x['stats'] for y in s); wrong+=not same
                if not same: print('DIFFERENT',x['craft'],x['answer'],x['stats'],r['error'],[(y['answer'],y['stats']) for y in s],flush=True)
                out.write(json.dumps(dict(craft=x['craft'],group=x['group'],threads=int(threads),repeat=repeat,part=part,machine=cpu(),same=same,**r))+'\n')
print(len(crafts),'crafts; solves with another answer or other work counts:',wrong)
