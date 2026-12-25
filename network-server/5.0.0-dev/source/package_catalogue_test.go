package main

import (
	"encoding/binary"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

func TestStandalonePackages(t *testing.T) {
	root := t.TempDir()
	c := defaults()
	c.Roots = []Root{{root, "USB"}}
	c.Depth = 1
	cnt := make([]byte, 100)
	copy(cnt, "\x7fCNT")
	copy(cnt[64:], "UP0001-PPSA12345_00-TEST")
	full := make([]byte, 96)
	copy(full, "\x7fFIH")
	binary.LittleEndian.PutUint64(full[88:], 96)
	for path, data := range map[string][]byte{"file.FPKG": cnt, "A/game.pkg": append(full, cnt...), "A/bad.pkg": full, "A/deep/skip.pkg": cnt, ".hidden.pkg": cnt, "saves/skip.pkg": cnt} {
		p := filepath.Join(root, path)
		if err := os.MkdirAll(filepath.Dir(p), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.Symlink(filepath.Join(root, "file.FPKG"), filepath.Join(root, "alias.pkg")); err != nil {
		t.Log(err)
	}
	cat, err := scan(c)
	if err != nil {
		t.Fatal(err)
	}
	if len(cat.Rows) != 0 || string(cat.Blob) != "[]" || cat.Games != 0 {
		t.Fatal("package leaked into legacy catalogue")
	}
	var list packageList
	if err = json.Unmarshal(cat.Packages, &list); err != nil {
		t.Fatal(err)
	}
	if len(list.Items) != 3 {
		t.Fatalf("%+v", list)
	}
	want := map[string]string{"USB/file.FPKG": "CNT", "USB/A/game.pkg": "FIH", "USB/A/bad.pkg": "unknown"}
	for _, v := range list.Items {
		if want[v.Path] != v.Header || (v.Header != "unknown" && v.Title != "PPSA12345") || (v.Header == "unknown" && v.Title != "") {
			t.Fatalf("%+v", v)
		}
	}
}

func TestPackageTransfersOptIn(t *testing.T) {
	root := t.TempDir()
	path := filepath.Join(root, "Game.FPKG")
	data := make([]byte, 128)
	copy(data, "\x7fCNT")
	copy(data[64:], "UP0001-PPSA12345_00-TEST")
	if err := os.WriteFile(path, data, 0600); err != nil {
		t.Fatal(err)
	}
	c := defaults()
	c.Roots = []Root{{root, ""}}
	t.Setenv("MONKEY_PACKAGE_READ", "0")
	cat, err := scan(c)
	if err != nil || len(cat.transfers) != 0 {
		t.Fatal("unexpected package access", err)
	}
	t.Setenv("MONKEY_PACKAGE_READ", "1")
	cat, err = scan(c)
	if err != nil || len(cat.transfers) != 1 || len(cat.Rows) != 0 {
		t.Fatal("bad transfer table", err)
	}
	s := Server{cat: cat}
	for token := range cat.transfers {
		b, n, err := s.packageRange(token, 64, 6)
		if err != nil || n != 128 || string(b) != "UP0001" {
			t.Fatal("invalid chunk", err)
		}
		if _, _, err = s.packageRange(token, 127, 2); err == nil {
			t.Fatal("past end")
		}
		if _, _, err = s.packageRange(path, 0, 1); err == nil {
			t.Fatal("path accepted")
		}
		if err = os.WriteFile(path, append(data, 0), 0600); err != nil {
			t.Fatal(err)
		}
		if _, _, err = s.packageRange(token, 0, 1); err == nil {
			t.Fatal("replacement accepted")
		}
	}
}
