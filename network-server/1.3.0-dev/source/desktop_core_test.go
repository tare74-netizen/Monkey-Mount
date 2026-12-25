//go:build desktop

package main

import (
	"net"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestDesktopLifecycle(t *testing.T) {
	root := t.TempDir()
	g := filepath.Join(root, "Game")
	if e := os.MkdirAll(filepath.Join(g, "sce_sys"), 0700); e != nil {
		t.Fatal(e)
	}
	for f, b := range map[string]string{"eboot.bin": "boot", "sce_sys/param.json": "{}", "ampr_zstd.index": "AMPRZPK1", "ampr_zstd-000.pak": "test"} {
		if e := os.WriteFile(filepath.Join(g, f), []byte(b), 0600); e != nil {
			t.Fatal(e)
		}
	}
	l, e := net.Listen("tcp4", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	p := l.Addr().(*net.TCPAddr).Port
	l.Close()
	c := defaults()
	c.Port = p
	c.Roots = []Root{{root, ""}}
	c.MemoryGuard = false
	d := &desktopSession{cfg: c, path: filepath.Join(t.TempDir(), "config.json")}
	if e = d.save(c); e != nil {
		t.Fatal(e)
	}
	if e = d.start(); e != nil {
		t.Fatal(e)
	}
	defer func() { _ = d.stopServer() }()
	conn, e := net.Dial("tcp4", d.listener.Addr().String())
	if e != nil {
		t.Fatal(e)
	}
	defer conn.Close()
	for i := 0; i < 100; i++ {
		d.server.mu.Lock()
		n := len(d.server.clients)
		d.server.mu.Unlock()
		if n > 0 {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if e = d.stopServer(); e == nil {
		t.Fatal("stop should refuse active clients")
	}
	c.Cache = 1
	c.Prefetch = 0
	if e = d.save(c); e != nil {
		t.Fatal(e)
	}
	_, budget := d.server.cache.sizes()
	if budget != 1<<20 || d.pending() {
		t.Fatal("live performance change failed")
	}
	c.Depth = 6
	if e = d.save(c); e != nil {
		t.Fatal(e)
	}
	if !d.pending() {
		t.Fatal("restart required flag missing")
	}
	conn.Close()
	for i := 0; i < 100; i++ {
		if e = d.stopServer(); e == nil {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if d.server != nil {
		t.Fatal("server failed to stop")
	}
	if e = d.start(); e != nil {
		t.Fatal(e)
	}
	if d.running.Depth != 6 {
		t.Fatal("pending config not applied")
	}
	loaded, e := loadDesktop(d.path)
	if e != nil || loaded.cfg.Cache != 1 {
		t.Fatal("config persistence failure", e)
	}
}
