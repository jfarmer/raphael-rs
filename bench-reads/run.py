"""run.py reads|steps|phases: the counts of each craft with one thread for each process, at most PROCS processes and MEMORY GiB together.
reads: all 21,187 crafts in random order (data/reads.jsonl). steps: also builds the step table on a sample of the crafts whose first bound is below full quality (data/steps.jsonl).
phases: instructions of the process when it ends after each phase, on a random sample of each group of stock's time (data/phases.jsonl)."""
import json,os,random,re,subprocess,sys,threading
H=os.path.dirname(os.path.abspath(__file__)); S='/Users/jesse/github/raphael-rs/sessions/2026-12-30-stock-419/data/mac.jsonl'; PROCS=6; MEMORY=20
def saved():
    return {r['craft']:r for r in map(json.loads,open(S)) if r['arm']=='stock' and r['round']==0}
def group(t): return 0 if t<.01 else 1 if t<.1 else 2 if t<1 else 3
def numbers(stats): return [int(x) for x in re.findall(r': (\d+)',stats)]  # inserted, processed, quality states, values, step states, values
def run(craft,build,env):
    p=subprocess.run(['/usr/bin/time','-l',f'{H}/bin/{build}',craft,'7200'],env=dict(os.environ,RAYON_NUM_THREADS='1',**env),capture_output=True,text=True)
    i=re.search(r'(\d+)  instructions retired',p.stderr); m=re.search(r'(\d+)  maximum resident',p.stderr)
    return p,int(i[1]),int(m[1])/2**30
def reads(r,env={}):
    p,_,peak=run(r['craft'],'reads',env); j=re.search(r'READS (.*)',p.stdout); a=re.search(r'RESULT (\S+) [\d.]+ threads \d+ (.*)',p.stdout)
    out=dict(craft=r['craft'],text=a and a[1],same=bool(a) and a[1]==r['answer'] and numbers(a[2])==numbers(r['stats']),peak=peak,**(json.loads(j[1]) if j else {}))
    if not j: out['error']=p.stdout[-300:]+p.stderr[:300]
    return out
def phases(r):
    out=dict(craft=r['craft'])
    for stop in ['start','graph','quality','steps','none']: out[stop]=run(r['craft'],'phases',{'STOP_AFTER':stop})[1]
    return out
if __name__=='__main__':
    kind=sys.argv[1]; F=f'{H}/data/{kind}.jsonl'; os.makedirs(H+'/data',exist_ok=True); R=saved(); todo=sorted(R.values(),key=lambda r:r['craft']); random.Random(1).shuffle(todo)
    if kind=='phases': todo=[r for g,n in enumerate([150,150,150,100]) for r in [r for r in todo if group(r['seconds'])==g][:n]]
    if kind=='steps': low={j['craft'] for j in map(json.loads,open(H+'/data/reads.jsonl')) if j['initial']<j['max']}; todo=[r for r in todo if r['craft'] in low][:120]
    done={json.loads(l)['craft'] for l in open(F)} if os.path.exists(F) else set(); todo=[r for r in todo if r['craft'] not in done]; print(len(todo),'to do',flush=True)
    work=dict(reads=reads,phases=phases,steps=lambda r:reads(r,{'STEP_TABLE':'1'}))[kind]; room=threading.Condition(); state=dict(used=0,running=0); out=open(F,'a')
    def one(r,need):
        try: line=json.dumps(work(r))
        except Exception as e: line=json.dumps(dict(craft=r['craft'],error=repr(e)))
        with room: out.write(line+'\n'); out.flush(); state['used']-=need; state['running']-=1; room.notify_all()
    for r in todo:
        need=r['peak']*1.5+.1
        with room:
            room.wait_for(lambda: state['running']<PROCS and state['used']+need<=MEMORY)
            state['used']+=need; state['running']+=1
        threading.Thread(target=one,args=(r,need)).start()
    with room: room.wait_for(lambda: state['running']==0)
    print('finished')
