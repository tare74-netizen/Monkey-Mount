// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
 "crypto/sha256"
 "encoding/hex"
 "encoding/json"
 "fmt"
 "os"
 "path/filepath"
 "strings"
 "sync/atomic"
 "time"
)

const learnMaxRecords = 8192
const learnMaxFile = 16 * 1024 * 1024
const learnMaxProfiles = 2
const learnMaxPending = 64

type LearnKey struct {
 Path string
 Revision string
 Offset int64
}
type LearnRecord struct {
 Key LearnKey
 Count uint32
 Sessions uint32
 LastSession int64
 LastUsed int64
 Latency uint64
 Next LearnKey
 Votes uint32
 Transitions uint32
 Mirror []mirrorSpan `json:"mirror,omitempty"`
 // Console-side observations (telemetry). Latencies are microseconds.
 USBReads uint32 `json:"usb_reads,omitempty"`
 SSDReads uint32 `json:"ssd_reads,omitempty"`
 LANReads uint32 `json:"lan_reads,omitempty"`
 USBLatency uint32 `json:"usb_latency_us,omitempty"`
 SSDLatency uint32 `json:"ssd_latency_us,omitempty"`
 LANLatency uint32 `json:"lan_latency_us,omitempty"`
 SlowReads uint32 `json:"slow_reads,omitempty"`
 ContendedReads uint32 `json:"contended_reads,omitempty"` // DEEP LEARN
}
type LearnEvent struct {
 row Row
 key, prev LearnKey
 at, previousAt time.Time
 latency uint64
 failed bool
 mirrorOffset uint64
 mirrorLength uint32
}
type learnProfile struct {
 records map[LearnKey]*LearnRecord
 pending map[LearnKey]time.Time
 last time.Time
 session int64
 dirty bool
 matches, expired uint64
 disabledUntil time.Time
}
type learnDisk struct {
 Version int
 Records []LearnRecord
}
type Learner struct {
 server *Server
 mode, dir string
 plans chan planQuery
 queue chan LearnEvent
 done chan struct{}
 profiles map[string]*learnProfile
 observed, dropped, scheduled, matched, expired, errors, saves, skips, fallbacks atomic.Uint64
 active atomic.Int64
 tele chan teleBatch
 teleStats teleStats
 deep deepStats
 ssdPlans chan ssdQuery
 holdUntil atomic.Int64 // no learning while a console builds its SSD map
}
func learningMode(value string) string {
 mode:=strings.ToLower(strings.TrimSpace(value))
 if mode=="" || mode=="auto" || mode=="learn-and-use" {return "active"}
 return mode
}
func newLearner(s *Server) *Learner {
 mode := learningMode(os.Getenv("MONKEY_LEARNING"))
 if mode == "off" { return nil }
 if mode != "learn" && mode != "active" { s.event("BAL disabled: invalid MONKEY_LEARNING"); return nil }
 dir := os.Getenv("MONKEY_LEARNING_DIR")
 if dir == "" {
  base, err := os.UserConfigDir()
  if err != nil { s.event("BAL disabled: no configuration directory"); return nil }
  dir = filepath.Join(base, "MonkeyNetworkServer", "learning")
 }
 if err := os.MkdirAll(dir,0700); err != nil { s.event("BAL disabled: registry directory unavailable"); return nil }
 l := &Learner{server:s, mode:mode,dir:dir,plans:make(chan planQuery,1),queue:make(chan LearnEvent,256),tele:make(chan teleBatch,64),ssdPlans:make(chan ssdQuery),done:make(chan struct{}),profiles:make(map[string]*learnProfile)}
 go l.run()
 return l
}
func (l *Learner) observe(e LearnEvent) {
 select { case l.queue <- e: default: l.dropped.Add(1) }
}
func (l *Learner) stats() map[string]any {
 return map[string]any{"telemetry":l.teleStats.snapshot(),"deep_learn":l.deep.snapshot(),"mode":l.mode,"observations":l.observed.Load(),"dropped":l.dropped.Load(),"scheduled":l.scheduled.Load(),"prediction_matches":l.matched.Load(),"prediction_expired":l.expired.Load(),"registry_errors":l.errors.Load(),"registry_saves":l.saves.Load(),"skipped":l.skips.Load(),"fallbacks":l.fallbacks.Load(),"active_profiles":l.active.Load(),"max_registry_bytes":learnMaxFile}
}
// A packed library folder is the identity boundary. Revision keys prevent use
// of stale block locations. No console lifecycle events are required.
func (l *Learner) group(r Row) (string,string) {
 p := r.Path
 for {
  i := strings.LastIndexByte(p,'/')
  if i < 0 { p = "" } else { p = p[:i+1]; p = strings.TrimSuffix(p,"/") }
  prefix := p
  if prefix != "" { prefix += "/" }
  _, z := l.server.lookup(prefix+"ampr_zstd.index")
  _, a := l.server.lookup(prefix+"ampr_assets.index")
  if z || a {
   h:=sha256.Sum256([]byte(r.root+"\x00"+prefix))
   return hex.EncodeToString(h[:]),prefix
  }
  if p=="" { return "","" }
 }
}
func validLearnKey(k LearnKey) bool {
 return len(k.Path)>0 && len(k.Path)<=512 && len(k.Revision)>0 && len(k.Revision)<=256 && k.Offset>=0 && k.Offset%block==0 && validRel(k.Path)
}
func loadLearnFile(name string) (*learnProfile,error) {
 p:= &learnProfile{records:make(map[LearnKey]*LearnRecord),pending:make(map[LearnKey]time.Time)}
 st,err:=os.Stat(name)
 if os.IsNotExist(err) { return p,nil }
 if err!=nil {return p,err}
 if st.Size()>learnMaxFile || !st.Mode().IsRegular() {return p,fmt.Errorf("invalid registry size or type")}
 b,err:=os.ReadFile(name)
 if err!=nil{return p,err}
 var d learnDisk
 if len(b)>learnMaxFile || json.Unmarshal(b,&d)!=nil || d.Version!=1 || len(d.Records)>learnMaxRecords {return p,fmt.Errorf("invalid registry format")}
 for _,r:=range d.Records { if validLearnKey(r.Key) { if !validMirrorSpans(r){return p,fmt.Errorf("invalid mirror history")}; v:=r; p.records[r.Key]=&v } }
 return p,nil
}
func saveLearnFile(name string,p *learnProfile) error {
 d:=learnDisk{Version:1,Records:make([]LearnRecord,0,len(p.records))}
 for _,r:=range p.records {d.Records=append(d.Records,*r)}
 b,err:=json.Marshal(d)
 if err!=nil{return err}
 if len(b)>learnMaxFile{return fmt.Errorf("registry exceeds maximum")}
 f,err:=os.CreateTemp(filepath.Dir(name),".blr-*")
 if err!=nil{return err}
 defer os.Remove(f.Name())
 if _,err=f.Write(b);err==nil{err=f.Sync()}
 if e:=f.Close();err==nil{err=e}
 if err!=nil{return err}
 return replaceFile(f.Name(),name)
}
func (l *Learner) save(id string,p *learnProfile) {
 if !p.dirty{return}
 if err:=saveLearnFile(filepath.Join(l.dir,id+".blr"),p);err!=nil{
  l.errors.Add(1);p.disabledUntil=time.Now().Add(time.Minute);l.fallbacks.Add(1);return
 }
 p.dirty=false;l.saves.Add(1)
}
func (l *Learner) profile(id string,t time.Time) *learnProfile {
 if p:=l.profiles[id];p!=nil{return p}
 if len(l.profiles)>=learnMaxProfiles{
  var victim string
  for k,p:=range l.profiles{if victim=="" || p.last.Before(l.profiles[victim].last){victim=k}}
  l.save(victim,l.profiles[victim]);delete(l.profiles,victim)
 }
 p,err:=loadLearnFile(filepath.Join(l.dir,id+".blr"))
 if err!=nil{l.errors.Add(1);l.fallbacks.Add(1);p.disabledUntil=t.Add(time.Minute)}
 if err==nil && l.mode=="active" {
  for _,r:=range p.records {
   if len(r.Mirror)==0 {continue}
   row,ok:=l.server.lookup(r.Key.Path)
   if !ok || row.Suffix!=".pak" || row.Revision!=r.Key.Revision {continue}
   group,_:=l.group(row)
   if group!=id {continue}
   l.server.mirror.restore(row,r)
  }
 }
 l.profiles[id]=p;l.active.Store(int64(len(l.profiles)));return p
}
func recordLearn(p *learnProfile,k LearnKey,t int64) *LearnRecord {
 if r:=p.records[k];r!=nil{return r}
 if len(p.records)>=learnMaxRecords{
  // Reject new entries at capacity unless a bounded sample contains a
  // weaker, older candidate. No full-table scan on every observation.
  var victim LearnKey;var weakest *LearnRecord; i:=0
  for key,r:=range p.records{
   if weakest==nil || r.Sessions<weakest.Sessions || (r.Sessions==weakest.Sessions && r.LastUsed<weakest.LastUsed){victim=key;weakest=r}
   i++;if i>=32{break}
  }
  if weakest==nil || (weakest.Sessions>1 && t-weakest.LastUsed<int64(24*time.Hour)){return nil}
  delete(p.records,victim)
 }
 r:=&LearnRecord{Key:k};p.records[k]=r;return r
}
func learnTransition(r *LearnRecord,k LearnKey){
 // Conservative single-candidate model. A mismatch reduces confidence.
 if r.Transitions<1000000{r.Transitions++}
 if r.Next==k{if r.Votes<1000000{r.Votes++}}else if r.Votes>0{r.Votes--}else{r.Next=k;r.Votes=1}
 if r.Transitions>=1000{r.Transitions/=2;r.Votes/=2}
}
func (l *Learner) expire(p *learnProfile,t time.Time){
 for k,deadline:=range p.pending{if !t.Before(deadline){delete(p.pending,k);p.expired++;l.expired.Add(1)}}
}
func (l *Learner) process(e LearnEvent){
 if hold:=l.holdUntil.Load();hold!=0 {
  if e.at.UnixNano()<hold {return}
  // Do not link a transition across the copy.
  if e.previousAt.UnixNano()<hold {e.prev=LearnKey{}}
 }
 id,prefix:=l.group(e.row);if id==""{return}
 p:=l.profile(id,e.at)
 if p.last.IsZero() || e.at.Sub(p.last)>10*time.Minute{p.session=e.at.UnixNano()}
 if e.at.After(p.last){p.last=e.at}
 l.expire(p,e.at)
 if e.failed{p.disabledUntil=e.at.Add(30*time.Second);l.fallbacks.Add(1);return}
 if !validLearnKey(e.key){return}
 l.observed.Add(1)
 if _,ok:=p.pending[e.key];ok{delete(p.pending,e.key);p.matches++;l.matched.Add(1)}
 r:=recordLearn(p,e.key,e.at.UnixNano());if r==nil{return}
 if e.mirrorLength!=0 {r.recordMirror(e.mirrorOffset,e.mirrorLength)}
 if r.Count<1000000{r.Count++}
 if r.LastSession!=p.session{if r.Sessions<1000000{r.Sessions++};r.LastSession=p.session}
 r.LastUsed=e.at.UnixNano()
 if r.Latency==0{r.Latency=e.latency}else{r.Latency=r.Latency-r.Latency/8+e.latency/8}
 if e.prev!=e.key && strings.HasPrefix(e.prev.Path,prefix) && e.at.Sub(e.previousAt)>=0 && e.at.Sub(e.previousAt)<2*time.Second{
  if old:=p.records[e.prev];old!=nil{learnTransition(old,e.key)}
 }
 p.dirty=true
 if l.mode!="active" || e.at.Before(p.disabledUntil) || len(p.pending)>=learnMaxPending{return}
 if p.matches+p.expired>=32 && p.matches*4<p.matches+p.expired{
  p.disabledUntil=e.at.Add(time.Minute);p.matches/=2;p.expired/=2;l.fallbacks.Add(1);return
 }
 if r.Sessions<2 || r.Votes<3 || uint64(r.Votes)*2<uint64(r.Transitions) || !validLearnKey(r.Next){return}
 k:=r.Next
 if !strings.HasPrefix(k.Path,prefix) || k==e.key{return}
 if _,ok:=p.pending[k];ok{return}
 next,ok:=l.server.lookup(k.Path)
 if !ok || next.Revision!=k.Revision || next.Suffix!=".pak" || k.Offset>=next.Size{return}
 if !l.server.canLearnPrefetch(){l.skips.Add(1);return}
 // Keep the original cache and its speculative admission/budget safeguards.
 l.server.cache.mu.Lock()
 exists:=l.server.cache.items[CacheKey{next.Revision,k.Offset}]!=nil
 l.server.cache.mu.Unlock()
 if exists{return}
 select{
 case l.server.learnJobs<-Job{r:next,off:k.Offset,limit:block,learned:true}:
  p.pending[k]=e.at.Add(5*time.Second);l.scheduled.Add(1)
 default:l.skips.Add(1)
 }
}
func (l *Learner) run(){
 defer close(l.done)
 tick:=time.NewTicker(time.Second*60);defer tick.Stop()
 for{select{
 case <-l.server.stop:
  // Bound shutdown work even if a stale connection is still finishing.
  for n:=len(l.queue);n>0;n-- {l.process(<-l.queue)}
  for id,p:=range l.profiles{l.save(id,p)}
  return
 case q:=<-l.plans:q.reply<-l.plan(q.index)
 case e:=<-l.queue:l.process(e)
  case b:=<-l.tele:l.processTelemetry(b)
  case q:=<-l.ssdPlans:q.reply<-l.ssdPlan(q.request)
 case t:=<-tick.C:
  for id,p:=range l.profiles{l.expire(p,t);l.save(id,p);if t.Sub(p.last)>10*time.Minute{delete(l.profiles,id)}}
  l.active.Store(int64(len(l.profiles)))
 }}
}
