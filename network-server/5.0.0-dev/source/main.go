// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"container/list"
	"crypto/rand"
	_ "embed"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"reflect"
	"runtime"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"
)

const version = "5.0.0-dev"
const block = 256 * 1024
const max = 4 * 1024 * 1024

var invalid = errors.New("invalid request")
var overflow = errors.New("catalog exceeds 4 MiB")
var changed = errors.New("file changed; refresh catalog")

type Root struct {
	Path  string `json:"path"`
	Alias string `json:"alias"`
}
type Config struct {
	Roots       []Root   `json:"roots"`
	Bind        string   `json:"bind"`
	Port        int      `json:"port"`
	Allowed     []string `json:"allowed"`
	Cache       int      `json:"cache_mib"`
	Prefetch    int      `json:"prefetch_mib"`
	Adaptive    bool     `json:"adaptive"`
	Connections int      `json:"connections"`
	Depth       int      `json:"depth"`
	MemoryGuard bool     `json:"memory_guard"`
	Reserve     int      `json:"reserve_mib"`
}

func defaults() Config {
	return Config{[]Root{}, "127.0.0.1", 18773, []string{"127.0.0.1"}, 128, 8, true, 4, 5, true, 512}
}
func validPart(s string) bool {
	if s == "" || s == "." || s == ".." || !utf8.ValidString(s) || strings.ContainsAny(s, "\\/:\x00") {
		return false
	}
	for _, c := range s {
		if c < 32 {
			return false
		}
	}
	return true
}
func validRel(s string) bool {
	if len(s) > 4096 {
		return false
	}
	for _, p := range strings.Split(s, "/") {
		if !validPart(p) {
			return false
		}
	}
	return true
}
func skip(s string) bool {
	switch strings.ToLower(s) {
	case "saves", "save-backups", "savedata", "__pycache__":
		return true
	}
	return strings.HasPrefix(s, ".")
}
func validate(c *Config) error {
	ip := net.ParseIP(c.Bind)
	if ip == nil || ip.To4() == nil || (!ip.IsPrivate() && !ip.IsLoopback() && !ip.IsUnspecified() && !ip.IsLinkLocalUnicast()) {
		return errors.New("bind must be private IPv4, loopback or 0.0.0.0")
	}
	if c.Port < 1 || c.Port > 65535 || c.Cache < 0 || c.Cache > 65536 || c.Prefetch < 0 || c.Prefetch > 64 || c.Connections < 1 || c.Connections > 32 || c.Depth < 1 || c.Depth > 10 || c.Reserve < 128 || c.Reserve > 32768 {
		return errors.New("setting out of range")
	}
	if len(c.Allowed) == 0 || len(c.Allowed) > 32 || len(c.Roots) > 32 {
		return errors.New("1–32 allowed IPs, 0–32 roots")
	}
	for _, s := range c.Allowed {
		ip := net.ParseIP(s)
		if ip == nil || ip.To4() == nil || (!ip.IsPrivate() && !ip.IsLoopback() && !ip.IsLinkLocalUnicast()) {
			return errors.New("allowed clients must be private IPv4 addresses")
		}
	}
	aliases := map[string]bool{}
	paths := map[string]bool{}
	for i := range c.Roots {
		r := &c.Roots[i]
		if !filepath.IsAbs(r.Path) {
			return errors.New("absolute directory required")
		}
		r.Path = filepath.Clean(r.Path)
		if paths[r.Path] {
			return errors.New("duplicate root")
		}
		paths[r.Path] = true
		if r.Alias == "" && !aliases[""] {
		} else if !validPart(r.Alias) || skip(r.Alias) || aliases[strings.ToLower(r.Alias)] {
			return errors.New("roots require unique aliases; at most one blank legacy alias")
		}
		aliases[strings.ToLower(r.Alias)] = true
		if e := checkRoot(r.Path); e != nil {
			return fmt.Errorf("root %s: %w", r.Path, e)
		}
	}
	return nil
}
func saveConfig(path string, c Config) error {
	b, e := json.MarshalIndent(c, "", "  ")
	if e != nil {
		return e
	}
	if e = os.MkdirAll(filepath.Dir(path), 0700); e != nil {
		return e
	}
	f, e := os.CreateTemp(filepath.Dir(path), ".monkey-config-")
	if e != nil {
		return e
	}
	defer os.Remove(f.Name())
	_, e = f.Write(b)
	if e == nil {
		e = f.Sync()
	}
	ce := f.Close()
	if e == nil {
		e = ce
	}
	if e != nil {
		return e
	}
	return replaceFile(f.Name(), path)
}

type Row struct {
	Path     string `json:"path"`
	Size     int64  `json:"size"`
	Suffix   string `json:"suffix"`
	Revision string `json:"revision"`
	root     string
	rel      string
}
type Catalog struct {
	Packages []byte
	transfers map[string]Row
	Rows  map[string]Row
	Blob  []byte
	Games int
}

func scan(c Config) (Catalog, error) {
	rows := map[string]Row{}
	aliases := map[string]bool{}
	for _, r := range c.Roots {
		if r.Alias != "" {
			aliases[strings.ToLower(r.Alias)] = true
		}
	}
	games := 0
	packages := packageList{Items: []packageInfo{}}
	for _, r := range c.Roots {
		err := filepath.WalkDir(r.Path, func(p string, d fs.DirEntry, e error) error {
			if e != nil {
				return e
			}
			if !d.IsDir() {
				packages.consider(r, p, d, aliases)
				return nil
			}
			rel, e := filepath.Rel(r.Path, p)
			if e != nil {
				return e
			}
			if rel != "." && (skip(d.Name()) || unsafeEntry(d) || !validPart(d.Name())) {
				return filepath.SkipDir
			}
			depth := 0
			if rel != "." {
				depth = len(strings.Split(rel, string(filepath.Separator)))
			}
			if depth > c.Depth {
				return filepath.SkipDir
			}
			isFile := func(n string) bool {
				f, e := safeOpen(r.Path, filepath.ToSlash(filepath.Join(rel, n)))
				if e != nil {
					return false
				}
				f.Close()
				return true
			}
			if !isFile("eboot.bin") || !(isFile("ampr_zstd.index") || isFile("ampr_assets.index")) || !isFile("sce_sys/param.json") {
				return nil
			}
			games++
			e = filepath.WalkDir(p, func(q string, x fs.DirEntry, e error) error {
				if e != nil {
					return e
				}
				if q != p && (skip(x.Name()) || unsafeEntry(x) || !validPart(x.Name())) {
					if x.IsDir() {
						return filepath.SkipDir
					}
					return nil
				}
				if x.IsDir() {
					return nil
				}
				if !x.Type().IsRegular() {
					return nil
				}
				rr, e := filepath.Rel(r.Path, q)
				if e != nil {
					return e
				}
				rr = filepath.ToSlash(rr)
				key := rr
				if r.Alias == "" && aliases[strings.ToLower(strings.Split(rr, "/")[0])] {
					return errors.New("alias collides with existing unprefixed library path")
				}
				if r.Alias != "" {
					key = r.Alias + "/" + rr
				}
				if !validRel(key) {
					return nil
				}
				f, e := safeOpen(r.Path, rr)
				if e != nil {
					return e
				}
				st, e := f.Stat()
				if e != nil {
					f.Close()
					return e
				}
				rev, e := identity(f, st)
				f.Close()
				if e != nil {
					return e
				}
				if _, ok := rows[key]; ok {
					return errors.New("duplicate catalog path")
				}
				rows[key] = Row{key, st.Size(), strings.ToLower(filepath.Ext(q)), rev, r.Path, rr}
				return nil
			})
			if e != nil {
				return e
			}
			return filepath.SkipDir
		})
		if err != nil {
			return Catalog{}, err
		}
	}
	out := make([]Row, 0, len(rows))
	for _, r := range rows {
		out = append(out, r)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Path < out[j].Path })
	blob, e := json.Marshal(out)
	if e != nil {
		return Catalog{}, e
	}
	if len(blob) > max {
		return Catalog{}, overflow
	}
	encoded := packages.encode()
	return Catalog{Rows: rows, Blob: blob, Games: games, Packages: encoded, transfers: packages.transfers()}, nil
}

type CacheKey struct {
	rev string
	off int64
}
type item struct {
	k   CacheKey
	b   []byte
	pre bool
}
type Cache struct {
	mu                               sync.Mutex
	items                            map[CacheKey]*list.Element
	lru, speculative                 *list.List
	used, budget, preUsed            int64
	evictions                        uint64
	hits, misses, preBlocks, preHits uint64
}

func newCache(b int64) *Cache {
	return &Cache{items: map[CacheKey]*list.Element{}, lru: list.New(), speculative: list.New(), budget: b}
}
func (c *Cache) get(k CacheKey, demand bool) []byte {
	c.mu.Lock()
	defer c.mu.Unlock()
	if e := c.items[k]; e != nil {
		v := e.Value.(*item)
		if demand {
			c.hits++
			if v.pre {
				c.preHits++
				c.preUsed -= int64(len(v.b))
				c.speculative.Remove(e)
				v.pre = false
				c.items[k] = c.lru.PushBack(v)
			} else {
				c.lru.MoveToBack(e)
			}
		}
		return v.b
	}
	if demand {
		c.misses++
	}
	return nil
}
func (c *Cache) evict(l *list.List) bool {
	e := l.Front()
	if e == nil {
		return false
	}
	v := e.Value.(*item)
	n := int64(len(v.b))
	delete(c.items, v.k)
	c.used -= n
	if v.pre {
		c.preUsed -= n
	}
	l.Remove(e)
	c.evictions++
	return true
}
func (c *Cache) put(k CacheKey, b []byte, pre bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	n := int64(len(b))
	if n == 0 || n > c.budget || c.items[k] != nil {
		return
	}
	if pre {
		if n > c.budget/4 {
			return
		}
		for c.used+n > c.budget || c.preUsed+n > c.budget/4 {
			if !c.evict(c.speculative) {
				return
			}
		}
		c.items[k] = c.speculative.PushBack(&item{k, b, true})
		c.preBlocks++
		c.preUsed += n
	} else {
		for c.used+n > c.budget {
			if !c.evict(c.speculative) && !c.evict(c.lru) {
				return
			}
		}
		c.items[k] = c.lru.PushBack(&item{k, b, false})
	}
	c.used += n
}
func (c *Cache) resize(n int64) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.budget = max64(n, 0)
	for c.used > c.budget || c.preUsed > c.budget/4 {
		if !c.evict(c.speculative) && !c.evict(c.lru) {
			break
		}
	}
}
func (c *Cache) clear() int64 {
	c.mu.Lock()
	defer c.mu.Unlock()
	n := c.used
	c.items = map[CacheKey]*list.Element{}
	c.lru.Init()
	c.speculative.Init()
	c.used = 0
	c.preUsed = 0
	return n
}
func (c *Cache) sizes() (int64, int64) { c.mu.Lock(); defer c.mu.Unlock(); return c.used, c.budget }
func (c *Cache) stats() map[string]any {
	c.mu.Lock()
	defer c.mu.Unlock()
	return map[string]any{"hits": c.hits, "misses": c.misses, "cache_bytes": c.used, "budget_bytes": c.budget, "prefetch_blocks": c.preBlocks, "prefetch_hits": c.preHits, "prefetch_cached_bytes": c.preUsed, "evictions": c.evictions}
}
func max64(a, b int64) int64 {
	if a > b {
		return a
	}
	return b
}

type Perf struct {
	Cache, Prefetch, Connections, Reserve int
	Adaptive, Guard                       bool
}

func performance(c Config) *Perf {
	return &Perf{c.Cache, c.Prefetch, c.Connections, c.Reserve, c.Adaptive, c.MemoryGuard}
}

// Account for memory already held by this cache, so the guard does not count it twice.
// A failed OS probe does not increase a pressure-reduced budget.
func guardedBudget(configured, used, current, total, available, reserve int64) int64 {
	reserve = min(reserve, total/4)
	target := min(configured, max64(0, used+available-reserve))
	if target > current {
		target = min(target, current+64*1048576)
	}
	return target
}

type Job struct {
	r     Row
	off   int64
	limit int64
	learned bool
}
type Server struct {
	stop                                    chan struct{}
	stopping                                bool
	stopOnce                                sync.Once
	cfg                                     Config
	perf                                    atomic.Pointer[Perf]
	perfMu                                  sync.Mutex
	memoryTotal, memoryAvailable            atomic.Int64
	memoryKnown                             atomic.Bool
	preDisk, successes, maxReadNS           atomic.Uint64
	cache                                   *Cache
	catMu                                   sync.RWMutex
	cat                                     Catalog
	scanMu                                  sync.Mutex
	jobs                                    chan Job
	learning *Learner
	activeReads atomic.Int64
	learnJobs chan Job
	shared *sharedReads
	mirror mirrorAdvisor
	mirrorRequests, mirrorHints atomic.Uint64
	learnPauseUntil atomic.Int64
	bytes, disk, requests, failures, readNS atomic.Uint64
	mu                                      sync.Mutex
	clients                                 map[net.Conn]string
	recent                                  []string
	last                                    string
	started                                 time.Time
}

func newServer(c Config) (*Server, error) {
	cat, e := scan(c)
	if e != nil {
		return nil, e
	}
	s := &Server{stop: make(chan struct{}), cfg: c, cache: newCache(int64(c.Cache) * 1048576), cat: cat, jobs: make(chan Job, 2), learnJobs: make(chan Job, 1), clients: map[net.Conn]string{}, started: time.Now()}
	s.perf.Store(performance(c))
	s.updateBudget(true)
	s.learning = newLearner(s)
	if s.learning != nil && s.learning.mode == "active" { s.shared = newSharedReads() }
	go s.worker()
	go func() {
		t := time.NewTicker(2 * time.Second)
		defer t.Stop()
		for {
			select {
			case <-s.stop:
				return
			case <-t.C:
				s.updateBudget(false)
			}
		}
	}()
	return s, nil
}
func (s *Server) event(t string) {
	log.Print(t)
	s.mu.Lock()
	defer s.mu.Unlock()
	s.recent = append(s.recent, time.Now().Format(time.RFC3339)+" "+t)
	if len(s.recent) > 100 {
		s.recent = append([]string(nil), s.recent[len(s.recent)-100:]...)
	}
}
func (s *Server) refresh() ([]byte, error) {
	s.scanMu.Lock()
	defer s.scanMu.Unlock()
	c, e := scan(s.cfg)
	if e != nil {
		return nil, e
	}
	s.catMu.Lock()
	s.cat = c
	s.catMu.Unlock()
	return c.Blob, nil
}
func (s *Server) lookup(path string) (Row, bool) {
	s.catMu.RLock()
	defer s.catMu.RUnlock()
	r, ok := s.cat.Rows[path]
	return r, ok
}
func openRow(r Row) (*os.File, error) {
	f, e := safeOpen(r.root, r.rel)
	if e != nil {
		return nil, e
	}
	st, e := f.Stat()
	if e == nil {
		var rev string
		rev, e = identity(f, st)
		if e == nil && (rev != r.Revision || st.Size() != r.Size) {
			e = changed
		}
	}
	if e != nil {
		f.Close()
		return nil, e
	}
	return f, nil
}
func verify(f *os.File, r Row) error {
	st, e := f.Stat()
	if e != nil {
		return e
	}
	rev, e := identity(f, st)
	if e != nil {
		return e
	}
	if rev != r.Revision {
		return changed
	}
	return nil
}
// Promote a joined demand read without counting a late prefetch as a ready RAM hit.
func (c *Cache) promoteJoined(k CacheKey) {
 c.mu.Lock()
 defer c.mu.Unlock()
 if e:=c.items[k];e!=nil {
  v:=e.Value.(*item)
  if v.pre { c.preUsed-=int64(len(v.b)); c.speculative.Remove(e); v.pre=false; c.items[k]=c.lru.PushBack(v) } else { c.lru.MoveToBack(e) }
 }
}
func (s *Server) blockRead(f *os.File, r Row, pos int64, demand bool) ([]byte, error) {
 k:=CacheKey{r.Revision,pos}
 if s.shared!=nil {
  return s.shared.readWithJoin(blockKey{r.Revision,pos}, demand,
   func()[]byte{return s.cache.get(k,demand)},
   func()([]byte,error){return s.loadBlock(f,r,pos,demand)},
   func(){s.cache.promoteJoined(k)})
 }
 if b:=s.cache.get(k,demand);b!=nil{return b,nil}
 return s.loadBlock(f,r,pos,demand)
}
// The actual disk read, revision validation, and cache admission are the legacy path.
func (s *Server) loadBlock(f *os.File,r Row,pos int64,demand bool)([]byte,error) {
 k:=CacheKey{r.Revision,pos}
 n := min(int64(block), r.Size-pos)
	if n <= 0 {
		return nil, invalid
	}
	b := make([]byte, n)
	got, e := f.ReadAt(b, pos)
	s.disk.Add(uint64(got))
	if !demand {
		s.preDisk.Add(uint64(got))
	}
	if got != len(b) {
		if e == nil {
			e = io.ErrUnexpectedEOF
		}
		return nil, e
	}
	if e = verify(f, r); e != nil {
		return nil, e
	}
	s.cache.put(k, b, !demand)
	return b, nil
}
func (s *Server) read(f *os.File, r Row, off uint64, n uint32) ([]byte, error) {
	if off > uint64(r.Size) {
		return nil, invalid
	}
	pos := int64(off)
	end := pos + min(int64(n), r.Size-pos)
	out := make([]byte, 0, end-pos)
	for pos < end {
		start := pos / block * block
		b, e := s.blockRead(f, r, start, true)
		if e != nil {
			return nil, e
		}
		k := min(end-pos, int64(len(b))-(pos-start))
		out = append(out, b[pos-start:pos-start+k]...)
		pos += k
	}
	return out, verify(f, r)
}
func (s *Server) updateBudget(explicit bool) {
	s.perfMu.Lock()
	defer s.perfMu.Unlock()
	s.updateBudgetLocked(explicit)
}
func (s *Server) updateBudgetLocked(explicit bool) {
	p := s.perf.Load()
	target := int64(p.Cache) * 1048576
	used, current := s.cache.sizes()
	total, available, ok := memoryInfo()
	s.memoryKnown.Store(ok)
	if ok {
		s.memoryTotal.Store(total)
		s.memoryAvailable.Store(available)
	}
	if p.Guard {
		if ok {
			if explicit {
				current = target
			}
			target = guardedBudget(target, used, current, total, available, int64(p.Reserve)*1048576)
		} else {
			target = min(target, current)
		}
	}
	if current != target || explicit {
		s.cache.resize(target)
	}
}
func (s *Server) applyPerformance(c Config) {
	s.perfMu.Lock()
	defer s.perfMu.Unlock()
	s.perf.Store(performance(c))
	s.updateBudgetLocked(true)
}
func (s *Server) prefetchLimit() int64 {
	_, budget := s.cache.sizes()
	return min(int64(s.perf.Load().Prefetch)*1048576, budget/4)
}
// Optional learned work must not occupy the original sequential queue.
func (s *Server) pauseLearn(d time.Duration) {
 if s.learning==nil || s.learning.mode!="active" {return}
 until:=time.Now().Add(d).UnixNano()
 for old:=s.learnPauseUntil.Load();old<until;old=s.learnPauseUntil.Load(){if s.learnPauseUntil.CompareAndSwap(old,until){break}}
}
func (s *Server) canLearnPrefetch() bool {
 return s.learning!=nil && s.learning.mode=="active" && s.activeReads.Load()==0 && len(s.jobs)==0 && time.Now().UnixNano()>=s.learnPauseUntil.Load() && s.prefetchLimit()>=block
}
func (s *Server) worker() {
	for {
		var j Job
		select {
		case <-s.stop: return
		case j = <-s.jobs:
		default:
			select {
			case <-s.stop: return
			case j = <-s.jobs:
			case j = <-s.learnJobs:
			}
		}
		if j.learned && !s.canLearnPrefetch() { continue }
		f, e := openRow(j.r)
		if e != nil {
			continue
		}
		start := j.off / block * block
		for p := start; p < min(j.r.Size, start+min(j.limit, s.prefetchLimit())); p += block {
			if j.learned && !s.canLearnPrefetch() { break }
			s.cache.mu.Lock()
			n := min(int64(block), j.r.Size-p)
			room := s.cache.used-s.cache.preUsed+n <= s.cache.budget && n <= s.cache.budget/4
			s.cache.mu.Unlock()
			if !room {
				break
			}
			if _, e = s.blockRead(f, j.r, p, false); e != nil {
				if j.learned { s.pauseLearn(2*time.Second) }
				break
			}
		}
		f.Close()
	}
}
func (s *Server) stats() map[string]any {
	m := s.cache.stats()
	m["network_server_version"] = version
	m["package_catalogue_v1"] = true
	m["package_read_v1"] = packageReadsEnabled()
	m["mirror_read_v1"] = true
	m["mirror_plan_v1"] = s.learning != nil && s.learning.mode == "active"
	m["mirror_active"] = s.learning != nil && s.learning.mode == "active"
	m["mirror_restored"] = s.mirror.restored.Load()
	m["mirror_requests"] = s.mirrorRequests.Load()
	m["mirror_hints"] = s.mirrorHints.Load()
	if s.learning != nil { m["learning"] = s.learning.stats(); m["learning_paused"] = time.Now().UnixNano()<s.learnPauseUntil.Load() } else { m["learning"] = map[string]any{"mode":"off"} }
	if s.shared != nil { m["shared_read_joins"] = s.shared.joined.Load(); m["shared_speculative_skips"] = s.shared.skipped.Load(); m["shared_late_prefetch"] = s.shared.late.Load(); m["shared_speculative_retries"] = s.shared.retried.Load() }
	m["prefetch_bytes"] = s.prefetchLimit()
	p := s.perf.Load()
	m["configured_cache_bytes"] = int64(p.Cache) * 1048576
	m["memory_guard"] = p.Guard
	m["memory_known"] = s.memoryKnown.Load()
	m["memory_total"] = s.memoryTotal.Load()
	m["memory_available"] = s.memoryAvailable.Load()
	m["memory_reserve_bytes"] = int64(p.Reserve) * 1048576
	m["prefetch_disk_bytes"] = s.preDisk.Load()
	m["successful_reads"] = s.successes.Load()
	m["max_read_ns"] = s.maxReadNS.Load()
	var ms runtime.MemStats
	runtime.ReadMemStats(&ms)
	m["go_heap_bytes"] = ms.HeapAlloc
	m["go_sys_bytes"] = ms.Sys
	m["network_bytes"] = s.bytes.Load()
	m["disk_bytes"] = s.disk.Load()
	m["requests"] = s.requests.Load()
	m["failures"] = s.failures.Load()
	m["read_ns"] = s.readNS.Load()
	s.catMu.RLock()
	m["files"] = len(s.cat.Rows)
	m["games"] = s.cat.Games
	s.catMu.RUnlock()
	s.mu.Lock()
	m["connections"] = len(s.clients)
	peers := map[string]int{}
	for _, ip := range s.clients {
		peers[ip]++
	}
	m["clients"] = peers
	m["last_pak"] = s.last
	m["log"] = append([]string{}, s.recent...)
	s.mu.Unlock()
	m["uptime_seconds"] = int64(time.Since(s.started).Seconds())
	return m
}
func status(e error) uint32 {
	switch {
	case e == nil:
		return 0
	case errors.Is(e, fs.ErrNotExist):
		return 2
	case errors.Is(e, invalid):
		return 3
	case errors.Is(e, overflow):
		return 4
	default:
		return 5
	}
}
func writeAll(w io.Writer, b []byte) error {
	for len(b) > 0 {
		n, e := w.Write(b)
		if e != nil {
			return e
		}
		if n == 0 {
			return io.ErrShortWrite
		}
		b = b[n:]
	}
	return nil
}
func (s *Server) serve(l net.Listener) {
	for {
		c, e := l.Accept()
		if e != nil {
			return
		}
		ip, _, _ := net.SplitHostPort(c.RemoteAddr().String())
		allowed := false
		for _, a := range s.cfg.Allowed {
			if net.ParseIP(ip).Equal(net.ParseIP(a)) {
				allowed = true
				break
			}
		}
		s.mu.Lock()
		if s.stopping || !allowed || len(s.clients) >= s.perf.Load().Connections {
			s.mu.Unlock()
			c.Close()
			continue
		}
		s.clients[c] = ip
		s.mu.Unlock()
		go s.handle(c, ip)
	}
}
func (s *Server) handle(c net.Conn, ip string) {
	defer func() { c.Close(); s.mu.Lock(); delete(s.clients, c); s.mu.Unlock() }()
	if t, ok := c.(*net.TCPConn); ok {
		t.SetNoDelay(true)
	}
	var prev string
	var next uint64
	seq := 0
	var previousLearn LearnKey
	var previousTime time.Time
	h := make([]byte, 28)
	for {
		c.SetDeadline(time.Now().Add(30 * time.Second))
		if _, e := io.ReadFull(c, h); e != nil {
			return
		}
		if string(h[:4]) != "BNP2" {
			return
		}
		op := binary.BigEndian.Uint32(h[4:])
		mirrorRead := op == mirrorReadOp
		if mirrorRead {
			op = 3 // Same validated, read-only path as legacy clients.
		}
		id := binary.BigEndian.Uint32(h[8:])
		off := binary.BigEndian.Uint64(h[12:])
		np := binary.BigEndian.Uint32(h[20:])
		n := binary.BigEndian.Uint32(h[24:])
		if np > 4096 || n > max {
			return
		}
		p := make([]byte, np)
		if _, e := io.ReadFull(c, p); e != nil {
			return
		}
		path := string(p)
		var b []byte
		var v uint64
		var e error
		var hint bool
		var mirrorLength uint32
		if op == telemetryOp || op == ssdPlanOp {
			path = "" // Binary metadata, not a path: keep it out of logs.
		}
		switch {
		case op == telemetryOp && np > 0 && n == 0 && off == 0:
			e = s.telemetry(p)
		case op == ssdPlanOp && np > 0 && n == 0 && off == 0:
			b, e = s.ssdPlan(p)
		case op == 1 && np == 0 && n == 0:
			b, e = s.refresh()
		case op == 8 && np == 64 && n > 0:
			b, v, e = s.packageRange(path, off, n)
		case op == 7 && np == 0 && n == 0 && off == 0:
			s.catMu.RLock()
			b = s.cat.Packages
			s.catMu.RUnlock()
			if len(b)==0 { e=invalid }
		case op == mirrorPlanOp && np > 0 && n == 0 && off == 0:
			b, e = s.mirrorPlan(path)
		case op == 4 && np == 0 && n == 0:
			b, e = json.Marshal(s.stats())
		case (op == 2 || op == 3) && np > 0 && (op == 3 || n == 0):
			if !validRel(path) {
				e = invalid
				break
			}
			r, ok := s.lookup(path)
			if !ok {
				e = fs.ErrNotExist
				break
			}
			f, er := openRow(r)
			if er != nil {
				e = er
				break
			}
			v = uint64(r.Size)
			if op == 3 {
				start := time.Now()
				s.activeReads.Add(1)
				b, e = s.read(f, r, off, n)
				s.activeReads.Add(-1)
				elapsed := uint64(time.Since(start))
				if e != nil { s.pauseLearn(2*time.Second) } else if elapsed >= uint64(25*time.Millisecond) { s.pauseLearn(250*time.Millisecond) }
				s.readNS.Add(elapsed)
				for old := s.maxReadNS.Load(); elapsed > old && !s.maxReadNS.CompareAndSwap(old, elapsed); old = s.maxReadNS.Load() {
				}
				s.requests.Add(1)
				if e == nil {
					s.successes.Add(1)
					if mirrorRead {
						s.mirrorRequests.Add(1)
						if s.learning != nil && r.Suffix == ".pak" && n > 0 && n <= block && len(b) == int(n) && v < mirrorHintBit {
							mirrorLength = n
							if s.learning.mode == "active" {
								hint = s.mirror.observe(r.Revision, off, n, true)
							}
						}
					}
					if prev == r.Revision && next == off {
						seq++
					} else {
						seq = 0
					}
					prev = r.Revision
					next = off + uint64(len(b))
					if strings.HasSuffix(strings.ToLower(path), ".pak") {
						s.mu.Lock()
						s.last = path
						s.mu.Unlock()
					}
					lim := s.prefetchLimit()
					if s.perf.Load().Adaptive {
						if seq == 1 {
							lim = min(lim, 2*block)
						} else if seq == 2 {
							lim = min(lim, 8*block)
						}
					}
					if s.learning != nil && len(b) > 0 && r.Suffix == ".pak" {
						k := LearnKey{r.Path, r.Revision, int64(off)/block*block}
						s.learning.observe(LearnEvent{row:r, key:k, prev:previousLearn, at:time.Now(), previousAt:previousTime, latency:elapsed, mirrorOffset:off, mirrorLength:mirrorLength})
						previousLearn, previousTime = k, time.Now()
					}
					if seq >= 1 && len(b) > 0 && next < v && lim >= block {
						select {
						case s.jobs <- Job{r: r, off: int64(next), limit: lim}:
						default:
						}
					}
				}
			}
			f.Close()
		default:
			e = invalid
		}
		if e != nil {
			if op == 3 && s.learning != nil { if r, ok := s.lookup(path); ok && r.Suffix == ".pak" { s.learning.observe(LearnEvent{row:r, failed:true, at:time.Now()}) }; previousLearn = LearnKey{} }
			s.failures.Add(1)
			v = 0
			b = nil
			s.event(fmt.Sprintf("%s op=%d status=%d %s: %v", ip, op, status(e), path, e))
		}
		if len(b) > max {
			return
		}
		var res [24]byte
		copy(res[:4], "BNP2")
		binary.BigEndian.PutUint32(res[4:], status(e))
		binary.BigEndian.PutUint32(res[8:], id)
		if e == nil && hint {
			v |= mirrorHintBit
			s.mirrorHints.Add(1)
		}
		binary.BigEndian.PutUint64(res[12:], v)
		binary.BigEndian.PutUint32(res[20:], uint32(len(b)))
		c.SetWriteDeadline(time.Now().Add(30 * time.Second))
		if writeAll(c, res[:]) != nil || writeAll(c, b) != nil {
			return
		}
		if op == 3 && e == nil {
			s.bytes.Add(uint64(len(b)))
		}
	}
}

//go:embed ui.html
var page string

func cliMain() {
	conf := flag.String("config", "monkey-server.json", "config file")
	ui := flag.Int("ui-port", 18774, "local dashboard port")
	root := flag.String("root", "", "initialize single root (legacy unprefixed catalog)")
	bind := flag.String("bind", "", "initialize bind IPv4")
	port := flag.Int("port", 0, "override BNP2 port and persist")
	allow := flag.String("allow", "", "initialize allowed IPv4s, comma separated")
	open := flag.Bool("open", false, "open dashboard in browser")
	noUI := flag.Bool("no-ui", false, "disable HTTP management listener entirely")
	flag.Parse()
	c := defaults()
	if b, e := os.ReadFile(*conf); e == nil {
		if e = json.Unmarshal(b, &c); e != nil {
			log.Fatal(e)
		}
	} else if !errors.Is(e, fs.ErrNotExist) {
		log.Fatal(e)
	}
	if *root != "" {
		c.Roots = []Root{{*root, ""}}
	}
	if *bind != "" {
		c.Bind = *bind
	}
	if *port != 0 {
		c.Port = *port
	}
	if *allow != "" {
		c.Allowed = strings.Split(*allow, ",")
	}
	if e := validate(&c); e != nil {
		log.Fatal(e)
	}
	s, e := newServer(c)
	if e != nil {
		log.Fatal(e)
	}
	l, e := net.Listen("tcp4", fmt.Sprintf("%s:%d", c.Bind, c.Port))
	if e != nil {
		log.Fatal(e)
	}
	defer l.Close()
	if *noUI {
		if e := saveConfig(*conf, c); e != nil {
			log.Fatal(e)
		}
		go s.serve(l)
		s.event(fmt.Sprintf("Monkey Network Server %s: BNP2 %s; no HTTP dashboard", version, l.Addr()))
		sig := make(chan os.Signal, 1)
		signal.Notify(sig, os.Interrupt, terminateSignal())
		<-sig
		l.Close()
		s.mu.Lock()
		s.stopping = true
		for conn := range s.clients {
			conn.Close()
		}
		s.mu.Unlock()
		s.stopOnce.Do(func() { close(s.stop) })
		if s.learning != nil { <-s.learning.done }
		return
	}
	ul, e := net.Listen("tcp4", fmt.Sprintf("127.0.0.1:%d", *ui))
	if e != nil {
		log.Fatal(e)
	}
	defer ul.Close()
	if e := saveConfig(*conf, c); e != nil {
		log.Fatal(e)
	}
	url := "http://" + ul.Addr().String() + "/"
	var secret [24]byte
	if _, e = rand.Read(secret[:]); e != nil {
		log.Fatal(e)
	}
	token := hex.EncodeToString(secret[:])
	mux := http.NewServeMux()
	var cfgMu sync.Mutex
	pending := c
	restart := false
	reply := func(w http.ResponseWriter, x any) {
		w.Header().Set("Content-Type", "application/json")
		json.NewEncoder(w).Encode(x)
	}
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/" || r.Method != "GET" {
			http.NotFound(w, r)
			return
		}
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		fmt.Fprint(w, strings.ReplaceAll(page, "__TOKEN__", token))
	})
	mux.HandleFunc("/api/state", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "GET" {
			http.Error(w, "method", 405)
			return
		}
		cfgMu.Lock()
		defer cfgMu.Unlock()
		reply(w, map[string]any{"version": version, "running": c, "settings": pending, "restart_required": restart, "stats": s.stats()})
	})
	mux.HandleFunc("/api/settings", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "POST" || r.Header.Get("X-Monkey-Token") != token {
			http.Error(w, "forbidden", 403)
			return
		}
		n := defaults()
		d := json.NewDecoder(http.MaxBytesReader(w, r.Body, 65536))
		d.DisallowUnknownFields()
		if e := d.Decode(&n); e != nil {
			http.Error(w, e.Error(), 400)
			return
		}
		if e := validate(&n); e != nil {
			http.Error(w, e.Error(), 400)
			return
		}
		cfgMu.Lock()
		defer cfgMu.Unlock()
		// Validate the full pending export without changing active paths.
		if !reflect.DeepEqual(n.Roots, c.Roots) || n.Depth != c.Depth {
			if _, e := scan(n); e != nil {
				http.Error(w, e.Error(), 400)
				return
			}
		}
		if e := saveConfig(*conf, n); e != nil {
			http.Error(w, e.Error(), 500)
			return
		}
		pending = n
		s.applyPerformance(n)
		c.Cache = n.Cache
		c.Prefetch = n.Prefetch
		c.Adaptive = n.Adaptive
		c.Connections = n.Connections
		c.MemoryGuard = n.MemoryGuard
		c.Reserve = n.Reserve
		restart = !reflect.DeepEqual(c, n)
		reply(w, map[string]bool{"saved": true, "restart_required": restart, "performance_applied": true})
	})
	mux.HandleFunc("/api/clear-cache", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "POST" || r.Header.Get("X-Monkey-Token") != token {
			http.Error(w, "forbidden", 403)
			return
		}
		n := s.cache.clear()
		s.event(fmt.Sprintf("RAM cache cleared: %d bytes", n))
		reply(w, map[string]any{"cleared_bytes": n})
	})
	mux.HandleFunc("/api/folders", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "GET" || r.Header.Get("X-Monkey-Token") != token {
			http.Error(w, "forbidden", 403)
			return
		}
		p := r.URL.Query().Get("path")
		dirs := []string{}
		parent := ""
		if p == "" {
			dirs = driveRoots()
		} else {
			if !filepath.IsAbs(p) {
				http.Error(w, "absolute directory required", 400)
				return
			}
			p = filepath.Clean(p)
			if e := checkRoot(p); e != nil {
				http.Error(w, e.Error(), 400)
				return
			}
			entries, e := os.ReadDir(p)
			if e != nil {
				http.Error(w, e.Error(), 400)
				return
			}
			for _, entry := range entries {
				if entry.IsDir() && !unsafeEntry(entry) && !strings.HasPrefix(entry.Name(), ".") {
					dirs = append(dirs, filepath.Join(p, entry.Name()))
					if len(dirs) >= 2000 {
						break
					}
				}
			}
			if q := filepath.Dir(p); q != p {
				parent = q
			}
		}
		reply(w, map[string]any{"path": p, "parent": parent, "dirs": dirs})
	})
	mux.HandleFunc("/api/scan", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "POST" || r.Header.Get("X-Monkey-Token") != token {
			http.Error(w, "forbidden", 403)
			return
		}
		if _, e := s.refresh(); e != nil {
			http.Error(w, e.Error(), 500)
			return
		}
		reply(w, s.stats())
	})
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Host != ul.Addr().String() && r.Host != fmt.Sprintf("localhost:%d", *ui) {
			http.Error(w, "local dashboard only", 403)
			return
		}
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("X-Content-Type-Options", "nosniff")
		w.Header().Set("X-Frame-Options", "DENY")
		mux.ServeHTTP(w, r)
	})
	hs := &http.Server{Handler: handler, ReadHeaderTimeout: 5 * time.Second, ReadTimeout: 20 * time.Second, WriteTimeout: 90 * time.Second}
	go hs.Serve(ul)
	go s.serve(l)
	s.event(fmt.Sprintf("Monkey Network Server %s: BNP2 %s; dashboard %s", version, l.Addr(), url))
	if *open {
		openBrowser(url)
	}
	sig := make(chan os.Signal, 1)
	signal.Notify(sig, os.Interrupt, terminateSignal())
	<-sig
	s.event("Stopping server")
	l.Close()
	s.mu.Lock()
	for conn := range s.clients {
		conn.Close()
	}
	s.mu.Unlock()
	hs.Close()
	s.stopOnce.Do(func(){ close(s.stop) })
	if s.learning != nil { <-s.learning.done }
}
