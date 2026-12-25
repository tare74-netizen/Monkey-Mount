// SPDX-License-Identifier: GPL-3.0-or-later
package main

import (
	"testing"
	"time"
)

func TestPlanUsesRepeatedRangesFromCurrentRevision(t *testing.T) {
	index := Row{Path: "Game/ampr_zstd.index"}
	data := Row{Path: "Game/data.pak", Revision: "r", Suffix: ".pak", Size: 4096}
	s := &Server{cat: Catalog{Rows: map[string]Row{index.Path: index, data.Path: data}}}
	l := &Learner{server: s, mode: "active", profiles: make(map[string]*learnProfile), dir: t.TempDir()}
	observe := func(off uint64) {
		l.process(LearnEvent{row: data, key: LearnKey{data.Path, data.Revision, 0}, at: time.Now(), mirrorOffset: off, mirrorLength: 4})
	}
	observe(64)
	if len(l.plan(index)) != 0 {
		t.Fatal("cold range returned")
	}
	observe(64)
	for i := 0; i < 3; i++ {
		observe(128)
	}
	got := l.plan(index)
	if len(got) != 2 || got[0].Name != "data.pak" || got[0].Offset != 128 || got[1].Offset != 64 {
		t.Fatalf("bad plan: %+v", got)
	}
	data.Revision = "changed"
	s.cat.Rows[data.Path] = data
	if len(l.plan(index)) != 0 {
		t.Fatal("stale revision admitted")
	}
}
