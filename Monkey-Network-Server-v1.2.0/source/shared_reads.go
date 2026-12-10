// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
 "hash/maphash"
 "sync"
 "sync/atomic"
)

// A sector is a lock shard, not a dedicated disk worker.
type blockKey struct { Revision string; Offset int64 }
type blockFlight struct { done chan struct{}; data []byte; err error; speculative bool }
type blockSector struct { mu sync.Mutex; flights map[blockKey]*blockFlight }
type sharedReads struct {
 seed maphash.Seed
 sectors [32]blockSector
 joined, skipped, late, retried atomic.Uint64
}
func newSharedReads() *sharedReads { return &sharedReads{seed:maphash.MakeSeed()} }
func (g *sharedReads) sector(k blockKey) *blockSector {
 return &g.sectors[(maphash.String(g.seed,k.Revision)^uint64(k.Offset/262144))&31]
}
func (g *sharedReads) read(k blockKey,demand bool,probe func()[]byte,load func()([]byte,error))([]byte,error){
 return g.readWithJoin(k,demand,probe,load,nil)
}
// Only a demand request may wait, and only on its exact block.
// A failed speculative owner permits one retry by the demand reader.
func (g *sharedReads) readWithJoin(k blockKey,demand bool,probe func()[]byte,load func()([]byte,error),promote func())([]byte,error){
 s:=g.sector(k)
 for attempt:=0;;attempt++ {
  s.mu.Lock()
  if b:=probe();b!=nil{s.mu.Unlock();return b,nil}
  if f:=s.flights[k];f!=nil{
   s.mu.Unlock()
   if !demand{g.skipped.Add(1);return nil,nil}
   g.joined.Add(1)
   if f.speculative{g.late.Add(1)}
   <-f.done
   if f.err!=nil && f.speculative && attempt==0 {g.retried.Add(1);continue}
   if f.err==nil && promote!=nil{promote()}
   return f.data,f.err
  }
  if s.flights==nil{s.flights=make(map[blockKey]*blockFlight)}
  f:=&blockFlight{done:make(chan struct{}),speculative:!demand}
  s.flights[k]=f
  s.mu.Unlock()
  f.data,f.err=load()
  s.mu.Lock();delete(s.flights,k);close(f.done);s.mu.Unlock()
  return f.data,f.err
 }
}
