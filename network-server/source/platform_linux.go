// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
)

func rootFD(root string) (int, error) {
	fd, e := syscall.Open("/", syscall.O_RDONLY|syscall.O_DIRECTORY|syscall.O_CLOEXEC, 0)
	if e != nil {
		return -1, e
	}
	for _, p := range strings.Split(strings.TrimPrefix(filepath.Clean(root), "/"), "/") {
		if p == "" {
			continue
		}
		n, e := syscall.Openat(fd, p, syscall.O_RDONLY|syscall.O_DIRECTORY|syscall.O_NOFOLLOW|syscall.O_CLOEXEC, 0)
		syscall.Close(fd)
		if e != nil {
			return -1, e
		}
		fd = n
	}
	return fd, nil
}
func checkRoot(r string) error {
	fd, e := rootFD(r)
	if e == nil {
		syscall.Close(fd)
	}
	return e
}
func unsafeEntry(d fs.DirEntry) bool { return d.Type()&os.ModeSymlink != 0 }
func safeOpen(root, rel string) (*os.File, error) {
	if !validRel(rel) {
		return nil, invalid
	}
	fd, e := rootFD(root)
	if e != nil {
		return nil, e
	}
	parts := strings.Split(rel, "/")
	for i, p := range parts {
		flags := syscall.O_RDONLY | syscall.O_NOFOLLOW | syscall.O_NONBLOCK | syscall.O_CLOEXEC
		if i < len(parts)-1 {
			flags |= syscall.O_DIRECTORY
		}
		n, e := syscall.Openat(fd, p, flags, 0)
		syscall.Close(fd)
		if e != nil {
			return nil, e
		}
		fd = n
	}
	f := os.NewFile(uintptr(fd), rel)
	st, e := f.Stat()
	if e != nil || !st.Mode().IsRegular() {
		f.Close()
		if e == nil {
			e = invalid
		}
		return nil, e
	}
	return f, nil
}
func identity(f *os.File, st os.FileInfo) (string, error) {
	x, ok := st.Sys().(*syscall.Stat_t)
	if !ok {
		return "", invalid
	}
	return fmt.Sprintf("%d: %d: %d: %d: %d", x.Dev, x.Ino, st.Size(), x.Mtim.Sec*1e9+x.Mtim.Nsec, x.Ctim.Sec*1e9+x.Ctim.Nsec), nil
}
func replaceFile(src, dst string) error { return os.Rename(src, dst) }
func openBrowser(url string)            { exec.Command("xdg-open", url).Start() }
func terminateSignal() os.Signal        { return syscall.SIGTERM }

func driveRoots() []string { return []string{"/"} }

// MemAvailable includes reclaimable kernel page cache; cgroup limits are
// considered where the process's v2 memory controller is accessible.
func memoryInfo() (total, available int64, ok bool) {
	b, e := os.ReadFile("/proc/meminfo")
	if e != nil {
		return 0, 0, false
	}
	for _, l := range strings.Split(string(b), "\n") {
		var n int64
		if strings.HasPrefix(l, "MemTotal:") {
			fmt.Sscanf(l, "MemTotal: %d", &n)
			total = n * 1024
		}
		if strings.HasPrefix(l, "MemAvailable:") {
			fmt.Sscanf(l, "MemAvailable: %d", &n)
			available = n * 1024
			ok = true
		}
	}
	if total <= 0 || !ok {
		return 0, 0, false
	}
	cg, _ := os.ReadFile("/proc/self/cgroup")
	for _, l := range strings.Split(string(cg), "\n") {
		if !strings.HasPrefix(l, "0::/") {
			continue
		}
		p := filepath.Join("/sys/fs/cgroup", strings.TrimPrefix(l, "0::/"))
		for {
			lim, _ := os.ReadFile(filepath.Join(p, "memory.max"))
			cur, _ := os.ReadFile(filepath.Join(p, "memory.current"))
			var a, b int64
			if _, e := fmt.Sscan(string(lim), &a); e == nil && a > 0 {
				if _, e = fmt.Sscan(string(cur), &b); e == nil {
					total = min(total, a)
					available = min(available, max64(0, a-b))
				}
			}
			if p == "/sys/fs/cgroup" || !strings.HasPrefix(p, "/sys/fs/cgroup/") {
				break
			}
			p = filepath.Dir(p)
		}
	}
	return total, available, true
}
