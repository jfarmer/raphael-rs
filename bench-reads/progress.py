import json,time,os
import run
S=run.saved(); R=[json.loads(l) for l in open(run.H+'/data/reads.jsonl')]
d=sum(S[r['craft']]['cpu'] for r in R); t=sum(r['cpu'] for r in S.values()); s=os.stat(run.H+'/data/reads.jsonl')
print(len(R),'crafts,',f'{d/t:.1%} of the saved processor time, {(s.st_mtime-s.st_birthtime)/60:.1f} min; not the same: {sum(not r["same"] for r in R)}, errors {sum("error" in r for r in R)}')
