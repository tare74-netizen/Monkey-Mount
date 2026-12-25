//go:build desktop && windows

package main

import (
	"flag"
	"fmt"
	"os"
	"runtime"
	"strings"
	"syscall"
	"unsafe"
)

var user32 = syscall.NewLazyDLL("user32.dll")
var shell32 = syscall.NewLazyDLL("shell32.dll")
var ole32 = syscall.NewLazyDLL("ole32.dll")
var advapi = syscall.NewLazyDLL("advapi32.dll")
var gdi = syscall.NewLazyDLL("gdi32.dll")

func call(d *syscall.LazyDLL, n string, a ...uintptr) uintptr {
	r, _, _ := d.NewProc(n).Call(a...)
	return r
}
func u(s string) *uint16      { p, _ := syscall.UTF16PtrFromString(s); return p }
func up(s string) uintptr     { return uintptr(unsafe.Pointer(u(s))) }
func set(h uintptr, s string) { call(user32, "SetWindowTextW", h, up(s)) }
func get(h uintptr) string {
	n := call(user32, "GetWindowTextLengthW", h)
	b := make([]uint16, n+1)
	call(user32, "GetWindowTextW", h, uintptr(unsafe.Pointer(&b[0])), n+1)
	return syscall.UTF16ToString(b)
}
func checked(h uintptr) bool { return call(user32, "SendMessageW", h, 0xf0, 0, 0) == 1 }
func check(h uintptr, b bool) {
	v := uintptr(0)
	if b {
		v = 1
	}
	call(user32, "SendMessageW", h, 0xf1, v, 0)
}

type point struct{ X, Y int32 }
type msg struct {
	Hwnd           uintptr
	Message        uint32
	WParam, LParam uintptr
	Time           uint32
	Pt             point
	Private        uint32
}
type wc struct {
	Size, Style                        uint32
	Proc                               uintptr
	ClsExtra, WndExtra                 int32
	Instance, Icon, Cursor, Background uintptr
	MenuName, ClassName                *uint16
	IconSm                             uintptr
}
type notify struct {
	Size                uint32
	Hwnd                uintptr
	ID, Flags, Callback uint32
	Icon                uintptr
	Tip                 [128]uint16
	State, StateMask    uint32
	Info                [256]uint16
	Timeout             uint32
	Title               [64]uint16
	InfoFlags           uint32
	Guid                [16]byte
	BalloonIcon         uintptr
}
type browseInfo struct {
	Owner, Root     uintptr
	Display, Title  *uint16
	Flags           uint32
	Callback, Param uintptr
	Image           int32
}

var ds *desktopSession
var hwnd, inst, font, headline, details, autoBox uintptr
var fields [fCount]uintptr
var trayOK bool
var tray notify
var taskbarMsg uintptr

const (
	idStart  = 101
	idStop   = 102
	idSave   = 103
	idBrowse = 104
	idClear  = 105
	idScan   = 106
	idHide   = 107
	idExit   = 108
	idShow   = 109
	idAuto   = 110
	wmTray   = 0x8001
)

func message(s string) { call(user32, "MessageBoxW", hwnd, up(s), up("Monkey Network Server"), 0x40) }
func problem(e error) {
	if e != nil {
		call(user32, "MessageBoxW", hwnd, up(e.Error()), up("Monkey Network Server"), 0x10)
	}
}
func create(cls, label string, style, ex uintptr, x, y, w, h int, id uintptr) uintptr {
	r := call(user32, "CreateWindowExW", ex, up(cls), up(label), style, uintptr(x), uintptr(y), uintptr(w), uintptr(h), hwnd, id, inst, 0)
	if r != 0 {
		call(user32, "SendMessageW", r, 0x30, font, 1)
	}
	return r
}
func label(s string, x, y, w int)              { create("STATIC", s, 0x50000000, 0, x, y, w, 22, 0) }
func button(s string, x, y, w int, id uintptr) { create("BUTTON", s, 0x50010000, 0, x, y, w, 30, id) }
func textEdit(s string, x, y, w, h int, multi, readOnly bool) uintptr {
	style := uintptr(0x50810080)
	if multi {
		style = 0x50a11044
	}
	if readOnly {
		style |= 0x800
	}
	return create("EDIT", s, style, 0x200, x, y, w, h, 0)
}
func checkbox(s string, x, y, w int, id uintptr) uintptr {
	return create("BUTTON", s, 0x50010003, 0, x, y, w, 25, id)
}
func buildUI() {
	font = call(gdi, "GetStockObject", 17)
	label("MONKEY NETWORK SERVER  5.0.0-dev  |  Native desktop", 15, 12, 790)
	headline = create("STATIC", "", 0x50000000, 0, 15, 39, 795, 34, 0)
	label(fieldNames[fRoots], 15, 78, 620)
	fields[fRoots] = textEdit("", 15, 101, 665, 92, true, false)
	button("Add folder...", 690, 102, 115, idBrowse)
	for i := fBind; i <= fReserve; i++ {
		j := i - fBind
		x := 15 + (j%2)*400
		y := 205 + (j/2)*50
		label(fieldNames[i], x, y, 390)
		fields[i] = textEdit("", x, y+21, 375, 25, false, false)
	}
	fields[fAdaptive] = checkbox(fieldNames[fAdaptive], 15, 408, 235, 0)
	fields[fGuard] = checkbox(fieldNames[fGuard], 265, 408, 235, 0)
	autoBox = checkbox("Start at Windows logon", 520, 408, 285, idAuto)
	button("Save settings", 15, 443, 118, idSave)
	button("Start", 140, 443, 90, idStart)
	button("Stop", 237, 443, 90, idStop)
	button("Rescan", 334, 443, 90, idScan)
	button("Clear RAM", 431, 443, 110, idClear)
	button("Hide to tray", 548, 443, 125, idHide)
	button("Exit", 680, 443, 125, idExit)
	label("LIVE STATISTICS / RECENT EVENTS", 15, 486, 790)
	details = textEdit("", 15, 510, 790, 150, true, true)
	v := configFields(ds.cfg)
	for i, s := range v {
		if i >= fAdaptive {
			check(fields[i], s == "true")
		} else {
			set(fields[i], strings.ReplaceAll(s, "\n", "\r\n"))
		}
	}
	check(autoBox, autostartEnabled())
	refreshUI()
}
func refreshUI() {
	if ds == nil || headline == 0 {
		return
	}
	a, b := ds.status()
	set(headline, a)
	set(details, strings.ReplaceAll(b, "\n", "\r\n"))
}
func saveUI() error {
	v := make([]string, fCount)
	for i, h := range fields {
		if i >= fAdaptive {
			v[i] = fmt.Sprint(checked(h))
		} else {
			v[i] = get(h)
		}
	}
	c, e := parseFields(v)
	if e != nil {
		return e
	}
	return ds.save(c)
}
func chooseFolder() {
	var buf [32768]uint16
	var display [260]uint16
	b := browseInfo{Owner: hwnd, Display: &display[0], Title: u("Select a local game library"), Flags: 0x41}
	p := call(shell32, "SHBrowseForFolderW", uintptr(unsafe.Pointer(&b)))
	if p == 0 {
		return
	}
	defer call(ole32, "CoTaskMemFree", p)
	if call(shell32, "SHGetPathFromIDListW", p, uintptr(unsafe.Pointer(&buf[0]))) != 0 {
		set(fields[fRoots], strings.ReplaceAll(appendRoot(strings.ReplaceAll(get(fields[fRoots]), "\r\n", "\n"), syscall.UTF16ToString(buf[:])), "\n", "\r\n"))
	}
}
func autostartEnabled() bool {
	var key syscall.Handle
	e := syscall.RegOpenKeyEx(syscall.HKEY_CURRENT_USER, u(`Software\Microsoft\Windows\CurrentVersion\Run`), 0, syscall.KEY_QUERY_VALUE, &key)
	if e != nil {
		return false
	}
	defer syscall.RegCloseKey(key)
	var n uint32
	return syscall.RegQueryValueEx(key, u("MonkeyNetworkServerDesktop"), nil, nil, nil, &n) == nil
}
func changeAutostart(on bool) error {
	var key syscall.Handle
	if e := syscall.RegOpenKeyEx(syscall.HKEY_CURRENT_USER, u(`Software\Microsoft\Windows\CurrentVersion\Run`), 0, syscall.KEY_SET_VALUE, &key); e != nil {
		return e
	}
	defer syscall.RegCloseKey(key)
	name := u("MonkeyNetworkServerDesktop")
	if !on {
		r, _, _ := advapi.NewProc("RegDeleteValueW").Call(uintptr(key), uintptr(unsafe.Pointer(name)))
		if r != 0 && r != 2 {
			return syscall.Errno(r)
		}
		return nil
	}
	exe, e := os.Executable()
	if e != nil {
		return e
	}
	s, e := syscall.UTF16FromString(`"` + exe + `" --autostart --config "` + ds.path + `"`)
	if e != nil {
		return e
	}
	r, _, _ := advapi.NewProc("RegSetValueExW").Call(uintptr(key), uintptr(unsafe.Pointer(name)), 0, 1, uintptr(unsafe.Pointer(&s[0])), uintptr(len(s)*2))
	if r != 0 {
		return syscall.Errno(r)
	}
	return nil
}
func addTray() {
	tray = notify{Hwnd: hwnd, ID: 1, Flags: 7, Callback: wmTray, Icon: call(user32, "LoadIconW", 0, 32512)}
	tray.Size = uint32(unsafe.Sizeof(tray))
	copy(tray.Tip[:], syscall.StringToUTF16("Monkey Network Server"))
	trayOK = call(shell32, "Shell_NotifyIconW", 0, uintptr(unsafe.Pointer(&tray))) != 0
}
func show() { call(user32, "ShowWindow", hwnd, 9); call(user32, "SetForegroundWindow", hwnd) }
func hide() {
	if trayOK {
		call(user32, "ShowWindow", hwnd, 0)
	} else {
		call(user32, "ShowWindow", hwnd, 6)
	}
}
func trayMenu() {
	p := point{}
	call(user32, "GetCursorPos", uintptr(unsafe.Pointer(&p)))
	m := call(user32, "CreatePopupMenu")
	defer call(user32, "DestroyMenu", m)
	for _, v := range []struct {
		id uintptr
		s  string
	}{{idShow, "Open Monkey Network Server"}, {idStart, "Start server"}, {idStop, "Stop server"}, {idExit, "Exit"}} {
		call(user32, "AppendMenuW", m, 0, v.id, up(v.s))
	}
	call(user32, "SetForegroundWindow", hwnd)
	r := call(user32, "TrackPopupMenu", m, 0x102, uintptr(p.X), uintptr(p.Y), 0, hwnd, 0)
	if r != 0 {
		action(r)
	}
}
func action(id uintptr) {
	switch id {
	case idStart:
		if e := saveUI(); e != nil {
			problem(e)
			break
		}
		problem(ds.start())
	case idStop:
		problem(ds.stopServer())
	case idSave:
		if e := saveUI(); e != nil {
			problem(e)
		} else if ds.pending() {
			message("Performance settings applied. Folder and network changes require Stop/Start after closing games.")
		}
	case idBrowse:
		chooseFolder()
	case idClear:
		if ds.server != nil {
			ds.server.cache.clear()
			ds.server.event("RAM cache cleared by operator")
		}
	case idScan:
		if ds.server != nil {
			_, e := ds.server.refresh()
			problem(e)
		}
	case idHide:
		hide()
	case idShow:
		show()
	case idAuto:
		if e := changeAutostart(checked(autoBox)); e != nil {
			problem(e)
			check(autoBox, autostartEnabled())
		}
	case idExit:
		if e := ds.stopServer(); e != nil {
			show()
			problem(e)
			return
		}
		call(user32, "DestroyWindow", hwnd)
	}
	refreshUI()
}
func wndProc(h, m, w, l uintptr) uintptr {
	switch m {
	case 0x111:
		id := w & 0xffff
		if id >= idStart && id <= idAuto && (w>>16) == 0 {
			action(id)
		}
		return 0
	case 0x113:
		refreshUI()
		return 0
	case 0x10:
		hide()
		return 0
	case 2:
		if trayOK {
			call(shell32, "Shell_NotifyIconW", 2, uintptr(unsafe.Pointer(&tray)))
		}
		call(user32, "PostQuitMessage", 0)
		return 0
	case wmTray:
		switch l & 0xffff {
		case 0x202, 0x203:
			show()
		case 0x205:
			trayMenu()
		}
		return 0
	}
	if taskbarMsg != 0 && m == taskbarMsg {
		addTray()
		return 0
	}
	return call(user32, "DefWindowProcW", h, m, w, l)
}
func main() {
	runtime.LockOSThread()
	conf := flag.String("config", defaultDesktopConfig(), "configuration path")
	auto := flag.Bool("autostart", false, "start configured server and hide to tray")
	flag.Parse()
	var e error
	ds, e = loadDesktop(*conf)
	if e != nil {
		problem(e)
		return
	}
	mutex, _, er := kernel.NewProc("CreateMutexW").Call(0, 0, up(`Local\MonkeyNetworkServerDesktop`))
	if mutex == 0 || er == syscall.Errno(183) {
		message("Monkey Network Server is already running.")
		return
	}
	defer call(kernel, "CloseHandle", mutex)
	call(ole32, "CoInitializeEx", 0, 2)
	defer call(ole32, "CoUninitialize")
	inst = call(kernel, "GetModuleHandleW", 0)
	taskbarMsg = call(user32, "RegisterWindowMessageW", up("TaskbarCreated"))
	cls := u("MonkeyNetworkDesktopWindow")
	w := wc{Proc: syscall.NewCallback(wndProc), Instance: inst, Icon: call(user32, "LoadIconW", 0, 32512), Cursor: call(user32, "LoadCursorW", 0, 32512), Background: 16, ClassName: cls}
	w.Size = uint32(unsafe.Sizeof(w))
	if call(user32, "RegisterClassExW", uintptr(unsafe.Pointer(&w))) == 0 {
		message("Window registration failed")
		return
	}
	hwnd = call(user32, "CreateWindowExW", 0, uintptr(unsafe.Pointer(cls)), up("Monkey Network Server 5.0.0-dev"), 0x00ca0000, 100, 60, 840, 715, 0, 0, inst, 0)
	if hwnd == 0 {
		message("Window creation failed")
		return
	}
	buildUI()
	addTray()
	call(user32, "SetTimer", hwnd, 1, 1000, 0)
	if *auto {
		if e := ds.start(); e != nil {
			show()
			problem(e)
		} else {
			hide()
		}
	} else {
		show()
	}
	refreshUI()
	var m msg
	for {
		r := int32(call(user32, "GetMessageW", uintptr(unsafe.Pointer(&m)), 0, 0, 0))
		if r <= 0 {
			break
		}
		call(user32, "TranslateMessage", uintptr(unsafe.Pointer(&m)))
		call(user32, "DispatchMessageW", uintptr(unsafe.Pointer(&m)))
	}
}
