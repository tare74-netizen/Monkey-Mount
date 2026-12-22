//go:build desktop && linux && cgo

package main

/*
#cgo LDFLAGS: -l:libgtk-3.so.0 -l:libgobject-2.0.so.0 -l:libglib-2.0.so.0
#include <stdlib.h>
#include <stdint.h>
// Small GTK3 ABI bridge; no generated bindings or browser engine required.
typedef void Widget;
typedef struct { void *p; int v[3]; void *p2[2]; int v2[6]; void *p3[3]; } TextIterStorage;
extern int gtk_init_check(int*,char***);
extern Widget* gtk_window_new(int);
extern void gtk_window_set_title(Widget*,const char*);
extern void gtk_window_set_default_size(Widget*,int,int);
extern void gtk_container_add(Widget*,Widget*);
extern void gtk_container_set_border_width(Widget*,unsigned);
extern Widget* gtk_box_new(int,int);
extern void gtk_box_pack_start(Widget*,Widget*,int,int,unsigned);
extern Widget* gtk_grid_new(void);
extern void gtk_grid_set_row_spacing(Widget*,unsigned);
extern void gtk_grid_set_column_spacing(Widget*,unsigned);
extern void gtk_grid_attach(Widget*,Widget*,int,int,int,int);
extern Widget* gtk_label_new(const char*);
extern void gtk_label_set_text(Widget*,const char*);
extern void gtk_label_set_xalign(Widget*,float);
extern void gtk_label_set_line_wrap(Widget*,int);
extern Widget* gtk_entry_new(void);
extern void gtk_entry_set_text(Widget*,const char*);
extern const char* gtk_entry_get_text(Widget*);
extern Widget* gtk_check_button_new_with_label(const char*);
extern int gtk_toggle_button_get_active(Widget*);
extern void gtk_toggle_button_set_active(Widget*,int);
extern Widget* gtk_button_new_with_label(const char*);
extern Widget* gtk_text_view_new(void);
extern void gtk_text_view_set_editable(Widget*,int);
extern void gtk_text_view_set_wrap_mode(Widget*,int);
extern Widget* gtk_text_view_get_buffer(Widget*);
extern void gtk_text_buffer_set_text(Widget*,const char*,int);
extern void gtk_text_buffer_get_bounds(Widget*,void*,void*);
extern char* gtk_text_buffer_get_text(Widget*,void*,void*,int);
extern Widget* gtk_scrolled_window_new(void*,void*);
extern void gtk_widget_set_size_request(Widget*,int,int);
extern void gtk_widget_set_hexpand(Widget*,int);
extern void gtk_widget_show_all(Widget*);
extern void gtk_widget_destroy(Widget*);
extern void gtk_main(void);
extern void gtk_main_quit(void);
extern Widget* gtk_file_chooser_dialog_new(const char*,Widget*,int,const char*,...);
extern char* gtk_file_chooser_get_filename(Widget*);
extern int gtk_dialog_run(Widget*);
extern Widget* gtk_message_dialog_new(Widget*,int,int,int,const char*,...);
extern void g_free(void*);
extern char* g_strdup(const char*);
extern unsigned long g_signal_connect_data(void*,const char*,void*,void*,void*,int);
extern unsigned g_timeout_add(unsigned,int(*)(void*),void*);
extern void goAction(int);
extern int goClose(void);
extern void goTick(void);
static Widget *window,*fields[11],*headline,*details;
static void clicked(void*w,void*data){goAction((int)(intptr_t)data);}
static int closeWindow(void*w,void*event,void*data){if(goClose()){gtk_main_quit();return 0;}return 1;}
static int tick(void*data){goTick();return 1;}
static Widget* label(const char*s){Widget*w=gtk_label_new(s);gtk_label_set_xalign(w,0);return w;}
static void addButton(Widget*box,const char*s,int id){Widget*w=gtk_button_new_with_label(s);g_signal_connect_data(w,"clicked",(void*)clicked,(void*)(intptr_t)id,0,0);gtk_box_pack_start(box,w,0,0,0);}
static Widget* scroll(Widget*view,int h){Widget*s=gtk_scrolled_window_new(0,0);gtk_container_add(s,view);gtk_widget_set_size_request(s,-1,h);return s;}
static int setup(void){if(!gtk_init_check(0,0))return 0;window=gtk_window_new(0);gtk_window_set_title(window,"Monkey Network Server 1.3.0-dev");gtk_window_set_default_size(window,820,650);gtk_container_set_border_width(window,12);g_signal_connect_data(window,"delete-event",(void*)closeWindow,0,0,0);
 Widget*v=gtk_box_new(1,8);gtk_container_add(window,v);gtk_box_pack_start(v,label("MONKEY NETWORK SERVER 1.3.0-dev  |  Native GTK desktop"),0,0,0);
 headline=label("");gtk_label_set_line_wrap(headline,1);gtk_box_pack_start(v,headline,0,0,0);
 gtk_box_pack_start(v,label("Game folders (alias|absolute path, one per line)"),0,0,0);fields[0]=gtk_text_view_new();gtk_box_pack_start(v,scroll(fields[0],92),0,1,0);Widget*r=gtk_box_new(0,6);gtk_box_pack_start(v,r,0,0,0);addButton(r,"Add folder...",4);
 const char*names[]={"Bind IPv4","BNP2 port","Allowed PS5 IPs (comma-separated)","RAM cache MiB (0-65536)","Prefetch MiB (0-64)","Connections (1-32)","Scan depth (1-10)","RAM reserve MiB (128-32768)"};Widget*g=gtk_grid_new();gtk_grid_set_column_spacing(g,12);gtk_grid_set_row_spacing(g,5);gtk_box_pack_start(v,g,0,0,0);
 for(int i=1;i<=8;i++){int j=i-1,x=(j%2)*2,y=(j/2)*2;gtk_grid_attach(g,label(names[j]),x,y,2,1);fields[i]=gtk_entry_new();gtk_widget_set_hexpand(fields[i],1);gtk_grid_attach(g,fields[i],x,y+1,2,1);}
 r=gtk_box_new(0,12);gtk_box_pack_start(v,r,0,0,0);fields[9]=gtk_check_button_new_with_label("Adaptive prefetch");fields[10]=gtk_check_button_new_with_label("Automatic RAM guard");gtk_box_pack_start(r,fields[9],0,0,0);gtk_box_pack_start(r,fields[10],0,0,0);
 r=gtk_box_new(0,6);gtk_box_pack_start(v,r,0,0,0);addButton(r,"Save settings",3);addButton(r,"Start",1);addButton(r,"Stop",2);addButton(r,"Rescan",6);addButton(r,"Clear RAM",5);addButton(r,"Exit",7);
 gtk_box_pack_start(v,label("LIVE STATISTICS / RECENT EVENTS"),0,0,0);details=gtk_text_view_new();gtk_text_view_set_editable(details,0);gtk_text_view_set_wrap_mode(details,2);gtk_box_pack_start(v,scroll(details,150),1,1,0);gtk_widget_show_all(window);g_timeout_add(1000,tick,0);return 1;}
static void setField(int i,const char*s){if(i==0)gtk_text_buffer_set_text(gtk_text_view_get_buffer(fields[i]),s,-1);else if(i>=9)gtk_toggle_button_set_active(fields[i],s[0]=='t');else gtk_entry_set_text(fields[i],s);}
static char* getField(int i){if(i==0){union{long double align; char bytes[256];}a,b;Widget*buf=gtk_text_view_get_buffer(fields[i]);gtk_text_buffer_get_bounds(buf,&a,&b);return gtk_text_buffer_get_text(buf,&a,&b,0);}if(i>=9)return g_strdup(gtk_toggle_button_get_active(fields[i])?"true":"false");return g_strdup(gtk_entry_get_text(fields[i]));}
static void statusText(const char*a,const char*b){gtk_label_set_text(headline,a);gtk_text_buffer_set_text(gtk_text_view_get_buffer(details),b,-1);}
static char* folder(void){Widget*d=gtk_file_chooser_dialog_new("Select a local game library",window,2,"Cancel",-6,"Select",-3,NULL);char*p=NULL;if(gtk_dialog_run(d)==-3)p=gtk_file_chooser_get_filename(d);gtk_widget_destroy(d);return p;}
static void dialog(const char*s,int err){Widget*d=gtk_message_dialog_new(window,3,err?3:0,1,"%s",s);gtk_dialog_run(d);gtk_widget_destroy(d);}
*/
import "C"
import (
	"flag"
	"fmt"
	"os"
	"runtime"
	"unsafe"
)

var ds *desktopSession

func withString(s string, fn func(*C.char)) {
	p := C.CString(s)
	defer C.free(unsafe.Pointer(p))
	fn(p)
}
func setField(i int, s string) { withString(s, func(p *C.char) { C.setField(C.int(i), p) }) }
func getField(i int) string {
	p := C.getField(C.int(i))
	defer C.g_free(unsafe.Pointer(p))
	return C.GoString(p)
}
func message(s string, err bool) {
	n := C.int(0)
	if err {
		n = 1
	}
	withString(s, func(p *C.char) { C.dialog(p, n) })
}
func problem(e error) {
	if e != nil {
		message(e.Error(), true)
	}
}
func saveUI() error {
	v := make([]string, fCount)
	for i := range v {
		v[i] = getField(i)
	}
	c, e := parseFields(v)
	if e != nil {
		return e
	}
	return ds.save(c)
}

//export goTick
func goTick() {
	if ds == nil {
		return
	}
	a, b := ds.status()
	withString(a, func(p *C.char) { withString(b, func(q *C.char) { C.statusText(p, q) }) })
}

//export goClose
func goClose() C.int {
	if e := ds.stopServer(); e != nil {
		problem(e)
		return 0
	}
	return 1
}

//export goAction
func goAction(id C.int) {
	switch id {
	case 1:
		if e := saveUI(); e != nil {
			problem(e)
			break
		}
		problem(ds.start())
	case 2:
		problem(ds.stopServer())
	case 3:
		if e := saveUI(); e != nil {
			problem(e)
		} else if ds.pending() {
			message("Performance settings applied. Folder and network changes require Stop/Start after closing games.", false)
		}
	case 4:
		p := C.folder()
		if p != nil {
			path := C.GoString(p)
			C.g_free(unsafe.Pointer(p))
			setField(fRoots, appendRoot(getField(fRoots), path))
		}
	case 5:
		if ds.server != nil {
			ds.server.cache.clear()
			ds.server.event("RAM cache cleared by operator")
		}
	case 6:
		if ds.server != nil {
			_, e := ds.server.refresh()
			problem(e)
		}
	case 7:
		if goClose() != 0 {
			C.gtk_main_quit()
		}
	}
	goTick()
}
func main() {
	runtime.LockOSThread()
	conf := flag.String("config", defaultDesktopConfig(), "configuration path")
	auto := flag.Bool("autostart", false, "start configured server on launch")
	flag.Parse()
	var e error
	ds, e = loadDesktop(*conf)
	if e != nil {
		fmt.Fprintln(os.Stderr, e)
		os.Exit(1)
	}
	if C.setup() == 0 {
		fmt.Fprintln(os.Stderr, "GTK display unavailable; use the headless server on systems without a desktop")
		os.Exit(1)
	}
	for i, s := range configFields(ds.cfg) {
		setField(i, s)
	}
	if *auto {
		problem(ds.start())
	}
	goTick()
	C.gtk_main()
}
