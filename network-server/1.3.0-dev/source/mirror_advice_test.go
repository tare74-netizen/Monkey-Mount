package main

import (
	"sync"
	"testing"
)

func TestMirrorAdvisor(t *testing.T) {
	a := new(mirrorAdvisor)
	if a.observe("revision-a", 64, 1024, true) {
		t.Fatal("cold range admitted")
	}
	if a.observe("revision-a", 64, 1024, false) {
		t.Fatal("no pressure")
	}
	if !a.observe("revision-a", 64, 1024, true) {
		t.Fatal("hot range not admitted")
	}
	if a.observe("revision-b", 64, 1024, true) {
		t.Fatal("stale revision admitted")
	}
	if a.observe("revision-a", 65, 1024, true) {
		t.Fatal("different offset admitted")
	}
	if a.observe("revision-a", 64, 1025, true) {
		t.Fatal("different size admitted")
	}
	if a.observe("revision-a", 64, 0, true) {
		t.Fatal("empty read admitted")
	}
}
func TestMirrorConcurrent(t *testing.T) {
	a := new(mirrorAdvisor)
	var w sync.WaitGroup
	for i := 0; i < 64; i++ {
		w.Add(1)
		go func() { defer w.Done(); a.observe("r", 42, 128, true) }()
	}
	w.Wait()
	if !a.observe("r", 42, 128, true) {
		t.Fatal("lost hot range")
	}
}
func TestMirrorRangeHistory(t *testing.T) {
	r := &LearnRecord{Key: LearnKey{"data.pak", "a", 0}}
	for _, n := range []uint32{64, 65, 66, 67, 68, 69} {
		r.recordMirror(100, n)
		r.recordMirror(100, n)
	}
	if len(r.Mirror) != spansPerWindow || !validMirrorSpans(*r) {
		t.Fatal("bad span retention")
	}
	a := new(mirrorAdvisor)
	a.restore(Row{Path: "data.pak", Revision: "a", Size: 101}, r)
	if a.restored.Load() != 0 {
		t.Fatal("out-of-bounds history")
	}
	a.restore(Row{Path: "data.pak", Revision: "b", Size: 512}, r)
	if a.restored.Load() != 0 {
		t.Fatal("wrong revision")
	}
	a.restore(Row{Path: "data.pak", Revision: "a", Size: 512}, r)
	if a.restored.Load() == 0 || a.observe("a", 101, 69, true) || a.observe("a", 100, 70, true) {
		t.Fatal("imprecise restored span")
	}
	r.Mirror[0].Length = 0
	if validMirrorSpans(*r) {
		t.Fatal("empty range persisted")
	}
}
