package main

import "testing"

func TestCachePriorityResize(t *testing.T) {
	c := newCache(4 * block)
	b := make([]byte, block)
	a := CacheKey{"a", 0}
	p := CacheKey{"p", 0}
	q := CacheKey{"q", 0}
	c.put(a, b, false)
	c.put(p, b, true)
	c.put(q, b, true)
	if c.get(a, false) == nil || c.get(p, false) != nil || c.get(q, true) == nil {
		t.Fatal("prefetch eviction or promotion")
	}
	c.resize(block)
	u, lim := c.sizes()
	if u != block || lim != block || c.get(q, false) == nil {
		t.Fatal("resize")
	}
	if c.clear() != block {
		t.Fatal("clear")
	}
	c.resize(0)
	c.put(a, b, false)
	if u, _ := c.sizes(); u != 0 {
		t.Fatal("disabled cache")
	}
}
func TestGuardedBudget(t *testing.T) {
	const m int64 = 1048576
	if n := guardedBudget(1024*m, 512*m, 1024*m, 4096*m, 128*m, 512*m); n != 128*m {
		t.Fatalf("pressure budget %d", n)
	}
	if n := guardedBudget(1024*m, 128*m, 128*m, 4096*m, 2048*m, 512*m); n != 192*m {
		t.Fatalf("recovery budget %d", n)
	}
	if n := guardedBudget(1024*m, 0, 1024*m, 4096*m, 0, 512*m); n != 0 {
		t.Fatal("memory exhausted")
	}
}
