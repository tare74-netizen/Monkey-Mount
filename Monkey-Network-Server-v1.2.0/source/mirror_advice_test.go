package main
import("sync";"testing")
func TestMirrorAdvisor(t *testing.T){
 a:=new(mirrorAdvisor)
 if a.observe("revision-a",64,1024,true){t.Fatal("cold range admitted")}
 if a.observe("revision-a",64,1024,false){t.Fatal("no pressure")}
 if !a.observe("revision-a",64,1024,true){t.Fatal("hot range not admitted")}
 if a.observe("revision-b",64,1024,true){t.Fatal("stale revision admitted")}
 if a.observe("revision-a",65,1024,true){t.Fatal("different offset admitted")}
 if a.observe("revision-a",64,1025,true){t.Fatal("different size admitted")}
 if a.observe("revision-a",64,0,true){t.Fatal("empty read admitted")}
}
func TestMirrorConcurrent(t *testing.T){a:=new(mirrorAdvisor);var w sync.WaitGroup;for i:=0;i<64;i++{w.Add(1);go func(){defer w.Done();a.observe("r",42,128,true)}()};w.Wait();if !a.observe("r",42,128,true){t.Fatal("lost hot range")}}
