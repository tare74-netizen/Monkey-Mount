// SPDX-License-Identifier: GPL-3.0-or-later
package main
import("testing";"path/filepath";"os";"time")
func TestLearnRoundTrip(t *testing.T){
 p:=&learnProfile{records:map[LearnKey]*LearnRecord{},pending:map[LearnKey]time.Time{}}
 k:=LearnKey{"title/data.pak","revision",0}
 n:=LearnKey{"title/data.pak","revision",3*block}
 r:=recordLearn(p,k,1);r.Count=5;r.Sessions=2
 for i:=0;i<5;i++{learnTransition(r,n)}
 f:=filepath.Join(t.TempDir(),"test.blr")
 if err:=saveLearnFile(f,p);err!=nil{t.Fatal(err)}
 q,err:=loadLearnFile(f);if err!=nil{t.Fatal(err)}
 got:=q.records[k];if got==nil||got.Next!=n||got.Votes!=5||got.Sessions!=2{t.Fatalf("incorrect round trip: %+v",got)}
 if err=os.WriteFile(f,[]byte("broken"),0600);err!=nil{t.Fatal(err)}
 if _,err=loadLearnFile(f);err==nil{t.Fatal("corrupt registry accepted")}
}
func TestLearnLimits(t *testing.T){
 p:=&learnProfile{records:map[LearnKey]*LearnRecord{}}
 for i:=0;i<learnMaxRecords+200;i++{recordLearn(p,LearnKey{"a.pak","rev",int64(i)*block},int64(i))}
 if len(p.records)>learnMaxRecords{t.Fatal("record budget exceeded")}
}
func TestLearnConfidence(t *testing.T){
 r:=&LearnRecord{}; a:=LearnKey{"a.pak","rev",0};b:=LearnKey{"b.pak","rev",0}
 for i:=0;i<5;i++{learnTransition(r,a)}
 for i:=0;i<4;i++{learnTransition(r,b)}
 if r.Votes!=1||r.Transitions!=9{t.Fatal("confidence did not decline")}
}

func TestLearningDefaults(t *testing.T){
 for in,want:=range map[string]string{"":"active","auto":"active","active":"active","learn":"learn","off":"off","LEARN-AND-USE":"active"}{if got:=learningMode(in);got!=want{t.Fatalf("%q: got %q want %q",in,got,want)}}
}
func TestLearningYield(t *testing.T){
 s:=&Server{cache:newCache(16*block),jobs:make(chan Job,2),learnJobs:make(chan Job,1)}
 s.perf.Store(&Perf{Prefetch:4})
 s.learning=&Learner{mode:"active"}
 if !s.canLearnPrefetch(){t.Fatal("idle prefetch denied")}
 s.activeReads.Add(1)
 if s.canLearnPrefetch(){t.Fatal("demand must win")}
 s.activeReads.Add(-1)
 s.jobs<-Job{}
 if s.canLearnPrefetch(){t.Fatal("legacy work must win")}
 <-s.jobs
 s.pauseLearn(time.Second)
 if s.canLearnPrefetch(){t.Fatal("cooldown ignored")}
 s.learning.mode="learn"
 s.learnPauseUntil.Store(0)
 if s.canLearnPrefetch(){t.Fatal("learn-only must not predict")}
}
