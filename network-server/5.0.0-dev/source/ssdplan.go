// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"encoding/binary"
	"sort"
	"time"
)

// The console asks which packed blocks are worth keeping on its SSD. Only
// positions are sent; the console copies the bytes from its own USB volume.
const ssdPlanOp = 10

const (
	ssdPlanIdle     = 0
	ssdPlanBuilding = 1
	ssdPlanDone     = 2
	ssdPageRows     = 256
	ssdHold         = 2 * time.Minute
)

type ssdRequest struct {
	archive       [16]byte
	state         uint8
	start, blocks uint32
	root          string
}

type ssdQuery struct {
	request ssdRequest
	reply   chan []byte
}

func parseSSDRequest(p []byte) (ssdRequest, error) {
	var r ssdRequest
	if len(p) < 31 || string(p[:4]) != "SSD1" {
		return r, invalid
	}
	copy(r.archive[:], p[4:20])
	r.state = p[20]
	r.start = binary.BigEndian.Uint32(p[21:])
	r.blocks = binary.BigEndian.Uint32(p[25:])
	n := int(binary.BigEndian.Uint16(p[29:]))
	r.root = string(p[31:])
	if r.state > ssdPlanDone || n != len(r.root) || (n != 0 && !validRel(r.root)) {
		return r, invalid
	}
	return r, nil
}

func (s *Server) ssdPlan(p []byte) ([]byte, error) {
	l := s.learning
	if l == nil {
		return nil, invalid
	}
	r, e := parseSSDRequest(p)
	if e != nil {
		return nil, e
	}
	switch r.state {
	case ssdPlanBuilding:
		l.holdUntil.Store(time.Now().Add(ssdHold).UnixNano())
	case ssdPlanDone:
		l.holdUntil.Store(time.Now().UnixNano())
	}
	q := ssdQuery{r, make(chan []byte, 1)}
	timeout := time.After(5 * time.Second)
	select {
	case l.ssdPlans <- q:
	case <-timeout:
		return nil, invalid
	}
	select {
	case b := <-q.reply:
		return b, nil
	case <-timeout:
		return nil, invalid
	}
}

// ssdPlan runs on the learner goroutine. Rows: name_len u8, name, block u32,
// most valuable first. Blocks seen only once are not worth SSD space.
func (l *Learner) ssdPlan(r ssdRequest) []byte {
	prefix := r.root
	if prefix != "" {
		prefix += "/"
	}
	index, ok := l.server.lookup(prefix + "ampr_zstd.index")
	if !ok || r.state == ssdPlanDone || !l.sameArchive(prefix, r.archive) {
		return []byte{}
	}
	id, _ := l.group(index)
	if id == "" {
		return []byte{}
	}
	type row struct {
		name  string
		block uint32
		score uint64
	}
	var rows []row
	for key, rec := range l.profile(id, time.Now()).records {
		if (rec.Sessions < 2 && rec.Count < 3) || len(key.Path) <= len(prefix) || key.Path[:len(prefix)] != prefix {
			continue
		}
		pak, ok := l.server.lookup(key.Path)
		name := key.Path[len(prefix):]
		if !ok || pak.Suffix != ".pak" || pak.Revision != key.Revision || key.Offset >= pak.Size || len(name) > 32 {
			continue
		}
		// Demand, weighted up where console reads were slow.
		rows = append(rows, row{name, uint32(key.Offset / block), uint64(rec.Count) + 4*uint64(rec.SlowReads) + 4*uint64(rec.ContendedReads)})
	}
	sort.Slice(rows, func(i, j int) bool {
		a, b := rows[i], rows[j]
		if a.score != b.score {
			return a.score > b.score
		}
		if a.name != b.name {
			return a.name < b.name
		}
		return a.block < b.block
	})
	out := []byte{}
	for i := uint64(r.start); i < uint64(len(rows)) && i < uint64(r.start)+ssdPageRows; i++ {
		out = append(out, uint8(len(rows[i].name)))
		out = append(out, rows[i].name...)
		out = binary.BigEndian.AppendUint32(out, rows[i].block)
	}
	return out
}
