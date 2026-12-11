// SPDX-License-Identifier: GPL-3.0-or-later
package main

import "sync"

// BNP2 op 5 is an opt-in data read made under measured client pressure.
// Its response value uses bit 63 for a best-effort admission hint; all other
// bits retain the existing file size. Ordinary op 3 responses are unchanged.
const mirrorReadOp uint32 = 5
const mirrorHintBit uint64 = 1 << 63
const mirrorHistorySlots = 8192

type mirrorKey struct {
 revision string
 offset uint64
 length uint32
}
type mirrorEntry struct { key mirrorKey; count uint8 }
type mirrorAdvisor struct { mu sync.Mutex; entries [mirrorHistorySlots]mirrorEntry }

// Direct mapped history keeps memory bounded, and collisions merely drop hints.
// No disk IO, background prefetch, or allocation of remote data is performed.
func (a *mirrorAdvisor) observe(revision string, offset uint64, length uint32, pressure bool) bool {
 if revision == "" || length == 0 || length > 256*1024 || len(revision)>256 { return false }
 h:=uint64(14695981039346656037)
 for i:=0;i<len(revision);i++ {h=(h^uint64(revision[i]))*1099511628211}
 h=(h^offset)*1099511628211; h=(h^uint64(length))*1099511628211
 h ^= h>>33; h *= 0xff51afd7ed558ccd; h ^= h>>33
 k:=mirrorKey{revision,offset,length}
 a.mu.Lock(); defer a.mu.Unlock()
 e:=&a.entries[h%mirrorHistorySlots]
 if e.key!=k { *e=mirrorEntry{key:k,count:1} } else if e.count<255 {e.count++}
 return pressure && e.count>=2
}
