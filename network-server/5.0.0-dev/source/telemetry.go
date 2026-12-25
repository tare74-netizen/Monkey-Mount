// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"bytes"
	"encoding/binary"
	"io"
	"strings"
	"sync/atomic"
	"time"
)

// Read metadata sent by the console on its own BNP2 connection. No game bytes.
const telemetryOp = 9

const (
	sourceLAN = 1
	sourceUSB = 2
	sourceSSD = 3
	teleMax   = 64
	teleSlow  = 20000 // microseconds
)

type teleEvent struct {
	end, offset     uint64
	length, latency uint32
	volume          uint16
	source          uint8
	ok              bool
}

type teleBatch struct {
	archive          [16]byte
	session, dropped uint64
	root             string
	names            map[uint16]string
	events           []teleEvent
	deep             bool
	meter            meterSnapshot
}

// The console meter's cumulative counters, sent by DEEP LEARN.
type meterSnapshot struct {
	USBBytes, LANBytes, Reads, Micros, PeakUS, Slow, Errors uint64
}

type teleStats struct {
	lan, usb, ssd, shared, rejected, serverDropped, consoleDropped atomic.Uint64
}

func (t *teleStats) snapshot() map[string]uint64 {
	return map[string]uint64{"lan": t.lan.Load(), "usb": t.usb.Load(), "ssd": t.ssd.Load(),
		"shared_blocks": t.shared.Load(), "rejected": t.rejected.Load(),
		"server_dropped_batches": t.serverDropped.Load(), "console_dropped": t.consoleDropped.Load()}
}

func parseTelemetry(p []byte) (teleBatch, error) {
	var b teleBatch
	r := bytes.NewReader(p)
	var head struct {
		Magic            [4]byte
		Archive          [16]byte
		Session, Dropped uint64
		RootLen, Count   uint16
	}
	if binary.Read(r, binary.BigEndian, &head) != nil || (string(head.Magic[:]) != "MTL1" && string(head.Magic[:]) != "MTL2") || head.Count == 0 || head.Count > teleMax {
		return b, invalid
	}
	b.archive, b.session, b.dropped = head.Archive, head.Session, head.Dropped
	text := func(n int) (string, bool) {
		s := make([]byte, n)
		_, e := io.ReadFull(r, s)
		return string(s), e == nil
	}
	root, ok := text(int(head.RootLen))
	if !ok || (root != "" && !validRel(root)) {
		return b, invalid
	}
	b.root = root
	volumes, e := r.ReadByte()
	if e != nil {
		return b, invalid
	}
	b.names = make(map[uint16]string)
	for i := 0; i < int(volumes); i++ {
		var v struct {
			Volume uint16
			Len    uint8
		}
		if binary.Read(r, binary.BigEndian, &v) != nil {
			return b, invalid
		}
		name, ok := text(int(v.Len))
		if !ok || !validRel(name) || strings.ContainsAny(name, "/\\") {
			return b, invalid
		}
		b.names[v.Volume] = name
	}
	b.deep = string(head.Magic[:]) == "MTL2"
	tail := 0
	if b.deep {
		tail = 56
	}
	if r.Len() != int(head.Count)*28+tail {
		return b, invalid
	}
	for i := 0; i < int(head.Count); i++ {
		var w struct {
			End, Offset     uint64
			Length, Latency uint32
			Volume          uint16
			Source, OK      uint8
		}
		if binary.Read(r, binary.BigEndian, &w) != nil || w.Source < sourceLAN || w.Source > sourceSSD || w.OK > 1 || b.names[w.Volume] == "" {
			return b, invalid
		}
		b.events = append(b.events, teleEvent{w.End, w.Offset, w.Length, w.Latency, w.Volume, w.Source, w.OK == 1})
	}
	if b.deep && binary.Read(r, binary.BigEndian, &b.meter) != nil {
		return b, invalid
	}
	return b, nil
}

// telemetry refuses when learning is off, which makes the console back off.
func (s *Server) telemetry(p []byte) error {
	if s.learning == nil {
		return invalid
	}
	b, e := parseTelemetry(p)
	if e != nil {
		return e
	}
	select {
	case s.learning.tele <- b:
	default:
		s.learning.teleStats.serverDropped.Add(1)
	}
	return nil
}

// sameArchive compares the console's archive id with the served index header.
func (l *Learner) sameArchive(prefix string, want [16]byte) bool {
	row, ok := l.server.lookup(prefix + "ampr_zstd.index")
	if !ok {
		return false
	}
	f, e := openRow(row)
	if e != nil {
		return false
	}
	defer f.Close()
	var h [40]byte
	if _, e := f.ReadAt(h[:], 0); e != nil {
		return false
	}
	return bytes.Equal(h[24:40], want[:])
}

func countUp(n *uint32) {
	if *n < 1000000 {
		*n++
	}
}

func average(old, next uint32) uint32 {
	if old == 0 {
		return next
	}
	return old - old/8 + next/8
}

// processTelemetry runs on the learner goroutine. It only records: console
// events never schedule server prefetch.
func (l *Learner) processTelemetry(b teleBatch) {
	prefix := b.root
	if prefix != "" {
		prefix += "/"
	}
	now := time.Now()
	if now.UnixNano() < l.holdUntil.Load() {
		return
	}
	// The counter is cumulative per console session; keep the latest value.
	l.teleStats.consoleDropped.Store(b.dropped)
	if !l.sameArchive(prefix, b.archive) {
		l.teleStats.rejected.Add(uint64(len(b.events)))
		return
	}
	var busy []bool
	if b.deep {
		busy = l.deep.observe(b)
	}
	for i, ev := range b.events {
		row, ok := l.server.lookup(prefix + b.names[ev.volume])
		if !ok || row.Suffix != ".pak" || ev.length == 0 || row.Size <= 0 ||
			ev.offset >= uint64(row.Size) || uint64(ev.length) > uint64(row.Size)-ev.offset {
			l.teleStats.rejected.Add(1)
			continue
		}
		id, _ := l.group(row)
		if id == "" || !ev.ok {
			l.teleStats.rejected.Add(1)
			continue
		}
		p := l.profile(id, now)
		key := LearnKey{row.Path, row.Revision, int64(ev.offset) / block * block}
		if !validLearnKey(key) {
			continue
		}
		var r *LearnRecord
		if ev.source == sourceLAN {
			// The server counted this read when it served it.
			l.teleStats.lan.Add(1)
			if r = p.records[key]; r == nil {
				continue
			}
		} else {
			if p.last.IsZero() || now.Sub(p.last) > 10*time.Minute {
				p.session = now.UnixNano()
			}
			p.last = now
			if r = recordLearn(p, key, now.UnixNano()); r == nil {
				continue
			}
			countUp(&r.Count)
			if r.LastSession != p.session {
				countUp(&r.Sessions)
				r.LastSession = p.session
			}
			r.LastUsed = now.UnixNano()
			r.recordMirror(ev.offset, ev.length)
		}
		shared := r.LANReads > 0 && r.USBReads > 0
		switch ev.source {
		case sourceLAN:
			countUp(&r.LANReads)
			r.LANLatency = average(r.LANLatency, ev.latency)
		case sourceUSB:
			l.teleStats.usb.Add(1)
			countUp(&r.USBReads)
			r.USBLatency = average(r.USBLatency, ev.latency)
		case sourceSSD:
			l.teleStats.ssd.Add(1)
			countUp(&r.SSDReads)
			r.SSDLatency = average(r.SSDLatency, ev.latency)
		}
		if !shared && r.LANReads > 0 && r.USBReads > 0 {
			l.teleStats.shared.Add(1)
		}
		if ev.latency > teleSlow {
			countUp(&r.SlowReads)
			if b.deep && busy[i] {
				countUp(&r.ContendedReads)
			}
		}
		p.dirty = true
	}
	l.active.Store(int64(len(l.profiles)))
}
