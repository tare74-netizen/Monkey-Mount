// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"sync"
	"sync/atomic"
)

// BNP2 op 5 is an opt-in data read made under measured client pressure.
// Its response value uses bit 63 for a best-effort admission hint; all other
// bits retain the existing file size. Ordinary op 3 responses are unchanged.
const mirrorReadOp uint32 = 5
const mirrorHintBit uint64 = 1 << 63
const mirrorHistorySlots = 8192

type mirrorKey struct {
	revision string
	offset   uint64
	length   uint32
}
type mirrorEntry struct {
	key   mirrorKey
	count uint8
}
type mirrorAdvisor struct {
	mu       sync.Mutex
	restored atomic.Uint64
	entries  [mirrorHistorySlots]mirrorEntry
}

// Direct mapped history keeps memory bounded, and collisions merely drop hints.
// No disk IO, background prefetch, or allocation of remote data is performed.
func (a *mirrorAdvisor) observe(revision string, offset uint64, length uint32, pressure bool) bool {
	if revision == "" || length == 0 || length > 256*1024 || len(revision) > 256 {
		return false
	}
	return a.update(mirrorKey{revision, offset, length}, false) && pressure
}
func (a *mirrorAdvisor) update(k mirrorKey, restore bool) bool {
	revision, offset, length := k.revision, k.offset, k.length
	h := uint64(14695981039346656037)
	for i := 0; i < len(revision); i++ {
		h = (h ^ uint64(revision[i])) * 1099511628211
	}
	h = (h ^ offset) * 1099511628211
	h = (h ^ uint64(length)) * 1099511628211
	h ^= h >> 33
	h *= 0xff51afd7ed558ccd
	h ^= h >> 33
	a.mu.Lock()
	defer a.mu.Unlock()
	e := &a.entries[h%mirrorHistorySlots]
	if restore {
		// Never replace a live slot for a different range during a profile load.
		if e.count != 0 && e.key != k {
			return false
		}
		if e.count < 2 {
			*e = mirrorEntry{key: k, count: 2}
			a.restored.Add(1)
		}
		return true
	}
	if e.key != k {
		*e = mirrorEntry{key: k, count: 1}
	} else if e.count < 255 {
		e.count++
	}
	return e.count >= 2
}

// Keep exact requests distinct even when BAL aggregates several reads into
// one 256 KiB prefetch window. Only the learner goroutine mutates profiles.
type mirrorSpan struct {
	Offset uint64
	Length uint32
	Count  uint8
}

const spansPerWindow = 4

func validMirrorSpans(r LearnRecord) bool {
	if len(r.Mirror) > spansPerWindow {
		return false
	}
	for i, s := range r.Mirror {
		if s.Count == 0 || s.Length == 0 || s.Length > block || s.Offset/block != uint64(r.Key.Offset)/block {
			return false
		}
		for _, prev := range r.Mirror[:i] {
			if prev.Offset == s.Offset && prev.Length == s.Length {
				return false
			}
		}
	}
	return true
}
func (r *LearnRecord) recordMirror(offset uint64, n uint32) {
	if n == 0 || n > block || offset/block != uint64(r.Key.Offset)/block {
		return
	}
	victim := 0
	for i, s := range r.Mirror {
		if s.Offset == offset && s.Length == n {
			if s.Count < 255 {
				r.Mirror[i].Count++
			}
			return
		}
		if s.Count < r.Mirror[victim].Count {
			victim = i
		}
	}
	span := mirrorSpan{offset, n, 1}
	if len(r.Mirror) < spansPerWindow {
		r.Mirror = append(r.Mirror, span)
	} else {
		r.Mirror[victim] = span
	}
}
func (a *mirrorAdvisor) restore(row Row, r *LearnRecord) {
	if row.Size <= 0 || row.Path != r.Key.Path || row.Revision != r.Key.Revision || !validMirrorSpans(*r) {
		return
	}
	for _, span := range r.Mirror {
		if span.Count >= 2 && span.Offset < uint64(row.Size) && uint64(span.Length) <= uint64(row.Size)-span.Offset {
			a.update(mirrorKey{row.Revision, span.Offset, span.Length}, true)
		}
	}
}
