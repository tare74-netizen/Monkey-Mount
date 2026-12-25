// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"math/bits"
	"sort"
	"sync"
)

// DEEP LEARN analysis of console reads. Written by the learner goroutine and
// read by the status page.
const (
	busyReads = 3  // other requests in flight that make a moment a load peak
	buckets   = 33 // power-of-two latency buckets, microseconds
)

type deepStats struct {
	mu      sync.Mutex
	latency [sourceSSD + 1][buckets]uint64
	peak    int
	overlap uint64 // LAN and USB requests in flight together
	meter   meterSnapshot
}

// request is one console read; merged USB windows share start and end.
type request struct {
	start, end uint64
	source     uint8
}

func span(e teleEvent) request {
	start := uint64(0)
	if e.end > uint64(e.latency) {
		start = e.end - uint64(e.latency)
	}
	return request{start, e.end, e.source}
}

// observe returns, per event, whether it ran during a load peak. Overlap is
// seen within one batch only, so the figures are a lower bound.
func (d *deepStats) observe(b teleBatch) []bool {
	seen := map[request]bool{}
	var all []request
	for _, e := range b.events {
		if r := span(e); !seen[r] {
			seen[r] = true
			all = append(all, r)
		}
	}
	others := map[request]int{}
	d.mu.Lock()
	defer d.mu.Unlock()
	d.meter = b.meter
	for i, a := range all {
		d.latency[a.source][bits.Len64(a.end-a.start)%buckets]++
		for _, c := range all[i+1:] {
			if a.start < c.end && c.start < a.end {
				others[a]++
				others[c]++
				if a.source+c.source == sourceLAN+sourceUSB && a.source != c.source {
					d.overlap++
				}
			}
		}
		if others[a]+1 > d.peak {
			d.peak = others[a] + 1
		}
	}
	busy := make([]bool, len(b.events))
	for i, e := range b.events {
		busy[i] = others[span(e)] >= busyReads
	}
	return busy
}

// percentile returns the upper bound of the bucket holding the percentile.
func percentile(h *[buckets]uint64, p uint64) uint64 {
	var total, sum uint64
	for _, n := range h {
		total += n
	}
	if total == 0 {
		return 0
	}
	i := sort.Search(buckets, func(i int) bool {
		sum = 0
		for _, n := range h[:i+1] {
			sum += n
		}
		return sum*100 >= total*p
	})
	return 1<<uint(i) - 1
}

func (d *deepStats) snapshot() map[string]any {
	d.mu.Lock()
	defer d.mu.Unlock()
	out := map[string]any{"peak_concurrent": d.peak, "lan_usb_overlaps": d.overlap, "console_meter": d.meter}
	for source, name := range map[int]string{sourceLAN: "lan", sourceUSB: "usb", sourceSSD: "ssd"} {
		h := &d.latency[source]
		out[name+"_latency_us"] = map[string]uint64{"p50": percentile(h, 50), "p95": percentile(h, 95), "p99": percentile(h, 99)}
	}
	return out
}
