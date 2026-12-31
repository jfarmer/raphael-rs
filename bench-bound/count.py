"""count.py <job> <jobs> <output>: solves its share of crafts.txt with each variant, one process for each solve."""
import json,os,random,re,subprocess,sys
H=os.path.dirname(os.path.abspath(__file__)); VARIANTS=['','duration','steps','duration,steps','duration,steps,ties']; LIMIT='300'
job,jobs=int(sys.argv[1]),int(sys.argv[2]); mine=[l.split() for l in open(H+'/crafts.txt')][job::jobs]; random.Random(job).shuffle(mine)
env=dict(os.environ,RAYON_NUM_THREADS='4')
with open(sys.argv[3],'w') as out:
    for i,(group,craft) in enumerate(mine):
        for k in range(len(VARIANTS)):
            v=VARIANTS[(i+k)%len(VARIANTS)]
            p=subprocess.run([H+'/target/release/bench-bound',craft,LIMIT],env=dict(env,BOUND=v),capture_output=True,text=True)
            get=lambda name:(re.search(rf'^{name} (.*)$',p.stdout,re.M) or [None,None])[1]
            phases=get('PHASES'); counts=get('COUNTS')
            out.write(json.dumps(dict(group=int(group),craft=craft,variant=v,job=job,answer=get('ANSWER') or f'crash {p.returncode} {p.stderr[-300:]}',uncapped=get('UNCAPPED'),actions=get('ACTIONS'),phases=phases and [float(x) for x in phases.split()],extend=get('EXTEND'),counts=counts and json.loads(counts)))+'\n'); out.flush()
        print(i+1,len(mine),craft,flush=True)
