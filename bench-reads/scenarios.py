"""scenarios.py: writes web-bench/crafts.txt with 50 random crafts of each of five types (seed 20261230) and the 14 crafts of cap.txt. The time of a craft plays no part.
Types 1 to 3 come from the saved crafts after place 2,560 of the random order, without the crafts of the earlier timed runs."""
import collections,json,random,subprocess,run
SESSIONS='/Users/jesse/github/raphael-rs/sessions/'; TYPES=['full','specialist','below','charges','adversarial','cap']
S=run.saved(); order=sorted(S.values(),key=lambda r:r['craft']); random.Random(1).shuffle(order); hit=open(run.H+'/cap.txt').read().split()
timed={l.split()[1] for l in subprocess.run(['git','show','3c138adc:web-bench/crafts.txt'],capture_output=True,text=True,check=True).stdout.splitlines()}|{l.split()[1] for l in open(run.H+'/data/prototype/crafts.txt')}|set(hit)
pool=collections.defaultdict(set)
for r in order[2561:]:
    x=r['craft'].split(','); reaches=r['answer'].split(',')[0]==x[3]
    if r['craft'] in timed or x[7]!='0': continue
    pool['specialist' if int(x[8])&3 else 'full' if reaches else 'below'].add(r['craft'])
for c in open(SESSIONS+'2026-12-30-all-recipes-dp-tables/charges.txt').read().split():
    x=c.split(',')
    if x[7]!='0' and x[9]=='0' and int(x[0])<=800 and int(x[1])<=80: pool['charges'].add(c)
for r in map(json.loads,open(SESSIONS+'2026-12-28-stock-415/data/web-adversarial.jsonl')):
    if r['craft'].endswith(',1') and r['craft']+',0,0' not in timed: pool['adversarial'].add(r['craft']+',0,0')
rng=random.Random(20261230); out=[]
for i,t in enumerate(TYPES[:5]): out+=[(i,c) for c in rng.sample(sorted(pool[t]),50)]; print(t,len(pool[t]),'crafts to draw from')
out+=[(5,c) for c in hit]; open(run.H+'/../web-bench/crafts.txt','w').write(''.join(f'{g} {c}\n' for g,c in out))
