// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"crypto/sha256"
	"encoding/hex"
	"os"
)

// Only rows from an explicitly enabled catalogue can be read. The opaque
// reference pins a filesystem revision. It is not a content signature.
func packageReadsEnabled() bool { return os.Getenv("MONKEY_PACKAGE_READ") == "1" }

func (v *packageInfo) admit(root, rel string, f *os.File, info os.FileInfo) {
	if !packageReadsEnabled() || v.Title == "" {
		return
	}
	revision, err := identity(f, info)
	if err != nil {
		return
	}
	digest := sha256.Sum256([]byte(root + "\x00" + v.Path + "\x00" + revision))
	v.Transfer = hex.EncodeToString(digest[:])
	v.row = Row{Path: v.Path, Size: v.Size, Revision: revision, root: root, rel: rel}
}

func (l *packageList) transfers() map[string]Row {
	rows := make(map[string]Row)
	for _, v := range l.Items {
		if v.Transfer != "" {
			rows[v.Transfer] = v.row
		}
	}
	return rows
}

func (s *Server) packageRange(key string, off uint64, n uint32) ([]byte, uint64, error) {
	if !packageReadsEnabled() || len(key) != 64 || n == 0 || n > max {
		return nil, 0, invalid
	}
	s.catMu.RLock()
	r, ok := s.cat.transfers[key]
	s.catMu.RUnlock()
	if !ok || r.Size <= 0 || off >= uint64(r.Size) || uint64(n) > uint64(r.Size)-off {
		return nil, 0, invalid
	}
	f, err := openRow(r)
	if err != nil {
		return nil, 0, err
	}
	defer f.Close()
	b := make([]byte, n)
	if _, err = f.ReadAt(b, int64(off)); err != nil {
		return nil, 0, err
	}
	if err = verify(f, r); err != nil {
		return nil, 0, err
	}
	return b, uint64(r.Size), nil
}
