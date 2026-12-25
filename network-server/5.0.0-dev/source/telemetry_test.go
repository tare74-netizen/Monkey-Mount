// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"encoding/hex"
	"os"
	"path/filepath"
	"testing"
	"time"
)

// Produced by the console's encoder (banana_network/telemetry.rs).
const consoleBatch = "4d544c3107070707070707070707070707070707000000000000000b00000000000000030004000167616d6501000205762e70616b00000000000000050000000000040000000010000000753000020201"

func TestTelemetryWire(t *testing.T) {
	p, _ := hex.DecodeString(consoleBatch)
	b, err := parseTelemetry(p)
	if err != nil || b.root != "game" || b.names[2] != "v.pak" || b.session != 11 || b.dropped != 3 || len(b.events) != 1 {
		t.Fatal(b, err)
	}
	if e := b.events[0]; e.offset != 262144 || e.length != 4096 || e.latency != 30000 || e.source != sourceUSB || !e.ok {
		t.Fatal(e)
	}
	for n := range p {
		if _, err := parseTelemetry(p[:n]); err == nil {
			t.Fatal("truncated batch accepted", n)
		}
	}
	if _, err := parseTelemetry(append(p, 0)); err == nil {
		t.Fatal("trailing byte accepted")
	}
}

func TestTelemetryLearning(t *testing.T) {
	t.Setenv("MONKEY_LEARNING_DIR", t.TempDir())
	t.Setenv("MONKEY_LEARNING", "learn")
	root := t.TempDir()
	index := make([]byte, 64)
	for i := 24; i < 40; i++ {
		index[i] = 7 // archive id used by the fixture
	}
	for name, b := range map[string][]byte{"game/eboot.bin": []byte("x"), "game/sce_sys/param.json": []byte("{}"),
		"game/ampr_zstd.index": index, "game/v.pak": make([]byte, 2*block)} {
		f := filepath.Join(root, name)
		if err := os.MkdirAll(filepath.Dir(f), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(f, b, 0600); err != nil {
			t.Fatal(err)
		}
	}
	cfg := defaults()
	cfg.Roots = []Root{{Path: root}}
	cfg.Prefetch = 0
	s, err := newServer(cfg)
	if err != nil {
		t.Fatal(err)
	}
	p, _ := hex.DecodeString(consoleBatch)
	if err := s.telemetry(p); err != nil {
		t.Fatal(err)
	}
	for end := time.Now().Add(2 * time.Second); s.learning.teleStats.usb.Load() == 0; time.Sleep(time.Millisecond) {
		if time.Now().After(end) {
			t.Fatal("not recorded", s.learning.teleStats.snapshot())
		}
	}
	// Three demands for one block make it worth SSD space.
	for i := 0; i < 2; i++ {
		if err := s.telemetry(p); err != nil {
			t.Fatal(err)
		}
	}
	for end := time.Now().Add(2 * time.Second); s.learning.teleStats.usb.Load() < 3; time.Sleep(time.Millisecond) {
		if time.Now().After(end) {
			t.Fatal("not recorded")
		}
	}
	request, _ := hex.DecodeString("5353443107070707070707070707070707070707010000000500000009000467616d65")
	request[20], request[24] = 0, 0 // idle, first page
	rows, err := s.ssdPlan(request)
	if err != nil || string(rows) != "\x05v.pak\x00\x00\x00\x01" {
		t.Fatalf("bad plan %q %v", rows, err)
	}
	request[20] = ssdPlanBuilding
	if _, err := s.ssdPlan(request); err != nil || s.learning.holdUntil.Load() <= time.Now().UnixNano() {
		t.Fatal("learning not held while building", err)
	}
	request[20] = ssdPlanDone
	if rows, err := s.ssdPlan(request); err != nil || len(rows) != 0 || s.learning.holdUntil.Load() > time.Now().UnixNano() {
		t.Fatal("hold not released", err)
	}
	s.stopOnce.Do(func() { close(s.stop) })
	<-s.learning.done
	var got *LearnRecord
	for _, profile := range s.learning.profiles {
		for _, r := range profile.records {
			got = r
		}
	}
	if got == nil || got.USBReads != 3 || got.Count != 3 || got.SlowReads != 3 || got.USBLatency != 30000 || len(got.Mirror) != 1 {
		t.Fatalf("bad record %+v", got)
	}
}

func TestTelemetryRefusedWhenOff(t *testing.T) {
	if (&Server{}).telemetry(nil) == nil {
		t.Fatal("accepted while learning is off")
	}
}
