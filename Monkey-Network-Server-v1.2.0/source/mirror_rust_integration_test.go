// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
 "bytes"
 "context"
 "net"
 "os"
 "os/exec"
 "path/filepath"
 "testing"
 "time"
)

// Run the actual Go handler and portable Rust client over loopback TCP,
// using synthetic data and separate temporary cache storage.
func TestRustMirrorTCP(t *testing.T) {
 client:=os.Getenv("MONKEY_RUST_SMOKE")
 if client=="" {t.Skip("set MONKEY_RUST_SMOKE to built wire_smoke example")}
 t.Setenv("MONKEY_LEARNING","off")
 root:=t.TempDir()
 if err:=os.MkdirAll(filepath.Join(root,"sce_sys"),0700);err!=nil{t.Fatal(err)}
 for name,b:=range map[string][]byte{"eboot.bin":[]byte("fixture"),"ampr_zstd.index":[]byte("fixture"),"sce_sys/param.json":[]byte("{}"),"data.pak":bytes.Repeat([]byte{1,2,3,4},1024)}{
  if err:=os.WriteFile(filepath.Join(root,name),b,0600);err!=nil{t.Fatal(err)}
 }
 cfg:=defaults();cfg.Roots=[]Root{{Path:root}};cfg.Prefetch=0
 s,err:=newServer(cfg);if err!=nil{t.Fatal(err)}
 defer s.stopOnce.Do(func(){close(s.stop)})
 l,err:=net.Listen("tcp","127.0.0.1:0");if err!=nil{t.Fatal(err)}
 defer l.Close()
 done:=make(chan struct{})
 go func(){defer close(done);c,e:=l.Accept();if e==nil{defer c.Close();s.handle(c,"127.0.0.1")}}()
 ctx,cancel:=context.WithTimeout(context.Background(),20*time.Second);defer cancel()
 out,err:=exec.CommandContext(ctx,client,l.Addr().String(),t.TempDir()).CombinedOutput()
 l.Close()
 select{case <-done:case <-time.After(5*time.Second):t.Fatal("handler did not stop")}
 if err!=nil{t.Fatalf("Rust client: %v\n%s",err,out)}
 if s.mirrorRequests.Load()!=2||s.mirrorHints.Load()!=1{t.Fatal("unexpected mirror counters")}
 t.Log(string(out))
}
