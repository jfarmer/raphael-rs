"""read.py: turns the log of a solve into plans. Used by the other scripts."""
import glob,json,os
UNUSED={'unused','proof','no table'}
EXTRA={'sketch','shape_numbers'}   # computed only for the experiment
CALLER={1:'first tables',2:'column width',3:'size before a fill',4:'work of the search',5:'fill',0:'?'}
class Plan: pass
class Solve: pass
def parse(log,k):
    """k: 1 for nanoseconds, 2 for instructions."""
    s=Solve(); s.plans=[]; s.enough=[]; s.due=[]; s.wide=None; s.first=None; s.horizon=None; s.built=None; extra=0; p=None; caller=0; fill=None; s.fill=0; s.asks=[]
    for i,(name,*rest) in enumerate(log):
        v=rest[2]; at=rest[k-1]; d=at-log[i-1][k] if i else 0
        if name in EXTRA: extra+=d
        if name=='ask': caller=v[0]; s.asks.append(tuple(v))
        elif name=='plan': p=Plan(); p.caller=caller; p.stages={}; p.widths=[]; p.begin=at; p.extra=0; p.sketch=None; p.failed=None; p.fate=None; p.size=0; s.plans.append(p); inside=True; continue
        if p and p.fate is None and name not in('ask',):
            if name in('planned','plan_failed'):
                p.total=at-p.begin-p.extra; p.fate='unused'
                if name=='planned': p.work,p.width,p.refused,p.bytes=v; p.fate='unused' if p.width else 'no table'
                else: p.failed=v[0]; p.fate='proof' if v[0] else 'failed'; p.work=p.width=0
                p.stages['rest']=p.stages.get('rest',0)+d
            elif name in EXTRA:
                p.extra+=d
                if name=='sketch': p.sketch=v; p.sketch_cost=d
                else: p.widths[-1]['numbers']=v
            else:
                p.stages[name]=p.stages.get(name,0)+d
                if name=='width': p.widths.append(dict(step=v[0],cost=0,estimates=[]))
                elif p.widths:
                    p.widths[-1]['cost']+=d
                    if name=='cell_bytes': p.widths[-1]['cell_bytes'],p.widths[-1]['too_large']=v
                    if name=='estimate': p.widths[-1]['estimates'].append(v)
        elif name=='fill': fill=at
        elif name=='filled': s.fill+=at-fill; p.fate='filled' if p else None
        if name=='enough': s.enough.append(v)
        elif name=='due': s.due.append(v)
        elif name=='wide': s.wide=v
        elif name=='first_tables': s.first=v; s.first_at=at-extra
        elif name=='built': s.built=v
        elif name=='horizon_end': s.horizon=v[0]; s.horizon_at=at-extra
    s.total=log[-1][k]-extra; s.extra=extra
    return s
def load(folder,prefix,threads,k):
    """craft -> its first solve in the files of a run."""
    out={}
    for f in glob.glob(f'{folder}/**/{prefix}-*.jsonl',recursive=True):
        for r in map(json.loads,open(f)):
            if r['threads']==threads and r['repeat']==0 and r['solves']: out[r['craft']]=(r['group'],parse(r['solves'][0]['log'],k))
    return out
