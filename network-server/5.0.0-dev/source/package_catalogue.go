// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"encoding/binary"
	"encoding/json"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"strings"
)

// Metadata only. Standalone packages never enter the legacy file lookup table.
type packageInfo struct {
	Transfer string `json:"transfer,omitempty"`
	row      Row
	Path     string `json:"path"`
	Size     int64  `json:"size"`
	Header   string `json:"header"`
	Title    string `json:"title_id,omitempty"`
}
type packageList struct {
	Items     []packageInfo `json:"items"`
	Truncated bool          `json:"truncated"`
	Skipped   int           `json:"skipped"`
}

var packageID = regexp.MustCompile(`^[A-Za-z0-9_]*-((?:PPSA|CUSA)[0-9]{5})(?:[_-][A-Za-z0-9_-]*)?$`)

// Match the bounded CNT/FIH reads in Monkey Mount 5 package_metadata.rs.
// LIH is recognized without guessing an identity from the file name.
func (v *packageInfo) inspect(f *os.File) {
	var magic [4]byte
	if _, err := f.ReadAt(magic[:], 0); err != nil {
		return
	}
	var off uint64
	switch string(magic[:]) {
	case "\x7fLIH":
		v.Header = "LIH"
		return
	case "\x7fFIH":
		var b [8]byte
		if _, err := f.ReadAt(b[:], 0x58); err != nil {
			return
		}
		off = binary.LittleEndian.Uint64(b[:])
		if off < 0x60 {
			return
		}
	case "\x7fCNT":
	default:
		return
	}
	var buf [100]byte
	if v.Size < 100 || off > uint64(v.Size-100) {
		return
	}
	if _, err := f.ReadAt(buf[:], int64(off)); err != nil || string(buf[:4]) != "\x7fCNT" {
		return
	}
	v.Header = string(magic[1:])
	content, _, _ := strings.Cut(string(buf[64:]), "\x00")
	if m := packageID.FindStringSubmatch(content); m != nil {
		v.Title = m[1]
	}
}
func (l *packageList) consider(root Root, p string, d fs.DirEntry, aliases map[string]bool) {
	ext := strings.ToLower(filepath.Ext(d.Name()))
	if (ext != ".pkg" && ext != ".fpkg") || skip(d.Name()) || unsafeEntry(d) || !d.Type().IsRegular() {
		return
	}
	if len(l.Items)+l.Skipped >= 4096 {
		l.Truncated = true
		return
	}
	rel, err := filepath.Rel(root.Path, p)
	if err != nil {
		return
	}
	rel = filepath.ToSlash(rel)
	key := rel
	if root.Alias != "" {
		key = root.Alias + "/" + rel
	} else if aliases[strings.ToLower(strings.SplitN(rel, "/", 2)[0])] {
		l.Skipped++
		return
	}
	if !validRel(key) || len(key) > 4096 {
		l.Skipped++
		return
	}
	f, err := safeOpen(root.Path, rel)
	if err != nil {
		l.Skipped++
		return
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() {
		l.Skipped++
		return
	}
	v := packageInfo{Path: key, Size: info.Size(), Header: "unknown"}
	v.inspect(f)
	v.admit(root.Path, rel, f, info)
	l.Items = append(l.Items, v)
}
func (l *packageList) encode() []byte {
	// Keep package overflow independent of ordinary archive discovery.
	for {
		b, err := json.Marshal(l)
		if err != nil {
			return nil
		}
		if len(b) <= max {
			return b
		}
		l.Items = l.Items[:len(l.Items)/2]
		l.Truncated = true
	}
}
