// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"bytes"
	"encoding/binary"
	"io"
	"net"
	"os"
	"path/filepath"
	"testing"
	"time"
)

// Synthetic library only. Check both ordinary and opt-in read responses.
func TestMirrorWireCompatibility(t *testing.T) {

	t.Setenv("MONKEY_LEARNING_DIR", t.TempDir())
	root := t.TempDir()
	if err := os.MkdirAll(filepath.Join(root, "sce_sys"), 0700); err != nil {
		t.Fatal(err)
	}
	payload := bytes.Repeat([]byte{1, 2, 3, 4}, 1024)
	for name, b := range map[string][]byte{"eboot.bin": []byte("fixture"), "ampr_zstd.index": []byte("fixture"), "sce_sys/param.json": []byte("{}"), "data.pak": payload} {
		if err := os.WriteFile(filepath.Join(root, name), b, 0600); err != nil {
			t.Fatal(err)
		}
	}
	cfg := defaults()
	cfg.Roots = []Root{{Path: root}}
	cfg.Prefetch = 0
	run := func(mode string, restore bool) {
		t.Helper()
		t.Setenv("MONKEY_LEARNING", mode)
		s, err := newServer(cfg)
		if err != nil {
			t.Fatal(err)
		}
		defer func() {
			s.stopOnce.Do(func() { close(s.stop) })
			if s.learning != nil {
				<-s.learning.done
			}
		}()
		a, b := net.Pipe()
		defer a.Close()
		defer b.Close()
		done := make(chan struct{})
		go func() { defer close(done); s.handle(b, "127.0.0.1") }()
		if err := a.SetDeadline(time.Now().Add(5 * time.Second)); err != nil {
			t.Fatal(err)
		}
		read := func(op uint32, id uint32, wantHint bool) {
			p := []byte("data.pak")
			h := make([]byte, 28+len(p))
			copy(h, "BNP2")
			binary.BigEndian.PutUint32(h[4:], op)
			binary.BigEndian.PutUint32(h[8:], id)
			binary.BigEndian.PutUint64(h[12:], 64)
			binary.BigEndian.PutUint32(h[20:], uint32(len(p)))
			binary.BigEndian.PutUint32(h[24:], 128)
			copy(h[28:], p)
			if err := writeAll(a, h); err != nil {
				t.Fatal(err)
			}
			var r [24]byte
			if _, err := io.ReadFull(a, r[:]); err != nil {
				t.Fatal(err)
			}
			v := binary.BigEndian.Uint64(r[12:])
			n := binary.BigEndian.Uint32(r[20:])
			if string(r[:4]) != "BNP2" || binary.BigEndian.Uint32(r[4:]) != 0 || binary.BigEndian.Uint32(r[8:]) != id || n != 128 || v&^mirrorHintBit != uint64(len(payload)) || (v&mirrorHintBit != 0) != wantHint {
				t.Fatalf("bad response: %x", r)
			}
			data := make([]byte, n)
			if _, err := io.ReadFull(a, data); err != nil {
				t.Fatal(err)
			}
			if !bytes.Equal(data, payload[64:192]) {
				t.Fatal("payload changed")
			}
		}
		read(3, 1, false)
		if restore {
			deadline := time.Now().Add(2 * time.Second)
			for s.mirror.restored.Load() == 0 && time.Now().Before(deadline) {
				time.Sleep(time.Millisecond)
			}
			if s.mirror.restored.Load() != 1 {
				t.Fatal("expected one restored span")
			}
		}
		read(mirrorReadOp, 2, restore)
		read(mirrorReadOp, 3, mode == "active")
		read(3, 4, false)
		var want uint64
		if mode == "active" {
			want = 1
		}
		if restore {
			want++
		}
		if s.mirrorRequests.Load() != 2 || s.mirrorHints.Load() != want {
			t.Fatal("bad counters")
		}
		a.Close()
		<-done
	}
	run("off", false)
	run("active", false)
	run("active", true)
	// Learn-only must save observations without sending any hints.
	t.Setenv("MONKEY_LEARNING_DIR", t.TempDir())
	run("learn", false)
	run("active", true)
	// Changing the volume revision must invalidate all previous suggestions.
	if err := os.WriteFile(filepath.Join(root, "data.pak"), append(payload, 0), 0600); err != nil {
		t.Fatal(err)
	}
	payload = append(payload, 0)
	run("active", false)
}
