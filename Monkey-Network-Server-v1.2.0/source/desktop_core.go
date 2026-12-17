//go:build desktop

package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"time"
)

// A desktop session owns the listener and never starts the HTTP dashboard.
// All methods are called on the GUI thread.
type desktopSession struct {
	cfg, running Config
	path         string
	server       *Server
	listener     net.Listener
	lastBytes    uint64
	lastTime     time.Time
}

func loadDesktop(path string) (*desktopSession, error) {
	c := defaults()
	b, e := os.ReadFile(path)
	if e == nil {
		if e = json.Unmarshal(b, &c); e != nil {
			return nil, e
		}
	} else if !errors.Is(e, os.ErrNotExist) {
		return nil, e
	}
	return &desktopSession{cfg: c, path: path}, nil
}
func (d *desktopSession) start() error {
	if d.server != nil {
		return nil
	}
	c := d.cfg
	if e := validate(&c); e != nil {
		return e
	}
	if len(c.Roots) == 0 {
		return errors.New("Add at least one game folder first")
	}
	l, e := net.Listen("tcp4", fmt.Sprintf("%s:%d", c.Bind, c.Port))
	if e != nil {
		return e
	}
	s, e := newServer(c)
	if e != nil {
		l.Close()
		return e
	}
	d.server, d.listener, d.running = s, l, c
	d.lastBytes = 0
	d.lastTime = time.Now()
	go s.serve(l)
	s.event("Native desktop server started: " + l.Addr().String())
	return nil
}
func (d *desktopSession) stopServer() error {
	s := d.server
	if s == nil {
		return nil
	}
	s.mu.Lock()
	if len(s.clients) > 0 {
		s.mu.Unlock()
		return errors.New("Clients still connected. Close all network games and wait for idle connections to close (up to 30 seconds).")
	}
	s.stopping = true
	s.mu.Unlock()
	d.listener.Close()
	s.stopOnce.Do(func() { close(s.stop) })
	if s.learning != nil { <-s.learning.done }
	s.cache.clear()
	d.server = nil
	d.listener = nil
	return nil
}
func (d *desktopSession) save(c Config) error {
	if e := validate(&c); e != nil {
		return e
	}
	if e := saveConfig(d.path, c); e != nil {
		return e
	}
	d.cfg = c
	if d.server != nil {
		d.server.applyPerformance(c)
		r := &d.running
		r.Cache = c.Cache
		r.Prefetch = c.Prefetch
		r.Connections = c.Connections
		r.Reserve = c.Reserve
		r.Adaptive = c.Adaptive
		r.MemoryGuard = c.MemoryGuard
	}
	return nil
}
func (d *desktopSession) pending() bool {
	return d.server != nil && !reflect.DeepEqual(d.cfg, d.running)
}
func (d *desktopSession) status() (string, string) {
	if d.server == nil {
		return "STOPPED — configure folders and press Start", "No active server. Settings are saved locally."
	}
	s := d.server.stats()
	b := s["network_bytes"].(uint64)
	now := time.Now()
	rate := float64(0)
	if dt := now.Sub(d.lastTime).Seconds(); dt > 0 {
		rate = float64(b-d.lastBytes) / dt / 1048576
	}
	d.lastBytes = b
	d.lastTime = now
	hits, misses := s["hits"].(uint64), s["misses"].(uint64)
	pct := float64(0)
	if hits+misses > 0 {
		pct = 100 * float64(hits) / float64(hits+misses)
	}
	line := fmt.Sprintf("RUNNING  %s:%d   |   %d connections   |   %.2f MiB/s", d.running.Bind, d.running.Port, s["connections"], rate)
	if d.pending() {
		line += "  |  Restart required for network/folders"
	}
	avg := float64(0)
	if n := s["requests"].(uint64); n > 0 {
		avg = float64(s["read_ns"].(uint64)) / float64(n) / 1e6
	}
	details := fmt.Sprintf("Games: %v   Files: %v   Cache: %.1f / %.1f MiB   Hits: %.1f%%\nSent: %.1f MiB   File reads: %.1f MiB   Avg read: %.2f ms   Errors: %v\nAvailable RAM: %.0f MiB   Last PAK: %v\n", s["games"], s["files"], float64(s["cache_bytes"].(int64))/1048576, float64(s["budget_bytes"].(int64))/1048576, pct, float64(b)/1048576, float64(s["disk_bytes"].(uint64))/1048576, avg, s["failures"], float64(s["memory_available"].(int64))/1048576, s["last_pak"])
	details += fmt.Sprintf("SSD hints: %v / %v requests   Restored: %v   Active: %v\n", s["mirror_hints"], s["mirror_requests"], s["mirror_restored"], s["mirror_active"])
	logs := s["log"].([]string)
	if len(logs) > 8 {
		logs = logs[len(logs)-8:]
	}
	return line, details + strings.Join(logs, "\n")
}

const (
	fRoots = iota
	fBind
	fPort
	fAllowed
	fCache
	fPrefetch
	fConnections
	fDepth
	fReserve
	fAdaptive
	fGuard
	fCount
)

var fieldNames = []string{"Game folders (alias|absolute path, one per line)", "Bind IPv4", "BNP2 port", "Allowed PS5 IPs (comma-separated)", "RAM cache MiB (0–65536)", "Prefetch MiB (0–64)", "Connections (1–32)", "Scan depth (1–10)", "RAM reserve MiB (128–32768)", "Adaptive prefetch", "Automatic RAM guard"}

func configFields(c Config) []string {
	roots := []string{}
	for _, r := range c.Roots {
		roots = append(roots, r.Alias+"|"+r.Path)
	}
	return []string{strings.Join(roots, "\n"), c.Bind, strconv.Itoa(c.Port), strings.Join(c.Allowed, ","), strconv.Itoa(c.Cache), strconv.Itoa(c.Prefetch), strconv.Itoa(c.Connections), strconv.Itoa(c.Depth), strconv.Itoa(c.Reserve), strconv.FormatBool(c.Adaptive), strconv.FormatBool(c.MemoryGuard)}
}
func parseFields(v []string) (Config, error) {
	c := defaults()
	for _, line := range strings.Split(v[fRoots], "\n") {
		line = strings.TrimSpace(line)
		if line == "" {
			continue
		}
		a, p, ok := strings.Cut(line, "|")
		if !ok {
			p = a
			a = ""
		}
		c.Roots = append(c.Roots, Root{strings.TrimSpace(p), strings.TrimSpace(a)})
	}
	c.Bind = strings.TrimSpace(v[fBind])
	c.Allowed = nil
	for _, ip := range strings.Split(v[fAllowed], ",") {
		c.Allowed = append(c.Allowed, strings.TrimSpace(ip))
	}
	for _, x := range []struct {
		i int
		p *int
	}{{fPort, &c.Port}, {fCache, &c.Cache}, {fPrefetch, &c.Prefetch}, {fConnections, &c.Connections}, {fDepth, &c.Depth}, {fReserve, &c.Reserve}} {
		n, e := strconv.Atoi(strings.TrimSpace(v[x.i]))
		if e != nil {
			return c, fmt.Errorf("Invalid number: %s", fieldNames[x.i])
		}
		*x.p = n
	}
	c.Adaptive = v[fAdaptive] == "true"
	c.MemoryGuard = v[fGuard] == "true"
	return c, nil
}
func appendRoot(text, path string) string {
	text = strings.TrimSpace(text)
	alias := ""
	if text != "" {
		base := filepath.Base(path)
		if !validPart(base) || skip(base) {
			base = "Library"
		}
		alias = base
		for i := 2; strings.Contains(strings.ToLower(text), strings.ToLower(alias)+"|"); i++ {
			alias = fmt.Sprintf("%s%d", base, i)
		}
		text += "\n"
	}
	return text + alias + "|" + path
}
func defaultDesktopConfig() string {
	dir, e := os.UserConfigDir()
	if e != nil {
		dir = "."
	}
	return filepath.Join(dir, "MonkeyNetwork", "monkey-server.json")
}
