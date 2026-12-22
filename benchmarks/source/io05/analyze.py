"""Ordered replay from packed byte counts and per-job readiness nanoseconds."""
import csv,statistics,sys
from pathlib import Path
csv.field_size_limit(128<<20)
RATES=(80,100,120,150,180)

def replay(trace,rate):
    # Units of ns * rate keep fractional transfer times exact.
    clock=0
    waits=[]
    for length,ready in trace:
        if length<=0 or ready<0:raise ValueError("Invalid trace")
        wait=max(0,ready*rate-clock)
        waits.append(wait)
        clock+=wait+length*1000
    unit=rate*1000000
    return (waits[0]/unit,sum(waits[1:])/unit,max(waits[1:],default=0)/unit,
            sum(x>20*unit for x in waits[1:]))

def parse(row):
    trace=[tuple(map(int,v.split(":"))) for v in row["ordered_trace"].split()]
    if len(trace)!=int(row["jobs"]) or sum(n for n,t in trace)!=int(row["usb_bytes"])+int(row["lan_bytes"]):
        raise ValueError("Trace length mismatch")
    if any(t>float(row["seconds"])*1e9+1000 for n,t in trace):
        raise ValueError("Invalid completion time")
    ref=replay(trace,180)
    for k,v in zip(("startup_ms","stall_ms","max_stall_ms"),ref):
        if abs(float(row[k])-v)>.01:raise ValueError("180 MB/s replay mismatch")
    return trace

def report(path):
    path=Path(path)
    with path.open() as f: rows=list(csv.DictReader(f))
    print("Rows",len(rows),"of 96")
    groups={}
    seen=set()
    for r in rows:
        key=(r["mode"],r["shuffled"],int(r["round"]))
        if key in seen:raise ValueError("Duplicate run")
        seen.add(key)
        trace=parse(r)
        if r["status"]!="OK":
            print("Excluded",key,r["status"])
            continue
        for rate in RATES:
            groups.setdefault((rate,r["shuffled"],r["mode"]),[]).append((r,replay(trace,rate)))
    data=[]
    for (rate,sh,name),items in groups.items():
        if {int(r["round"]) for r,v in items}!={1,2,3,4}:
            print("Incomplete",rate,sh,name)
            continue
        mean=statistics.mean
        start,stall,worst,over=zip(*(v for r,v in items))
        avg=lambda k:mean(float(r[k]) for r,v in items)
        data.append(dict(rate=rate,pattern="shuffle" if sh=="1" else "seq",mode=name,
            over20=sum(over),worst_ms=max(worst),stall_ms=mean(stall),start_ms=mean(start),
            max_start_ms=max(start),total_MB_s=avg("total_MB_s"),usb_MB_s=avg("usb_MB_s"),
            lan_MB_s=avg("lan_MB_s"),service_p95_ms=avg("p95_job_us")/1000))
    if not data:raise ValueError("No complete sets")
    data.sort(key=lambda d: (d["rate"],d["pattern"],d["over20"],d["worst_ms"],d["stall_ms"],d["start_ms"]))
    with path.with_suffix(".summary.csv").open("w",newline="") as f:
        w=csv.DictWriter(f,fieldnames=data[0].keys());w.writeheader();w.writerows(data)
    print("Post-start waits >20 ms across four runs, highest wait, mean total stall and mean startup")
    print("rate pattern mode         >20  worst  stall  start   MB/s")
    for rate in RATES:
        for pattern in ("seq","shuffle"):
            subset=[d for d in data if d["rate"]==rate and d["pattern"]==pattern]
            for i,d in enumerate(subset):
                if rate!=100 and i>=3 and d["mode"] not in ("urgent04","bnp4","pread"):continue
                print("{rate:4} {pattern:7} {mode:12} {over20:3} {worst_ms:6.1f} {stall_ms:6.1f} {start_ms:6.1f} {total_MB_s:6.1f}".format(**d))
    return data
if __name__=="__main__":report(sys.argv[1])
