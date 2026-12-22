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
	"unsafe"
)

var kernel = syscall.NewLazyDLL("kernel32.dll")
var finalName = kernel.NewProc("GetFinalPathNameByHandleW")
var moveFile = kernel.NewProc("MoveFileExW")

func reparse(p string) bool {
	q, e := syscall.UTF16PtrFromString(p)
	if e != nil {
		return true
	}
	a, e := syscall.GetFileAttributes(q)
	return e != nil || a&syscall.FILE_ATTRIBUTE_REPARSE_POINT != 0
}
func checkRoot(r string) error {
	if strings.HasPrefix(r, `\\`) {
		return fmt.Errorf("UNC shares not supported in v1; use local drive")
	}
	for p := r; ; p = filepath.Dir(p) {
		if reparse(p) {
			return fmt.Errorf("reparse point or inaccessible path: %s", p)
		}
		st, e := os.Stat(p)
		if e != nil {
			return e
		}
		if !st.IsDir() {
			return invalid
		}
		if filepath.Dir(p) == p {
			break
		}
	}
	return nil
}
func unsafeEntry(d fs.DirEntry) bool {
	if d.Type()&os.ModeSymlink != 0 {
		return true
	}
	st, e := d.Info()
	if e != nil {
		return true
	}
	a, ok := st.Sys().(*syscall.Win32FileAttributeData)
	return !ok || a.FileAttributes&syscall.FILE_ATTRIBUTE_REPARSE_POINT != 0
}
func safeOpen(root, rel string) (*os.File, error) {
	if !validRel(rel) {
		return nil, invalid
	}
	if e := checkRoot(root); e != nil {
		return nil, e
	}
	p := root
	for _, part := range strings.Split(rel, "/") {
		p = filepath.Join(p, part)
		if reparse(p) {
			return nil, fmt.Errorf("reparse point or inaccessible file")
		}
	}
	f, e := os.Open(p)
	if e != nil {
		return nil, e
	}
	st, e := f.Stat()
	if e != nil || !st.Mode().IsRegular() {
		f.Close()
		return nil, invalid
	}
	var buf [32768]uint16
	n, _, er := finalName.Call(f.Fd(), uintptr(unsafe.Pointer(&buf[0])), uintptr(len(buf)), 0)
	if n == 0 || n >= uintptr(len(buf)) {
		f.Close()
		return nil, fmt.Errorf("verify handle: %v", er)
	}
	got := strings.TrimPrefix(syscall.UTF16ToString(buf[:n]), `\\?\`)
	if !strings.EqualFold(filepath.Clean(got), filepath.Clean(p)) {
		f.Close()
		return nil, fmt.Errorf("resolved path differs from export path")
	}
	return f, nil
}
func identity(f *os.File, st os.FileInfo) (string, error) {
	var i syscall.ByHandleFileInformation
	if e := syscall.GetFileInformationByHandle(syscall.Handle(f.Fd()), &i); e != nil {
		return "", e
	}
	return fmt.Sprintf("win:%d:%d:%d:%d:%d", i.VolumeSerialNumber, uint64(i.FileIndexHigh)<<32|uint64(i.FileIndexLow), st.Size(), st.ModTime().UnixNano(), i.CreationTime.Nanoseconds()), nil
}
func replaceFile(src, dst string) error {
	a, e := syscall.UTF16PtrFromString(src)
	if e != nil {
		return e
	}
	b, e := syscall.UTF16PtrFromString(dst)
	if e != nil {
		return e
	}
	r, _, e := moveFile.Call(uintptr(unsafe.Pointer(a)), uintptr(unsafe.Pointer(b)), 1|8)
	if r == 0 {
		return e
	}
	return nil
}
func openBrowser(url string) {
	exec.Command("rundll32.exe", "url.dll,FileProtocolHandler", url).Start()
}
func terminateSignal() os.Signal { return os.Interrupt }

func driveRoots() []string {
	out := []string{}
	for c := 'A'; c <= 'Z'; c++ {
		p := fmt.Sprintf("%c:\\", c)
		if st, e := os.Stat(p); e == nil && st.IsDir() {
			out = append(out, p)
		}
	}
	return out
}

func memoryInfo() (int64, int64, bool) {
	type memoryStatus struct {
		Length, Load                                                                         uint32
		Total, Available, TotalPage, AvailablePage, TotalVirtual, AvailableVirtual, Extended uint64
	}
	var m memoryStatus
	m.Length = uint32(unsafe.Sizeof(m))
	r, _, _ := kernel.NewProc("GlobalMemoryStatusEx").Call(uintptr(unsafe.Pointer(&m)))
	return int64(m.Total), int64(m.Available), r != 0 && m.Total > 0
}
