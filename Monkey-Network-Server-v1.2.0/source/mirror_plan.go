// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"encoding/json"
	"sort"
	"strings"
	"time"
)

// A client can request a short list for one catalogued archive index.
// The learner owns all profile access. No game bytes are read here.
const mirrorPlanOp = 6
const maxPlan = 64

type planQuery struct {
	index Row
	reply chan []planRange
}
type planRange struct {
	Name   string `json:"file"`
	Offset uint64 `json:"offset"`
	Length uint32 `json:"length"`
	hits   uint8
}

func (s *Server) mirrorPlan(path string) ([]byte, error) {
	if !validRel(path) || s.learning == nil || s.learning.mode != "active" {
		return nil, invalid
	}
	row, ok := s.lookup(path)
	if !ok || !isArchiveIndex(path) {
		return nil, invalid
	}
	f, err := openRow(row)
	if err != nil {
		return nil, err
	}
	f.Close()
	q := planQuery{row, make(chan []planRange, 1)}
	select {
	case s.learning.plans <- q:
	default:
		return []byte("[]"), nil
	}
	timer := time.NewTimer(500 * time.Millisecond)
	defer timer.Stop()
	select {
	case ranges := <-q.reply:
		if len(ranges) > 0 {
			return json.Marshal(ranges)
		}
	case <-timer.C:
	case <-s.stop:
	}
	return []byte("[]"), nil
}
func isArchiveIndex(path string) bool {
	name := path[strings.LastIndexByte(path, '/')+1:]
	return name == "ampr_zstd.index" || name == "ampr_assets.index"
}
func (l *Learner) plan(index Row) []planRange {
	id, prefix := l.group(index)
	if id == "" {
		return nil
	}
	now := time.Now()
	p := l.profile(id, now)
	if now.Before(p.disabledUntil) {
		return nil
	}
	out := make([]planRange, 0, maxPlan)
	// Retain a bounded top list, most frequent first. Never send absolute paths.
	for _, r := range p.records {
		if len(r.Mirror) == 0 || !strings.HasPrefix(r.Key.Path, prefix) {
			continue
		}
		row, ok := l.server.lookup(r.Key.Path)
		if !ok || row.Suffix != ".pak" || row.Revision != r.Key.Revision || row.Size <= 0 {
			continue
		}
		group, _ := l.group(row)
		if group != id {
			continue
		}
		name := strings.TrimPrefix(row.Path, prefix)
		if !validRel(name) {
			continue
		}
		for _, span := range r.Mirror {
			if span.Count < 2 || span.Offset >= uint64(row.Size) || uint64(span.Length) > uint64(row.Size)-span.Offset {
				continue
			}
			item := planRange{name, span.Offset, span.Length, span.Count}
			i := sort.Search(len(out), func(i int) bool {
				a := out[i]
				if a.hits != item.hits {
					return a.hits < item.hits
				}
				if a.Name != item.Name {
					return a.Name > item.Name
				}
				if a.Offset != item.Offset {
					return a.Offset > item.Offset
				}
				return a.Length > item.Length
			})
			if i >= maxPlan {
				continue
			}
			if len(out) < maxPlan {
				out = append(out, planRange{})
			}
			copy(out[i+1:], out[i:])
			out[i] = item
		}
	}
	return out
}
