// SPDX-License-Identifier: GPL-3.0-or-later
package main
import("errors";"sync";"sync/atomic";"testing";"time")
func waitSharedJoins(t *testing.T,g *sharedReads,n uint64){
 t.Helper();deadline:=time.Now().Add(time.Second)
 for g.joined.Load()<n && time.Now().Before(deadline){time.Sleep(time.Millisecond)}
}
func TestSharedDemand(t *testing.T){
 g:=newSharedReads();k:=blockKey{"a",0};var reads atomic.Int32;var wg sync.WaitGroup
 started,release:=make(chan struct{}),make(chan struct{})
 p:=func()[]byte{return nil}
 load:=func()([]byte,error){if reads.Add(1)==1{close(started)};<-release;return []byte{42},nil}
 for i:=0;i<32;i++{wg.Add(1);go func(){defer wg.Done();b,e:=g.read(k,true,p,load);if e!=nil||len(b)!=1||b[0]!=42{t.Error("bad result")}}()}
 <-started;waitSharedJoins(t,g,31);close(release);wg.Wait()
 if reads.Load()!=1||g.joined.Load()!=31{t.Fatalf("reads=%d joined=%d",reads.Load(),g.joined.Load())}
}
func TestSpecSkipAndDifferentBlock(t *testing.T){
 g:=newSharedReads();k:=blockKey{"a",0};start,release,done:=make(chan struct{}),make(chan struct{}),make(chan struct{})
 p:=func()[]byte{return nil}
 go func(){defer close(done);_,_=g.read(k,true,p,func()([]byte,error){close(start);<-release;return []byte{1},nil})}()
 <-start
 if _,e:=g.read(k,false,p,func()([]byte,error){t.Error("duplicate");return nil,nil});e!=nil{t.Error(e)}
 other:=blockKey{"a",32*262144}
 if g.sector(k)!=g.sector(other){t.Error("expected same shard")}
 b,e:=g.read(other,true,p,func()([]byte,error){return []byte{2},nil})
 if e!=nil||len(b)!=1||b[0]!=2{t.Error("bad different block")}
 close(release);<-done
}
func TestFailedReadCanRetry(t *testing.T){
 g:=newSharedReads();k:=blockKey{"a",0};p:=func()[]byte{return nil}
 if _,e:=g.read(k,true,p,func()([]byte,error){return nil,errors.New("fail")});e==nil{t.Fatal("expected error")}
 if b,e:=g.read(k,true,p,func()([]byte,error){return []byte{3},nil});e!=nil||len(b)!=1||b[0]!=3{t.Fatal("retry failed")}
}
func TestDemandJoinsSpecAndPromotes(t *testing.T){
 g:=newSharedReads();k:=blockKey{"a",0};start,release,done:=make(chan struct{}),make(chan struct{}),make(chan struct{})
 p:=func()[]byte{return nil};var promoted atomic.Int32
 go func(){defer close(done);_,_=g.read(k,false,p,func()([]byte,error){close(start);<-release;return []byte{7},nil})}()
 <-start;result:=make(chan error,1)
 go func(){b,e:=g.readWithJoin(k,true,p,func()([]byte,error){return nil,errors.New("duplicate")},func(){promoted.Add(1)});if e==nil&&(len(b)!=1||b[0]!=7){e=errors.New("bad data")};result<-e}()
 waitSharedJoins(t,g,1);close(release);<-done
 if e:=<-result;e!=nil||promoted.Load()!=1||g.late.Load()!=1{t.Fatalf("join=%v promoted=%d late=%d",e,promoted.Load(),g.late.Load())}
}
func TestDemandRetriesFailedSpec(t *testing.T){
 g:=newSharedReads();k:=blockKey{"a",0};start,release,done:=make(chan struct{}),make(chan struct{}),make(chan struct{})
 p:=func()[]byte{return nil}
 go func(){defer close(done);_,_=g.read(k,false,p,func()([]byte,error){close(start);<-release;return nil,errors.New("spec fail")})}()
 <-start;result:=make(chan error,1)
 go func(){b,e:=g.read(k,true,p,func()([]byte,error){return []byte{8},nil});if e==nil&&(len(b)!=1||b[0]!=8){e=errors.New("bad retry data")};result<-e}()
 waitSharedJoins(t,g,1);close(release);<-done
 if e:=<-result;e!=nil||g.retried.Load()!=1{t.Fatalf("retry=%v retried=%d",e,g.retried.Load())}
}
