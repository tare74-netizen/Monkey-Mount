// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"encoding/binary"
	"encoding/hex"
	"testing"
)

func TestDeepBatchCarriesMeter(t *testing.T) {
	p, _ := hex.DecodeString(consoleBatch)
	copy(p, "MTL2")
	for i := uint64(1); i <= 7; i++ {
		p = binary.BigEndian.AppendUint64(p, i)
	}
	b, err := parseTelemetry(p)
	if err != nil || !b.deep || b.meter.USBBytes != 1 || b.meter.Errors != 7 {
		t.Fatal(b.meter, err)
	}
	if _, err := parseTelemetry(p[:len(p)-1]); err == nil {
		t.Fatal("short meter block accepted")
	}
}

func TestDeepConcurrencyAndPercentiles(t *testing.T) {
	var d deepStats
	ev := func(end uint64, latency uint32, source uint8) teleEvent {
		return teleEvent{end: end, latency: latency, source: source, ok: true}
	}
	// Two merged USB windows are one request, overlapped by three LAN reads.
	busy := d.observe(teleBatch{events: []teleEvent{
		ev(1000, 900, sourceUSB), ev(1000, 900, sourceUSB),
		ev(500, 100, sourceLAN), ev(600, 300, sourceLAN), ev(700, 200, sourceLAN),
		ev(5000, 10, sourceLAN)}})
	if d.peak != 4 || d.overlap != 3 || !busy[0] || busy[5] {
		t.Fatal(d.peak, d.overlap, busy)
	}
	if got := percentile(&d.latency[sourceUSB], 99); got != 1023 {
		t.Fatal(got)
	}
}
