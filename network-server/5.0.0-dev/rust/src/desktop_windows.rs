// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Win32 desktop running in the same process as the Rust server.
//! Only the management HTTP listener is used; no DATA/CONTROL worker is
//! called by the window thread. Win32 controls, GDI plots and tray icon.
use monkey_network_server::desktop_model as model;
use serde_json::{Value,json};
use std::cell::RefCell;
use std::fs::OpenOptions;
use std::io::{self,Write};
use std::path::PathBuf;
use std::sync::{Arc,Mutex,mpsc};
use std::sync::atomic::{AtomicBool,Ordering};
use std::time::{Duration,Instant,SystemTime,UNIX_EPOCH};
use std::thread::{self,JoinHandle};
use std::{mem,ptr};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Com::{CoInitializeEx,CoUninitialize,CoTaskMemFree,COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::System::Console::{FreeConsole,GetConsoleProcessList};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow,SetFocus};
#[path="desktop_view.rs"] mod view;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::Win32::UI::Controls::{SetScrollPos, SetScrollRange};

const NAV: usize=100;
const STOP: usize=101;
const SAVE_SERVER: usize=102;
const LOAD_SERVER: usize=103;
const SAVE_ROOTS: usize=104;
const ADD_ROOT: usize=105;
const REMOVE_ROOT: usize=106;
const SCAN: usize=107;
const CLEAR: usize=108;
const BROWSE: usize=109;
const PARENT: usize=110;
const USE_FOLDER: usize=111;
const BROWSE_LIST: usize=112;
const ROOT_LIST: usize=113;
const SSD_LOAD: usize=114;
const SSD_SAVE: usize=115;
const EVENT_PAUSE: usize=116;
const EVENT_EXPORT: usize=117;
const EVENT_FILTER: usize=118;
const GRAPH_TYPE: usize=119;
const SSD_TITLE: usize=120;
const TRAY_SHOW: usize=121;
const NEW_ROOT: usize=122;
const RESTART:usize=124;
const MANAGER_PEER:usize=125;
const MANAGER_TITLES:usize=126;
const MANAGER_APPLY:usize=127;
const MANAGER_REFRESH:usize=128;
const MANAGER_HOME_REFRESH:usize=129;
const MANAGER_LAUNCH:usize=130;
const MANAGER_STOP_GAME:usize=131;
const BANANA_SECTION:usize=132;
const BANANA_LOAD:usize=133;
const BANANA_SAVE:usize=134;
const BANANA_BROWSE:usize=135;
const BANANA_TEST:usize=136;
const BANANA_FIELD:usize=400;
const BANANA_GROUP:usize=200;
const MANUAL:usize=98;
const FIELD_DEC:usize=1000;
const FIELD_INC:usize=2000;
static RESTART_REQUESTED:AtomicBool=AtomicBool::new(false);
pub fn take_restart_request()->bool{RESTART_REQUESTED.swap(false,Ordering::AcqRel)}
const RELOAD_ROOTS: usize=123;
const SERVER_FIELD: usize=200;
const SSD_FIELD: usize=300;
const TRAY_MSG:u32=WM_APP+10;
// Standard Win32 EDIT control messages (winuser.h).
// Win32 COMBOBOX messages, including dropdown-list selection.
const COMBO_ADD:u32=0x0143;
const COMBO_RESET:u32=0x014B;
const COMBO_SELECT:u32=0x014E;
const COMBO_FIND_EXACT:u32=0x0158;
const COMBO_CHANGE:u32=1;
const COMBO_GET_TEXT:u32=0x0148;
const COMBO_GET_LEN:u32=0x0149;
const COMBO_SET_HEIGHT:u32=0x0153;
const DRAW_OWNER:u32=0x000B;
const LIST_OWNER_FIXED:u32=0x0010;
const LIST_HAS_STRINGS:u32=0x0040;
const LIST_SET_HEIGHT:u32=0x01A0;

const PAGES:[&str;10]=["Overview","I/O Monitor","Server Monitor","Storage & Sources",
    "Library","Server Settings","PS5 Settings","Intelligence","Event Log","Banana Drive"];
const OVERVIEW:usize=0; const IO:usize=1; const SERVER:usize=2;
const STORAGE:usize=3; const LIBRARY:usize=4; const SETTINGS:usize=5;
const PS5:usize=6; const INTELLIGENCE:usize=7; const EVENTS:usize=8;
const BANANA:usize=9;
const COMMON:usize=99;

fn w(s:&str)->Vec<u16>{s.encode_utf16().map(|u|if u==0{32}else{u}).chain(Some(0)).collect()}
fn last_error()->io::Error{io::Error::last_os_error()}

/// Shell-owned modal picker. Only selects an existing directory; never saves or scans.
fn pick_folder(owner:HWND)->io::Result<Option<String>>{unsafe{
    let hr=CoInitializeEx(ptr::null(),COINIT_APARTMENTTHREADED as u32);
    if hr<0{return Err(io::Error::other(format!("Folder picker COM initialization failed: 0x{:08x}",hr as u32)));}
    struct ComGuard;
    impl Drop for ComGuard{fn drop(&mut self){unsafe{CoUninitialize();}}}
    let _com=ComGuard;
    let title=w("Choose the library folder");
    let mut display=[0u16;260];
    let mut info:BROWSEINFOW=mem::zeroed();
    info.hwndOwner=owner;info.pszDisplayName=display.as_mut_ptr();info.lpszTitle=title.as_ptr();
    // BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE; do not offer folder creation.
    info.ulFlags=0x0001|0x0040|0x0200;
    let id=SHBrowseForFolderW(&info);
    if id.is_null(){return Ok(None);}
    let mut selected=[0u16;32768];
    // Use the extended path API, not a MAX_PATH-limited output buffer.
    let ok=SHGetPathFromIDListEx(id,selected.as_mut_ptr(),selected.len() as u32,0);
    CoTaskMemFree(id.cast());
    if ok==0{return Err(io::Error::other("The selected folder has no filesystem path"));}
    let n=selected.iter().position(|v|*v==0).unwrap_or(selected.len());
    let path=String::from_utf16(&selected[..n]).map_err(io::Error::other)?;
    if path.is_empty(){return Err(io::Error::other("No folder selected"));}
    Ok(Some(path))
}}
fn text(hwnd:HWND)->String{unsafe{
    let n=GetWindowTextLengthW(hwnd).max(0).min(1_000_000);
    let mut v=vec![0u16;n as usize+1];
    let actual=GetWindowTextW(hwnd,v.as_mut_ptr(),n+1).max(0) as usize;
    String::from_utf16_lossy(&v[..actual])
}}
fn set(hwnd:HWND,s:&str){unsafe{SetWindowTextW(hwnd,w(s).as_ptr());}}
fn choose(hwnd:HWND,s:&str){unsafe{
    let mut i=SendMessageW(hwnd,COMBO_FIND_EXACT,usize::MAX,w(s).as_ptr() as LPARAM);
    if i<0{i=SendMessageW(hwnd,COMBO_ADD,0,w(s).as_ptr() as LPARAM);}
    if i>=0{SendMessageW(hwnd,COMBO_SELECT,i as usize,0);}
}}
fn choices(hwnd:HWND,values:&[String],preferred:&str){unsafe{
    SendMessageW(hwnd,COMBO_RESET,0,0);
    for value in values{SendMessageW(hwnd,COMBO_ADD,0,w(value).as_ptr() as LPARAM);}
    if values.iter().any(|v|v==preferred){choose(hwnd,preferred);}
    else if let Some(first)=values.first(){choose(hwnd,first);}
}}
fn numeric_range(key:&str)->Option<(u64,u64)>{match key{
    "connections"=>Some((1,32)),"control_connections"=>Some((1,8)),"depth"=>Some((1,10)),
    "cache_mib"=>Some((0,65536)),"prefetch_mib"=>Some((0,64)),"reserve_mib"=>Some((128,32768)),
    "scan_depth"=>Some((1,10)),"timeout_sec"=>Some((1,60)),
    "cache_limit_mib"=>Some((32,4096)),"workers"=>Some((1,8)),"ram_mib"=>Some((32,512)),
    "telemetry"=>Some((0,2)),"lanes"|"usb_lanes"|"usb2_lanes"=>Some((1,4)),
    "lan_batch_mib"=>Some((1,4)),"lan_batch_windows"=>Some((1,32)),
    "usb_batch_windows"|"usb2_batch_windows"=>Some((1,32)),
    "usb1_min_mib"|"usb1_initial_mib"|"usb1_max_mib"|"usb2_min_mib"|"usb2_initial_mib"|"usb2_max_mib"=>Some((1,32)),
    "telemetry_queue_capacity"=>Some((1,4096)),"ssd_min_mib"|"ssd_mib"|"ssd_max_mib"=>Some((64,40960)),
    _=>None,
}}
fn numeric_choices(key:&str)->Vec<String>{
    let restricted:Option<&[u64]>=match key{
        "lan_batch_mib"=>Some(&[1,2,4]),"lan_batch_windows"=>Some(&[1,2,4,8,16,32]),
        "usb_batch_windows"|"usb2_batch_windows"=>Some(&[1,2,4,8,12,16,20,24,28,32]),
        "usb1_min_mib"|"usb1_initial_mib"|"usb1_max_mib"|"usb2_min_mib"|"usb2_initial_mib"|"usb2_max_mib"=>Some(&[1,2,4,8,12,16,20,24,28,32]),_=>None};
    if let Some(v)=restricted{return v.iter().map(|n|n.to_string()).collect();}
    let Some((min,max))=numeric_range(key)else{return vec![]};
    let mut vals=if max-min<=64{(min..=max).collect::<Vec<_>>()}
        else{let mut v=vec![min,max];for n in [0,1,16,32,64,96,128,192,256,384,512,768,1024,2048,3072,4096,6144,8192,10240,12288,16384,20480,24576,30720,32768,40960,49152,65536]{if n>=min&&n<=max{v.push(n);}}v};
    vals.sort_unstable();vals.dedup();vals.into_iter().map(|n|n.to_string()).collect()
}
fn cue(hwnd:HWND,s:&str){unsafe{SendMessageW(hwnd,0x1501,0,w(s).as_ptr() as LPARAM);}}
fn enabled(hwnd:HWND,yes:bool){unsafe{EnableWindow(hwnd,yes as i32);}}
fn check(hwnd:HWND)->bool{unsafe{SendMessageW(hwnd,BM_GETCHECK,0,0)==1}}
fn set_check(hwnd:HWND,value:bool){unsafe{SendMessageW(hwnd,BM_SETCHECK,value as usize,0);}}
fn selected(hwnd:HWND)->Option<usize>{unsafe{let r=SendMessageW(hwnd,LB_GETCURSEL,0,0);(r>=0).then_some(r as usize)}}
fn list(hwnd:HWND,items:impl IntoIterator<Item=String>){unsafe{
    SendMessageW(hwnd,LB_RESETCONTENT,0,0);
    for item in items {SendMessageW(hwnd,LB_ADDSTRING,0,w(&item).as_ptr() as LPARAM);}
}}
fn place(hwnd:HWND,x:i32,y:i32,width:i32,height:i32){unsafe{MoveWindow(hwnd,x,y,width.max(1),height.max(1),1);}}
fn confirm(hwnd:HWND,s:&str)->bool{unsafe{
    MessageBoxW(hwnd,w(s).as_ptr(),w("Monkey Network Server").as_ptr(),MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2)==IDYES
}}

/// Signals the installer and prevents two desktop/server processes in this
/// session. DATA bind remains the final authority across Windows sessions.
pub struct Instance(HANDLE);
impl Drop for Instance{fn drop(&mut self){unsafe{CloseHandle(self.0);}}}
pub fn instance()->io::Result<Instance>{unsafe{
    let h=CreateMutexW(ptr::null(),0,w("MonkeyNetworkServerNative").as_ptr());
    if h.is_null(){return Err(last_error());}
    let exists=GetLastError()==ERROR_ALREADY_EXISTS;
    if exists{CloseHandle(h);return Err(io::Error::new(io::ErrorKind::AlreadyExists,"Monkey Network Server is already running"));}
    Ok(Instance(h))
}}
fn detach_private_console(){unsafe{
    let mut processes=[0u32;2];
    if GetConsoleProcessList(processes.as_mut_ptr(),2)==1{FreeConsole();}
}}
pub fn error_dialog(error:&dyn std::fmt::Display){unsafe{
    MessageBoxW(ptr::null_mut(),w(&error.to_string()).as_ptr(),w("Monkey Network Server").as_ptr(),MB_OK|MB_ICONERROR);
}}

#[derive(Clone)]
enum Job{
    Config(Value,Value,Vec<&'static str>),
    Scan, Clear, Browse(Option<String>),
    GetSsd(String,bool), SaveSsd(String,u32,Value,Option<String>), LiveApply(Value),
    Manager(String,model::ManagerAction),
}
enum ResultKind{Config(Vec<&'static str>),Scan,Clear,Browse,Ssd(String,bool),LiveApply,Manager(String,model::ManagerAction)}
type Response=(ResultKind,Result<Value,String>);
type Snapshot=Arc<Mutex<Option<Result<Value,String>>>>;

fn worker(cancel:Arc<AtomicBool>,jobs:mpsc::Receiver<Job>,responses:mpsc::Sender<Response>,
    snapshot:Snapshot,library_visible:Arc<AtomicBool>){
    let mut due=Instant::now();
    while !cancel.load(Ordering::Acquire){
        if Instant::now()>=due{
            due=Instant::now()+Duration::from_secs(1);
            let result=model::api("/api/state",false,None).map(|mut v|{
                if library_visible.load(Ordering::Relaxed){
                    if let Ok(scan)=model::api("/api/scan",false,None){v["native_scan"]=scan;}
                }
                v
            }).map_err(|e|e.to_string());
            if let Ok(mut slot)=snapshot.lock(){*slot=Some(result);}
        }
        let job=match jobs.recv_timeout(Duration::from_millis(100)){
            Ok(j)=>j,Err(mpsc::RecvTimeoutError::Timeout)=>continue,Err(_)=>break,
        };
        let (kind,result)=match job{
            Job::Config(base,draft,keys)=>{let r=model::save_config(&base,&draft,&keys);(ResultKind::Config(keys),r)},
            Job::Scan=>(ResultKind::Scan,model::api("/api/scan",true,None)),
            Job::Clear=>(ResultKind::Clear,model::api("/api/clear-cache",true,None)),
            Job::Browse(path)=>(ResultKind::Browse,model::api("/api/browse-folders",true,Some(&json!({"path":path})))),
            Job::LiveApply(v)=>(ResultKind::LiveApply,model::api("/api/runtime-settings",true,Some(&v))),
            Job::GetSsd(title,quiet)=>{
                let r=model::api("/api/ssd-settings",true,Some(&json!({"title_id":title,"action":"get"})));
                (ResultKind::Ssd(title,quiet),r)
            }
            Job::Manager(peer,action)=>{
                let r=model::api("/api/state",false,None)
                    .and_then(|state|model::manager_api(&peer,&state["running"],&action));
                (ResultKind::Manager(peer,action),r)
            }
            Job::SaveSsd(title,revision,policy,refresh_peer)=>{
                let r=model::api("/api/ssd-settings",true,Some(&json!({"title_id":title,"action":"set","revision":revision,"settings":policy})))
                    .map(|mut v|{
                        if v["conflict"]==false&&v["title_id"]==title&&v["settings"].is_object() {
                            let message=if let Some(peer)=refresh_peer{
                                match model::api("/api/state",false,None).and_then(|state|model::manager_api(&peer,&state["running"],&model::ManagerAction::RefreshHome(title.clone(),true))){
                                    Ok(_)=>"Policy saved; Home refresh queued for idle console.".to_owned(),
                                    Err(e)=>format!("Policy saved; Home refresh not queued: {e}"),
                                }
                            }else if title=="default"{"Default saved; choose an installed title and Refresh Home to update it.".into()}
                            else{"Policy saved; no automatic Home refresh requested.".into()};
                            v["native_home_refresh_message"]=json!(message);
                        }
                        v
                    });
                (ResultKind::Ssd(title,false),r)
            }
        };
        let _=responses.send((kind,result.map_err(|e|e.to_string())));
    }
}

struct Field {key:&'static str,label:HWND,input:HWND,boolean:bool,choice:bool,range:Option<(u64,u64)>,minus:HWND,plus:HWND}
struct Control{hwnd:HWND,page:usize}
struct App {
    hwnd:HWND, controls:Vec<Control>, nav:HWND, heading:HWND, status:HWND, notice:HWND,
    stop_button:HWND, detail:HWND, graph_button:HWND, graph_latency:bool,
    server_fields:Vec<Field>, ssd_fields:Vec<Field>, server_save:HWND, server_reload:HWND,
    ssd_title:HWND, ssd_load:HWND, ssd_save:HWND, ssd_status:HWND,
    library_path:HWND, library_alias:HWND, roots:HWND, folders:HWND, folder_caption:HWND,
    lib_buttons:Vec<HWND>, event_filter:HWND,event_pause:HWND,event_export:HWND,
    current_page:usize, state:Option<Value>, online:bool, history:model::History,
    notices:[String;10], pending_notice_page:Option<usize>, notice_target:Option<usize>,
    banana_section:HWND,banana_load:HWND,banana_save:HWND,banana_browse:HWND,banana_test:HWND,banana_status:HWND,
    banana_fields:Vec<Vec<Field>>,banana_group:usize,banana_snapshot:Option<Value>,banana_live:bool,
    banana_inflight:bool,banana_next:Instant,banana_peer:Option<String>,
    theme:std::rc::Rc<view::Theme>, scroll:i32, scroll_max:i32, blocks:Vec<view::Block>,
    manager_peer:HWND, manager_titles_btn:HWND, manager_apply:HWND, manager_refresh:HWND, manager_home_refresh:HWND, manager_launch:HWND, manager_stop_game:HWND,
    manager_status:HWND, game_status_label:HWND, game_state:Value, next_game_status:Instant, game_poll:bool, manager_peers:Vec<String>, manager_title_peer:Option<String>,
    manager_titles:Vec<String>, manager_queue:Value,
    config_base:Option<Value>, roots_base:Option<Value>, roots_draft:Vec<Value>, folder_result:Value,
    live_target:Option<Value>,live_pending:Option<(String,Instant)>,
    ssd_response:Option<Value>, ssd_dirty:bool, ssd_inflight:bool, next_policy:Instant, busy:bool,
    last_events:Vec<String>,event_paused:bool, last_text:String,
    jobs:mpsc::SyncSender<Job>, replies:mpsc::Receiver<Response>,snapshot:Snapshot,
    cancel:Arc<AtomicBool>, stopping:Arc<AtomicBool>,library_visible:Arc<AtomicBool>,
    worker:Option<JoinHandle<()>>, tray:bool, taskbar_created:u32, config_path:PathBuf,
}
thread_local!{
    static APP:RefCell<Option<App>>=const{RefCell::new(None)};
    static CONTROL_THEME:std::rc::Rc<view::Theme>=std::rc::Rc::new(view::Theme::new());
}

fn control(parent:HWND,controls:&mut Vec<Control>,page:usize,id:usize,class:&str,label:&str,styles:u32,edge:bool)->io::Result<HWND>{
    unsafe {
        let handle=CreateWindowExW(if edge{WS_EX_CLIENTEDGE}else{0},w(class).as_ptr(),w(label).as_ptr(),
            WS_CHILD|styles,0,0,10,10,parent,id as _,GetModuleHandleW(ptr::null()),ptr::null());
        if handle.is_null(){return Err(last_error());}
        SendMessageW(handle,WM_SETFONT,GetStockObject(DEFAULT_GUI_FONT) as WPARAM,1);
        controls.push(Control{hwnd:handle,page});
        Ok(handle)
    }
}
fn label(parent:HWND,c:&mut Vec<Control>,p:usize,s:&str)->io::Result<HWND>{control(parent,c,p,0,"STATIC",s,0,false)}
fn button(parent:HWND,c:&mut Vec<Control>,p:usize,id:usize,s:&str)->io::Result<HWND>{control(parent,c,p,id,"BUTTON",s,WS_TABSTOP|DRAW_OWNER,false)}
fn edit(parent:HWND,c:&mut Vec<Control>,p:usize,id:usize,s:&str)->io::Result<HWND>{control(parent,c,p,id,"EDIT",s,WS_TABSTOP|ES_AUTOHSCROLL as u32,true)}
fn combo(parent:HWND,c:&mut Vec<Control>,p:usize,id:usize)->io::Result<HWND>{
    // CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS
    let h=control(parent,c,p,id,"COMBOBOX","",WS_TABSTOP|WS_VSCROLL|0x0003|0x0010|0x0200,false)?;
    unsafe{SendMessageW(h,COMBO_SET_HEIGHT,usize::MAX,23);SendMessageW(h,COMBO_SET_HEIGHT,0,25);}
    Ok(h)
}
fn field(parent:HWND,c:&mut Vec<Control>,p:usize,id:usize,key:&'static str,name:&str,boolean:bool)->io::Result<Field>{
    let caption=label(parent,c,p,name)?;
    let range=numeric_range(key);let choice=range.is_some()||matches!(key,"telemetry_mode"|"root");
    let input=if boolean {control(parent,c,p,id,"BUTTON","Enabled",WS_TABSTOP|BS_AUTOCHECKBOX as u32,false)?}
        else if choice{combo(parent,c,p,id)?}else {edit(parent,c,p,id,"")?};
    if choice{
        let values=if key=="telemetry_mode"{vec!["off".into(),"learn".into(),"deep_learn".into()]}else{numeric_choices(key)};
        choices(input,&values,"");
    }
    let (minus,plus)=if range.is_some_and(|(lo,hi)|hi-lo>64){
        (button(parent,c,p,FIELD_DEC+id,"−")?,button(parent,c,p,FIELD_INC+id,"+")?)
    }else{(ptr::null_mut(),ptr::null_mut())};
    Ok(Field{key,label:caption,input,boolean,choice,range,minus,plus})
}
impl App{
    fn new(hwnd:HWND,stopping:Arc<AtomicBool>,config_path:PathBuf)->io::Result<Self>{
        let mut c=Vec::new();
        let nav=control(hwnd,&mut c,COMMON,NAV,"LISTBOX","",WS_TABSTOP|LBS_NOTIFY as u32|LIST_OWNER_FIXED|LIST_HAS_STRINGS,false)?;
        list(nav,PAGES.iter().map(|s|s.to_string()));
        unsafe{SendMessageW(nav,LIST_SET_HEIGHT,0,42);SendMessageW(nav,LB_SETCURSEL,0,0);}
        let heading=label(hwnd,&mut c,COMMON,"Overview")?;
        let status=label(hwnd,&mut c,OVERVIEW,"Starting management…")?;
        let notice=label(hwnd,&mut c,COMMON,"")?;
        let stop_button=button(hwnd,&mut c,COMMON,STOP,"Stop server")?;
        let detail=control(hwnd,&mut c,COMMON,0,"MonkeyNativeDashboard","",WS_TABSTOP|WS_VSCROLL,false)?;
        let graph_button=button(hwnd,&mut c,COMMON,GRAPH_TYPE,"Show latency")?;
        let mut server_fields=Vec::new();
        for (i,(key,name,activation)) in model::SERVER_FIELDS.iter().enumerate(){
            let boolean=matches!(*key,"adaptive"|"memory_guard"|"control_enabled");
            server_fields.push(field(hwnd,&mut c,SETTINGS,SERVER_FIELD+i,key,&format!("{name} · {activation}"),boolean)?);
        }
        let server_save=button(hwnd,&mut c,SETTINGS,SAVE_SERVER,"Save settings")?;
        let server_reload=button(hwnd,&mut c,SETTINGS,LOAD_SERVER,"Reload")?;
        let ssd_title=combo(hwnd,&mut c,MANUAL,SSD_TITLE)?;
        choices(ssd_title,&["default".into()],"default");
        let manager_peer=combo(hwnd,&mut c,MANUAL,MANAGER_PEER)?;
        let manager_titles_btn=button(hwnd,&mut c,MANUAL,MANAGER_TITLES,"Load PS5 titles")?;
        let manager_apply=button(hwnd,&mut c,MANUAL,MANAGER_APPLY,"Live status")?;
        let manager_refresh=button(hwnd,&mut c,MANUAL,MANAGER_REFRESH,"Read status")?;
        let manager_home_refresh=button(hwnd,&mut c,MANUAL,MANAGER_HOME_REFRESH,"Refresh Home")?;
        let manager_launch=button(hwnd,&mut c,MANUAL,MANAGER_LAUNCH,"Launch game")?;
        let manager_stop_game=button(hwnd,&mut c,MANUAL,MANAGER_STOP_GAME,"Stop game")?;
        let manager_status=label(hwnd,&mut c,MANUAL,"Choose PS5 address, then load installed titles.")?;
        let game_status_label=label(hwnd,&mut c,MANUAL,"Game status not checked")?;
        let ssd_load=button(hwnd,&mut c,PS5,SSD_LOAD,"Reload policy")?;
        let ssd_save=button(hwnd,&mut c,PS5,SSD_SAVE,"Save reader policy")?;
        let ssd_status=label(hwnd,&mut c,PS5,"Loading saved reader policy…")?;
        let mut ssd_fields=Vec::new();
        for (i,(key,name)) in model::SSD_FIELDS.iter().enumerate(){
            ssd_fields.push(field(hwnd,&mut c,PS5,SSD_FIELD+i,key,name,i<4)?);
        }
        let library_path=edit(hwnd,&mut c,LIBRARY,0,"")?;
        let library_alias=edit(hwnd,&mut c,LIBRARY,0,"")?;
        cue(library_path,"Absolute folder path");cue(library_alias,"Library alias");
        let roots=control(hwnd,&mut c,LIBRARY,ROOT_LIST,"LISTBOX","",WS_VSCROLL|WS_TABSTOP|LBS_NOTIFY as u32,true)?;
        let folders=control(hwnd,&mut c,LIBRARY,BROWSE_LIST,"LISTBOX","",WS_VSCROLL|WS_TABSTOP|LBS_NOTIFY as u32,true)?;
        let folder_caption=label(hwnd,&mut c,LIBRARY,"Folder browser (select or double-click)")?;
        let mut lib_buttons=Vec::new();
        for (id,name) in [(NEW_ROOT,"New root"),(ADD_ROOT,"Add / update"),(REMOVE_ROOT,"Remove"),(SAVE_ROOTS,"Save roots"),(RELOAD_ROOTS,"Reload roots"),(SCAN,"Scan"),(CLEAR,"Clear RAM cache"),
            (BROWSE,"Browse"),(PARENT,"Parent"),(USE_FOLDER,"Use folder")]{
            lib_buttons.push(button(hwnd,&mut c,LIBRARY,id,name)?);
        }
        let banana_section=combo(hwnd,&mut c,BANANA,BANANA_SECTION)?;
        choices(banana_section,&model::BANANA_SECTIONS.iter().map(|s|s.to_string()).collect::<Vec<_>>(),model::BANANA_SECTIONS[0]);
        let banana_load=button(hwnd,&mut c,BANANA,BANANA_LOAD,"Reload")?;
        let banana_save=button(hwnd,&mut c,BANANA,BANANA_SAVE,"Save section")?;
        let banana_browse=button(hwnd,&mut c,BANANA_GROUP,BANANA_BROWSE,"Browse sources")?;
        let banana_test=button(hwnd,&mut c,BANANA_GROUP,BANANA_TEST,"Check connection")?;
        let banana_status=label(hwnd,&mut c,BANANA,"Select the PS5 to read its saved Banana Drive settings.")?;
        let mut banana_fields=Vec::new();
        for (i,group) in model::BANANA_FIELDS.iter().enumerate(){
            let mut fields=Vec::new();
            for (j,(key,name,boolean)) in group.iter().enumerate(){
                fields.push(field(hwnd,&mut c,BANANA_GROUP+i,BANANA_FIELD+i*32+j,*key,name,*boolean)?);
            }
            banana_fields.push(fields);
        }
        let event_filter=edit(hwnd,&mut c,EVENTS,EVENT_FILTER,"")?;cue(event_filter,"Search event log");
        let event_pause=button(hwnd,&mut c,EVENTS,EVENT_PAUSE,"Pause")?;
        let event_export=button(hwnd,&mut c,EVENTS,EVENT_EXPORT,"Export log")?;
        let theme=CONTROL_THEME.with(|theme|theme.clone());
        for control in &c{unsafe{if !theme.normal.is_null(){SendMessageW(control.hwnd,WM_SETFONT,theme.normal as WPARAM,1);}}}
        unsafe{if !theme.heading.is_null(){SendMessageW(heading,WM_SETFONT,theme.heading as WPARAM,1);}}
        let cancel=Arc::new(AtomicBool::new(false));
        let library_visible=Arc::new(AtomicBool::new(false));
        let snapshot=Arc::new(Mutex::new(None));
        let (jobs,job_rx)=mpsc::sync_channel(1);
        let (response_tx,replies)=mpsc::channel();
        let (c2,s2,l2)=(cancel.clone(),snapshot.clone(),library_visible.clone());
        let worker=thread::Builder::new().name("native-management-poll".into()).spawn(move||worker(c2,job_rx,response_tx,s2,l2))?;
        let taskbar_created=unsafe{RegisterWindowMessageW(w("TaskbarCreated").as_ptr())};
        Ok(Self{hwnd,controls:c,nav,heading,status,notice,stop_button,detail,graph_button,graph_latency:false,
            server_fields,ssd_fields,server_save,server_reload,ssd_title,ssd_load,ssd_save,ssd_status,
            library_path,library_alias,roots,folders,folder_caption,lib_buttons,event_filter,event_pause,event_export,
            current_page:OVERVIEW,state:None,online:false,history:Default::default(),config_base:None,
            notices:std::array::from_fn(|_|String::new()),pending_notice_page:None,notice_target:None,
            banana_section,banana_load,banana_save,banana_browse,banana_test,banana_status,banana_fields,banana_group:0,
            banana_snapshot:None,banana_live:false,banana_inflight:false,banana_next:Instant::now(),banana_peer:None,
            theme,scroll:0,scroll_max:0,blocks:vec![],manager_peer,manager_titles_btn,manager_apply,manager_refresh,manager_home_refresh,manager_launch,manager_stop_game,
            manager_status,game_status_label,game_state:Value::Null,next_game_status:Instant::now(),game_poll:false,manager_peers:vec![],manager_title_peer:None,manager_titles:vec![],manager_queue:Value::Null,
            roots_base:None,roots_draft:Vec::new(),folder_result:Value::Null,live_target:None,live_pending:None,ssd_response:None,ssd_dirty:false,
            ssd_inflight:false,next_policy:Instant::now(),busy:false,last_events:Vec::new(),event_paused:false,last_text:String::new(),
            jobs,replies,snapshot,cancel,stopping,library_visible,worker:Some(worker),tray:false,taskbar_created,config_path})
    }
    fn tray_icon(&mut self,add:bool){
        unsafe{
            let mut n:NOTIFYICONDATAW=mem::zeroed();
            n.cbSize=mem::size_of::<NOTIFYICONDATAW>() as u32;n.hWnd=self.hwnd;n.uID=1;
            n.uFlags=NIF_MESSAGE|NIF_ICON|NIF_TIP;n.uCallbackMessage=TRAY_MSG;
            n.hIcon=LoadIconW(ptr::null_mut(),IDI_APPLICATION);
            let tip=w("Monkey Network Server");
            n.szTip[..tip.len()].copy_from_slice(&tip);
            let ok=Shell_NotifyIconW(if add{NIM_ADD}else{NIM_DELETE},&n)!=0;
            self.tray=add&&ok;
        }
    }
    fn page(&mut self,p:usize){
        if p>=PAGES.len(){return;}self.current_page=p;
        self.library_visible.store(p==LIBRARY,Ordering::Relaxed);
        for c in &self.controls{unsafe{ShowWindow(c.hwnd,if c.page==COMMON||c.page==p||(c.page==MANUAL&&matches!(p,PS5|INTELLIGENCE))||(p==BANANA&&(c.page==BANANA_GROUP+self.banana_group||c.hwnd==self.manager_peer)){SW_SHOW}else{SW_HIDE});}}
        unsafe{ShowWindow(self.graph_button,if p==IO{SW_SHOW}else{SW_HIDE});}
        set(self.heading,if p==OVERVIEW{"Server Overview"}else{PAGES[p]});set(self.notice,&self.notices[p]);self.scroll=0;self.last_text.clear();self.layout();self.render();
    }
    fn field_layout(&self,f:&Field,x:i32,y:i32,width:i32){
        place(f.label,x,y,width-8,20);
        let adjustment=if f.minus.is_null(){0}else{66};
        place(f.input,x,y+22,width-adjustment-8,if f.choice{240}else{28});
        if adjustment>0{place(f.minus,x+width-68,y+22,30,28);place(f.plus,x+width-35,y+22,30,28);}
    }
    fn layout(&self){
        let mut r:RECT=unsafe{mem::zeroed()};unsafe{GetClientRect(self.hwnd,&mut r);}
        let (width,height)=(r.right-r.left,r.bottom-r.top);let x=235;let cw=(width-x-20).max(500);
        place(self.nav,12,116,188,height-132);
        place(self.heading,x,117,cw-145,30);
        place(self.stop_button,width-144,21,124,36);
        place(self.status,x,151,cw,24);
        let offset=if self.current_page==OVERVIEW{0}else{26};
        place(self.notice,x,177-offset,cw,30);
        // Only the Overview displays technical listener details. Other pages
        // reclaim that space and keep their own feedback.
        let place=|hwnd,x,y,w,h|place(hwnd,x,y-offset,w,h);
        let mut top=212;
        if self.current_page==IO{place(self.graph_button,width-169,113+offset,149,33);}
        if matches!(self.current_page,PS5|INTELLIGENCE){
            let peer_w=145;let title_w=120;let btn=(cw-peer_w-title_w-30)/4;
            place(self.manager_peer,x,212,peer_w,260);place(self.ssd_title,x+peer_w+8,212,title_w,260);
            place(self.manager_titles_btn,x+peer_w+title_w+16,212,btn-5,33);
            place(self.manager_apply,x+peer_w+title_w+16+btn,212,btn-5,33);
            place(self.manager_home_refresh,x+peer_w+title_w+16+btn*2,212,btn-5,33);
            place(self.manager_refresh,x+peer_w+title_w+16+btn*3,212,btn-5,33);
            place(self.manager_launch,x,251,140,33);
            place(self.manager_stop_game,x+148,251,140,33);
            place(self.game_status_label,x+298,252,(cw-298).max(100),32);
            place(self.manager_status,x,288,cw,26);top=318;
        }
        if self.current_page==SETTINGS{
            // Preserve all fourteen real settings; order follows the web categories.
            let col=(cw-12)/3;
            for(i,f)in self.server_fields.iter().enumerate(){self.field_layout(f,x+(i%3)as i32*col,211-offset+(i/3)as i32*63,col);}
            let y=211+((self.server_fields.len()+2)/3)as i32*63+4;
            place(self.server_save,x,y,145,32);place(self.server_reload,x+155,y,100,32);top=y+42;
        }
        if self.current_page==PS5{
            place(self.ssd_load,x,318,155,32);place(self.ssd_save,x+165,318,150,32);place(self.ssd_status,x,355,cw,38);
            let col=(cw-12)/4;
            for(i,f)in self.ssd_fields.iter().enumerate(){self.field_layout(f,x+(i%4)as i32*col,396-offset+(i/4)as i32*62,col);}
            top=396+((self.ssd_fields.len()+3)/4)as i32*62+12;
        }
        if self.current_page==LIBRARY{
            let col=(cw-12)/2;
            place(self.library_path,x,212,col,30);place(self.library_alias,x+col+10,212,col-10,30);
            for (i,h) in self.lib_buttons.iter().take(7).enumerate(){place(*h,x+i as i32*(cw/7),249,cw/7-5,32);}
            place(self.roots,x,289,col,145);
            place(self.folder_caption,x+col+10,289,col-10,23);
            place(self.folders,x+col+10,315,col-10,119);
            for(i,h)in self.lib_buttons.iter().skip(7).enumerate(){place(*h,x+col+10+i as i32*(col/3),441,col/3-6,32);}
            top=481;
        }
        if self.current_page==BANANA{
            place(self.manager_peer,x,212,155,260);
            place(self.banana_section,x+165,212,240,240);
            place(self.banana_load,x+415,212,100,32);
            place(self.banana_save,x+525,212,145,32);
            place(self.banana_status,x,252,cw,44);
            let col=(cw-12)/3;
            let fields=&self.banana_fields[self.banana_group];
            for(i,f)in fields.iter().enumerate(){self.field_layout(f,x+(i%3)as i32*col,303-offset+(i/3)as i32*63,col);}
            let y=303+((fields.len()+2)/3)as i32*63+3;
            if self.banana_group==0{
                place(self.banana_browse,x,y,145,32);place(self.banana_test,x+155,y,145,32);top=y+42;
            }else{top=y;}
        }
        if self.current_page==EVENTS{
            place(self.event_filter,x,212,cw-242,32);place(self.event_pause,width-246,212,105,32);
            place(self.event_export,width-132,212,116,32);top=252;
        }
        place(self.detail,x,top,cw,(height-top+offset-14).max(50));
        unsafe{InvalidateRect(self.hwnd,ptr::null(),1);}
    }
    fn show_notice(&mut self,message:&str){
        let page=self.notice_target.unwrap_or(self.current_page);
        self.notices[page]=message.to_owned();
        if self.current_page==page{set(self.notice,message);}
    }
    fn submit(&mut self,job:Job,quiet:bool)->bool{
        if self.busy||!self.online{return false;}
        if self.jobs.try_send(job).is_err(){if !quiet{self.show_notice("Management is busy. Try again.");}return false;}
        if !quiet{self.busy=true;self.pending_notice_page=Some(self.current_page);self.show_notice("Management request in progress…");}
        self.refresh_buttons();
        true
    }
    fn refresh_buttons(&self){
        let ready=self.online&&!self.busy;
        for f in &self.server_fields{self.enable_field(f,ready&&self.config_base.is_some());}
        enabled(self.server_save,ready&&self.config_base.is_some());enabled(self.server_reload,ready&&self.state.is_some());
        for h in &self.lib_buttons{enabled(*h,ready&&self.roots_base.is_some());}
        enabled(self.ssd_title,ready);enabled(self.ssd_load,ready&&!self.ssd_inflight);
        let valid=self.ssd_response.as_ref().is_some_and(|v|v["title_id"].as_str()==Some(text(self.ssd_title).trim()) && v["reader_policy_supported"]==true);
        for f in &self.ssd_fields{self.enable_field(f,ready&&valid);}
        enabled(self.ssd_save,ready&&valid&&self.ssd_dirty&&!self.ssd_inflight);
        let peer=text(self.manager_peer);let title=text(self.ssd_title);
        let peer_ready=ready&&self.manager_peers.contains(&peer);
        enabled(self.manager_peer,ready);
        let banana_ready=peer_ready&&self.banana_live&&self.banana_peer.as_ref()==Some(&peer)&&self.banana_snapshot.is_some();
        enabled(self.banana_section,!self.busy&&!self.banana_inflight);
        enabled(self.banana_load,peer_ready&&!self.banana_inflight);
        enabled(self.banana_save,banana_ready&&!self.banana_inflight&&self.banana_dirty());
        enabled(self.banana_browse,banana_ready&&!self.banana_inflight&&!self.banana_dirty());
        enabled(self.banana_test,banana_ready&&!self.banana_inflight&&!self.banana_dirty());
        for group in &self.banana_fields{for f in group{self.enable_field(f,banana_ready);}}
        enabled(self.manager_titles_btn,peer_ready);enabled(self.manager_refresh,peer_ready);
        let title_ready=peer_ready&&!self.ssd_dirty&&self.manager_title_peer.as_ref()==Some(&peer)&&self.manager_titles.contains(&title);
        enabled(self.manager_apply,ready);enabled(self.manager_home_refresh,title_ready);
        let observed=self.game_state["running"].as_array();
        let monitor=self.game_state["available"]==true&&self.game_state["monitor_ready"]==true;
        enabled(self.manager_launch,title_ready&&monitor&&self.game_state["starting"]==false&&observed.is_some_and(|a|a.is_empty()));
        enabled(self.manager_stop_game,peer_ready&&monitor&&self.manager_title_peer.as_ref()==Some(&peer)&&self.manager_titles.contains(&title)&&observed.is_some_and(|a|a.iter().any(|v|v.as_str()==Some(title.as_str()))));
    }
    fn enable_field(&self,f:&Field,ready:bool){
        enabled(f.input,ready);
        if !f.minus.is_null(){enabled(f.minus,ready);enabled(f.plus,ready);}

    }
    fn config_dirty(&self)->bool{self.config_base.as_ref().is_some_and(|base|self.read_fields(&self.server_fields,base,false).map_or(true,|v|v!=*base))}
    fn fill_fields(fields:&[Field],v:&Value,ssd:bool){
        for f in fields{if f.boolean{set_check(f.input,if ssd{v[f.key]==1}else{v[f.key]==true});}
            else if f.key=="allowed"{set(f.input,&v[f.key].as_array().map(|a|a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default());}
            else if f.choice{choose(f.input,&model::value_text(&v[f.key]));}
            else{set(f.input,&model::value_text(&v[f.key]));}}
    }
    fn read_fields(&self,fields:&[Field],base:&Value,ssd:bool)->Result<Value,String>{
        let mut v=base.clone();
        for f in fields{
            let raw=text(f.input);let t=raw.trim();
            v[f.key]=if f.boolean{if ssd{json!(u8::from(check(f.input)))}else{json!(check(f.input))}}
                else if f.key=="allowed"{json!(t.split(|c:char|c==','||c.is_whitespace()).filter(|x|!x.is_empty()).collect::<Vec<_>>())}
                else if matches!(f.key,"bind"|"telemetry_mode"){json!(t)}
                else{json!(t.parse::<u64>().map_err(|_|format!("{} requires a nonnegative integer",f.key))?)};
        }Ok(v)
    }
    fn banana_draft(&self)->Result<Value,String>{
        let snapshot=self.banana_snapshot.as_ref().ok_or("Load Banana Drive settings first.")?;
        let base=model::banana_value(snapshot,self.banana_group);
        let mut draft=base.clone();
        for f in &self.banana_fields[self.banana_group]{
            let raw=text(f.input);
            draft[f.key]=if f.boolean{
                if self.banana_group==2{json!(u8::from(check(f.input)))}else{json!(check(f.input))}
            }else if matches!(f.key,"host"|"root"){json!(raw.trim())}
            else{json!(raw.trim().parse::<u64>().map_err(|_|format!("{} requires a whole number",f.key))?)};
        }
        Ok(draft)
    }
    fn banana_dirty(&self)->bool{
        self.banana_snapshot.as_ref().is_some_and(|base|self.banana_draft().map_or(true,|v|v!=*model::banana_value(base,self.banana_group)))
    }
    fn banana_fill(&self){
        if let Some(snapshot)=&self.banana_snapshot{
            for(i,fields)in self.banana_fields.iter().enumerate(){
                Self::fill_fields(fields,model::banana_value(snapshot,i),i==2);
            }
        }
    }
    fn banana_reset(&mut self){
        self.banana_snapshot=None;self.banana_peer=None;self.banana_live=false;self.banana_next=Instant::now();
        set(self.banana_status,"Read the selected PS5 before editing.");
    }
    fn banana_accept(&mut self,peer:String,snapshot:Value){
        let changed=self.banana_snapshot.as_ref()!=Some(&snapshot)||self.banana_peer.as_ref()!=Some(&peer);
        let recovered=!self.banana_live;
        self.banana_peer=Some(peer);self.banana_snapshot=Some(snapshot);self.banana_live=true;
        if changed{self.banana_fill();}
        if changed||recovered{set(self.banana_status,"Saved console settings. Edits are applied only after Save section.");}
    }
    fn set_config(&mut self,v:Value){Self::fill_fields(&self.server_fields,&v,false);self.config_base=Some(v);}
    fn set_roots(&mut self,v:Value){self.roots_draft=v.as_array().cloned().unwrap_or_default();self.roots_base=Some(v);self.render_roots();}
    fn render_roots(&self){list(self.roots,self.roots_draft.iter().map(|r|format!("{}  ·  {}",r["alias"].as_str().filter(|s|!s.is_empty()).unwrap_or("Default"),model::value_text(&r["path"]))));}
    fn set_ssd(&mut self,v:Value){
        let source=if v["settings"].is_object(){"Saved title policy"}else if v["defaults"].is_object(){"Inherited default policy"}else{"No server policy; draft only"};
        let conflict=if v["conflict"]==true{"Conflict: latest policy reloaded. "}else{""};
        set(self.ssd_status,&format!("{conflict}{source}. Revision {}. Close the game and refresh Home to apply; actual readers shown below.",v["revision"]));
        Self::fill_fields(&self.ssd_fields,&model::saved_reader_values(&v),true);
        self.ssd_response=Some(v);self.ssd_dirty=false;
    }
    fn tick(&mut self){
        if self.stopping.load(Ordering::Acquire){unsafe{DestroyWindow(self.hwnd);}return;}
        let snapshot=self.snapshot.lock().ok().and_then(|mut slot|slot.take());
        if let Some(result)=snapshot{
            match result{Ok(v)=>{
                self.online=true;self.history.push(Some(&v),Instant::now());
                set(self.status,&format!("DATA {}  ·  Management 18774  ·  CONTROL {}",model::value_text(&v["running"]["port"]),if v["control_available"]==true{"18775"}else{"Unavailable"}));
                if !self.busy&&!self.config_dirty()&&self.config_base.as_ref()!=Some(&v["settings"]){self.set_config(v["settings"].clone());}
                if !self.busy&&self.roots_base.as_ref().is_none_or(|b|*b==json!(self.roots_draft))&&self.roots_base.as_ref()!=Some(&v["settings"]["roots"]){self.set_roots(v["settings"]["roots"].clone());}
                if !self.event_paused{self.last_events=v["stats"]["log"].as_array().map(|a|a.iter().rev().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();}
                let peers=model::manager_peers(&v["running"]);
                if peers!=self.manager_peers{let previous=text(self.manager_peer);choices(self.manager_peer,&peers,&previous);self.manager_peers=peers;
                    if text(self.manager_peer)!=previous{self.banana_reset();self.manager_title_peer=None;self.manager_titles.clear();self.manager_queue=Value::Null;self.game_state=Value::Null;set(self.game_status_label,"Game status not checked");}}
                self.state=Some(v);
            },Err(e)=>{self.online=false;self.history.push(None,Instant::now());set(self.status,&format!("Management unavailable: {e}"));}}
        }
        if let Some(target)=self.live_target.clone(){
            if self.online{
                if let Some(r)=self.state.as_ref().and_then(model::live_report).filter(|r|model::same_live(r,&target)).cloned(){
                    if let Some((id,sent))=self.live_pending.clone(){
                        match r["ack_state"].as_u64(){
                            Some(n @ 3..=6) if r["ack_id"].as_str()==Some(id.as_str())=>{
                                self.live_pending=None;
                                if n==3{Self::fill_fields(&self.ssd_fields,&model::live_reader_values(&r),true);self.ssd_dirty=false;self.live_target=Some(r.clone());}
                                set(self.ssd_status,if n==3{"Applied — confirmed by PS5."}else{"PS5 rejected or cancelled the change. Review and retry."});
                            }
                            _ if sent.elapsed()>Duration::from_secs(8)=>{
                                self.live_pending=None;
                                set(self.ssd_status,"No matching acknowledgement. Reload live tuning before retrying.");
                                self.live_target=None;self.ssd_response=None;self.ssd_dirty=false;set(self.ssd_save,"Save reader policy");
                            }
                            _=>{}
                        }
                    }else if !self.ssd_dirty&&model::live_reader_values(&r)!=model::live_reader_values(&target){
                        Self::fill_fields(&self.ssd_fields,&model::live_reader_values(&r),true);self.ssd_dirty=false;self.live_target=Some(r.clone());
                    }
                }else{
                    if self.live_pending.as_ref().is_some_and(|(_,sent)|sent.elapsed()>Duration::from_secs(8)){
                        self.live_pending=None;
                    }
                    set(self.ssd_status,"Original live session is no longer available. Reload live tuning.");
                }
            }
        }
        while let Ok((kind,result))=self.replies.try_recv(){
            let game_poll=matches!(&kind,ResultKind::Manager(_,model::ManagerAction::GameStatus));
            let banana_read=matches!(&kind,ResultKind::Manager(_,model::ManagerAction::BananaRead(_)));
            let banana_job=matches!(&kind,ResultKind::Manager(_,model::ManagerAction::BananaRead(_)|model::ManagerAction::BananaSave(..)|model::ManagerAction::BananaBrowse|model::ManagerAction::BananaTest));
            let quiet=matches!(&kind,ResultKind::Ssd(_,true)|ResultKind::Manager(_,model::ManagerAction::BananaRead(true)))||game_poll;
            if banana_job{self.banana_inflight=false;}
            if banana_read&&result.is_err(){
                if let ResultKind::Manager(peer,_) = &kind{
                    if text(self.manager_peer)==*peer{self.banana_live=false;set(self.banana_status,"Console settings unavailable. Reload to reconnect.");}
                }
            }
            if game_poll{self.game_poll=false;}
            if let ResultKind::Manager(peer,model::ManagerAction::GameStatus)=&kind{
                if text(self.manager_peer)==*peer&&result.is_err(){self.game_state=Value::Null;set(self.game_status_label,"Game status unavailable");}
            }
            if let ResultKind::Ssd(_,_) = &kind {self.ssd_inflight=false;}
            if !quiet{self.busy=false;self.notice_target=self.pending_notice_page.take();}
            match result{Ok(v)=>match kind{
                ResultKind::Config(keys)=>{
                    if keys.len()==1 && keys[0]=="roots" {self.set_roots(v["roots"].clone());}
                    else {self.set_config(v.clone());}
                    self.show_notice("Saved. Running settings and pending restart/scan status refresh automatically.");
                }
                ResultKind::Scan=>self.show_notice(if v["started"]==true{"Scan started."}else{"Scan already running."}),
                ResultKind::Clear=>self.show_notice("RAM cache cleared."),
                ResultKind::Browse=>{
                    self.folder_result=v;
                    list(self.folders,self.folder_result["entries"].as_array().into_iter().flatten().map(|f|model::value_text(&f["path"])));
                    let caption=self.folder_result["path"].as_str().map(|p|format!("Folder: {p}")).unwrap_or_else(||"Available drives / filesystem roots".into());
                    set(self.folder_caption,&caption);
                    self.show_notice(if self.folder_result["truncated"]==true{"Folder list truncated."}
                        else if self.folder_result["entries"].as_array().is_some_and(|a|a.is_empty()){"No subfolders. The selected folder can still be used."}
                        else{"Select a folder, Add / update, then Save roots."});
                },
                ResultKind::Manager(peer,action)=>{
                    if text(self.manager_peer)!=peer{self.notice_target=None;continue;}
                    match action{
                        model::ManagerAction::BananaRead(quiet)=>{
                            if !quiet{
                                self.banana_accept(peer,v);
                                self.banana_fill();
                            }else if !self.banana_dirty(){self.banana_accept(peer,v);}
                        }
                        model::ManagerAction::BananaSave(section,_,_)=>{
                            if let Some(base)=&mut self.banana_snapshot{
                                base[if section==2{"storage"}else{"network"}]=v["saved"].clone();
                            }
                            self.banana_live=true;self.banana_fill();
                            let message=if section==0{"Saved on PS5. Check connection; other panels refresh on their next read."}
                                else{"Saved on PS5. Runtime changes apply on the next appropriate Home refresh / install; server reader policy stays authoritative."};
                            set(self.banana_status,message);self.show_notice(message);
                        }
                        model::ManagerAction::BananaBrowse=>{
                            if let Some(f)=self.banana_fields[0].iter().find(|f|f.key=="root"){
                                let old=text(f.input);
                                let mut values=vec![String::new()];
                                if let Some(base)=&self.banana_snapshot{
                                    if let Some(root)=base["network"]["root"].as_str(){
                                        if !root.is_empty(){values.push(root.to_owned());}
                                        if let Some((parent,_))=root.rsplit_once('/'){values.push(parent.to_owned());}
                                    }
                                }
                                values.extend(v["folders"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
                                values.push(old.clone());values.sort();values.dedup();
                                choices(f.input,&values,&old);
                            }
                            self.show_notice("Choose an advertised source filter, then Save section.");
                        }
                        model::ManagerAction::BananaTest=>{
                            if v["connected"]==true{
                                self.show_notice(&format!("PS5 server connection verified: {} ms",model::value_text(&v["ms"])));
                            }else{self.show_notice("PS5 did not verify a server connection.");}
                        }
                        model::ManagerAction::GameStatus=>{
                            self.game_state=v;
                            let observed=self.game_state["running"].as_array().map(|a|
                                a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                            let status=if self.game_state["monitor_ready"]!=true{"Activity monitor unavailable".into()}
                                else if !observed.is_empty(){format!("Observed running: {observed}")}
                                else if self.game_state["starting"]==true{"Launch pending".into()}
                                else{"No observed game running".into()};
                            set(self.game_status_label,&status);
                        }
                        model::ManagerAction::Titles=>{
                            let titles=v["games"].as_array().into_iter().flatten()
                                .filter(|g|g["status"]=="installed"&&g["ownership"]["state"]=="network"&&g["ownership"]["home"]==true&&g["ownership"]["mount"]=="mounted")
                                .filter_map(|g|g["title_id"].as_str()).filter(|t|model::valid_preparation_title(t))
                                .map(str::to_owned).collect::<std::collections::BTreeSet<_>>();
                            self.manager_titles=titles.into_iter().collect();self.manager_title_peer=Some(peer);
                            let mut values=vec!["default".into()];values.extend(self.manager_titles.iter().cloned());
                            let old=text(self.ssd_title);
                            if self.ssd_dirty&&!values.contains(&old){values.push(old.clone());}
                            choices(self.ssd_title,&values,&old);
                            set(self.manager_status,&format!("{} installed network titles. Select one to apply its plan.",self.manager_titles.len()));
                            self.show_notice("PS5 titles loaded.");
                        }
                        model::ManagerAction::Status=>{
                            self.game_state=v["game_control"].clone();self.manager_queue=v;
                            let active=self.manager_queue["active"]["title_id"].as_str().unwrap_or("idle");
                            set(self.manager_status,&format!("PS5 preparation: {active} · pending {}",model::value_text(&self.manager_queue["pending"])));
                            let gc=&self.manager_queue["game_control"];
                            self.show_notice(&format!("PS5 running titles: {} · launch pending: {}",
                                model::value_text(&gc["running"]),model::value_text(&gc["starting"])));
                        }
                        model::ManagerAction::Apply(title)=>{
                            self.manager_queue=Value::Null;
                            set(self.manager_status,&format!("{title}: preparation queued. Read status to see verified progress."));
                            self.show_notice("PS5 accepted preparation. This is not a copy completion.");
                        }
                        model::ManagerAction::Launch(title)|model::ManagerAction::StopGame(title)=>{
                            self.manager_queue=Value::Null;self.game_state=Value::Null;self.next_game_status=Instant::now();
                            set(self.manager_status,&format!("{title}: {}",v["message"].as_str().unwrap_or("Request accepted; read status.")));
                            self.show_notice("System request accepted. Read status for observed running/exit state.");
                        }
                        model::ManagerAction::RefreshHome(title,_)=>{
                            self.manager_queue=Value::Null;
                            set(self.manager_status,&format!("{title}: Home refresh queued. Wait for idle console."));
                            self.show_notice("PS5 accepted refresh request. Read status for result.");
                        }
                    }
                }
                ResultKind::LiveApply=>{
                    if v["queued"]==true{
                        if let Some(id)=v["command_id"].as_str(){
                            self.live_pending=Some((id.to_owned(),Instant::now()));
                            set(self.ssd_status,"Queued, waiting for PS5 acknowledgement.");
                        }
                    }
                }
                ResultKind::Ssd(title,quiet)=>{
                    if self.live_target.is_none()&&title==text(self.ssd_title).trim()&&v["title_id"].as_str()==Some(title.as_str())&&(!quiet||!self.ssd_dirty){
                        let new=model::policy_signature(&v);
                        let message=v["native_home_refresh_message"].as_str().map(str::to_owned);
                        if !quiet||self.ssd_response.as_ref().map(model::policy_signature)!=Some(new){self.set_ssd(v);}
                        if !quiet{self.show_notice(message.as_deref().unwrap_or("Server policy loaded. Running settings are not inferred from saved settings."));}
                    }
                }
            },Err(e)=>if !quiet{self.show_notice(&e);}}
            self.notice_target=None;
        }
        if self.current_page==BANANA&&self.online&&!self.busy&&!self.banana_inflight&&!self.banana_dirty()
            &&Instant::now()>=self.banana_next&&unsafe{IsWindowVisible(self.hwnd)}!=0&&unsafe{IsIconic(self.hwnd)}==0{
            self.banana_next=Instant::now()+Duration::from_secs(2);
            let peer=text(self.manager_peer);
            if self.manager_peers.contains(&peer){
                self.banana_inflight=self.submit(Job::Manager(peer,model::ManagerAction::BananaRead(true)),true);
            }
        }
        if matches!(self.current_page,PS5|INTELLIGENCE)&&self.online&&!self.busy&&!self.game_poll
            &&Instant::now()>=self.next_game_status&&unsafe{IsWindowVisible(self.hwnd)}!=0&&unsafe{IsIconic(self.hwnd)}==0 {
            self.next_game_status=Instant::now()+Duration::from_secs(2);
            let peer=text(self.manager_peer);
            if self.manager_peers.contains(&peer){self.game_poll=self.submit(Job::Manager(peer,model::ManagerAction::GameStatus),true);}
        }
        if self.current_page==PS5&&self.live_target.is_none()&&self.online&&!self.busy&&!self.ssd_dirty&&!self.ssd_inflight
            &&Instant::now()>=self.next_policy&&unsafe{IsWindowVisible(self.hwnd)}!=0&&unsafe{IsIconic(self.hwnd)}==0{
            self.next_policy=Instant::now()+Duration::from_secs(5);
            let title=text(self.ssd_title).trim().to_owned();
            // Load the selected/default policy even when there is no active game.
            if !title.is_empty() {
                let initial=!self.ssd_response.as_ref().is_some_and(|v|v["title_id"]==title);
                self.ssd_inflight=self.submit(Job::GetSsd(title,!initial),!initial);
            }
        }
        self.refresh_buttons();self.render();
    }
    fn render(&mut self){
        let events=self.event_text();
        let state=if self.online{self.state.as_ref()}else{None};
        self.blocks=view::blocks(self.current_page,state,&self.history,self.graph_latency,&events,&self.manager_queue);
        self.update_scroll();
        unsafe{InvalidateRect(self.detail,ptr::null(),0);InvalidateRect(self.hwnd,ptr::null(),0);}
    }
    fn update_scroll(&mut self){
        let mut r:RECT=unsafe{mem::zeroed()};unsafe{GetClientRect(self.detail,&mut r);}
        self.scroll_max=(view::document_height(&self.blocks)-(r.bottom-r.top)).max(0);
        self.scroll=self.scroll.clamp(0,self.scroll_max);
        unsafe{SetScrollRange(self.detail,SB_VERT,0,self.scroll_max,1);SetScrollPos(self.detail,SB_VERT,self.scroll,1);}
    }
    fn scroll_to(&mut self,position:i32){
        self.scroll=position.clamp(0,self.scroll_max);
        unsafe{SetScrollPos(self.detail,SB_VERT,self.scroll,1);InvalidateRect(self.detail,ptr::null(),0);}
    }
    fn event_text(&self)->String{
        let filter=text(self.event_filter).to_lowercase();
        self.last_events.iter().filter(|s|s.to_lowercase().contains(&filter)).map(|s|format!("{s}\r\n")).collect()
    }
    fn command(&mut self,id:usize,code:u32){
        if id==NAV&&code==LBN_SELCHANGE as u32{if let Some(i)=selected(self.nav){self.page(i);}return;}
        if id==SSD_TITLE&&code==COMBO_CHANGE{
            if self.live_target.is_some(){return;}
            if self.ssd_dirty {
                if !confirm(self.hwnd,"Discard unsaved title policy edits?") {
                    if let Some(old)=self.ssd_response.as_ref().and_then(|v|v["title_id"].as_str()){choose(self.ssd_title,old);}
                    return;
                }
                self.ssd_dirty=false;
                if let Some(old)=self.ssd_response.clone(){self.set_ssd(old);}
            }
            self.refresh_buttons();return;
        }
        if id>=SSD_FIELD&&id<SSD_FIELD+self.ssd_fields.len(){
            if code==EN_CHANGE as u32||code==COMBO_CHANGE||code==BN_CLICKED as u32{self.ssd_dirty=true;self.refresh_buttons();}return;
        }
        if id==BANANA_SECTION&&code==COMBO_CHANGE{
            let old=self.banana_group;
            let next=model::BANANA_SECTIONS.iter().position(|v|*v==text(self.banana_section)).unwrap_or(old);
            if self.banana_dirty()&&!confirm(self.hwnd,"Discard unsaved Banana Drive section edits?"){
                choose(self.banana_section,model::BANANA_SECTIONS[old]);return;
            }
            self.banana_fill();self.banana_group=next;self.page(BANANA);self.refresh_buttons();return;
        }
        if id==MANAGER_PEER&&code==COMBO_CHANGE{
            if self.banana_dirty()&&!confirm(self.hwnd,"Discard unsaved Banana Drive edits before changing PS5?"){
                if let Some(peer)=&self.banana_peer{choose(self.manager_peer,peer);}return;
            }
            self.banana_reset();self.manager_title_peer=None;self.manager_titles.clear();self.manager_queue=Value::Null;self.game_state=Value::Null;set(self.game_status_label,"Game status not checked");
            set(self.manager_status,"PS5 changed. Load installed titles before applying a plan.");self.refresh_buttons();return;
        }
        if id>=FIELD_DEC+SERVER_FIELD&&id<FIELD_INC+BANANA_FIELD+96{
            let (base,up)=if id>=FIELD_INC{(id-FIELD_INC,true)}else{(id-FIELD_DEC,false)};
            let field=if (SERVER_FIELD..SERVER_FIELD+self.server_fields.len()).contains(&base){self.server_fields.get(base-SERVER_FIELD)}
                else if (SSD_FIELD..SSD_FIELD+self.ssd_fields.len()).contains(&base){self.ssd_fields.get(base-SSD_FIELD)}
                else if (BANANA_FIELD..BANANA_FIELD+96).contains(&base){self.banana_fields.get((base-BANANA_FIELD)/32).and_then(|g|g.get((base-BANANA_FIELD)%32))}else{None};
            if let Some(f)=field{if let Some((lo,hi))=f.range{if let Ok(current)=text(f.input).parse::<u64>(){
                let next=(if up{current.saturating_add(1)}else{current.saturating_sub(1)}).clamp(lo,hi);
                choose(f.input,&next.to_string());if (SSD_FIELD..SSD_FIELD+self.ssd_fields.len()).contains(&base){self.ssd_dirty=true;}
            }}}
            self.refresh_buttons();return;
        }
        if id==EVENT_FILTER&&code==EN_CHANGE as u32{self.render();return;}
        if self.busy&&!matches!(id,STOP|TRAY_SHOW|GRAPH_TYPE|EVENT_PAUSE|EVENT_EXPORT){return;}
        match id{
            STOP|TRAY_SHOW=>{if id==TRAY_SHOW{unsafe{ShowWindow(self.hwnd,SW_RESTORE);SetForegroundWindow(self.hwnd);}}else{self.stop();}}
            RESTART=>self.restart(),
            BANANA_LOAD=>{
                if !self.banana_dirty()||confirm(self.hwnd,"Reload and discard unsaved Banana Drive edits?"){
                    let peer=text(self.manager_peer);
                    if !self.banana_inflight{self.banana_inflight=self.submit(Job::Manager(peer,model::ManagerAction::BananaRead(false)),false);}
                }
            }
            BANANA_SAVE=>{
                let peer=text(self.manager_peer);
                if self.banana_peer.as_ref()==Some(&peer)&&self.banana_live&&!self.banana_inflight{
                    match self.banana_draft(){
                        Ok(draft)=>if let Some(snapshot)=&self.banana_snapshot{
                            let base=model::banana_value(snapshot,self.banana_group).clone();
                            if base!=draft{
                                self.banana_inflight=self.submit(Job::Manager(peer,model::ManagerAction::BananaSave(self.banana_group,base,draft)),false);
                            }
                        },
                        Err(e)=>self.show_notice(&e)
                    }
                }
            }
            BANANA_BROWSE|BANANA_TEST=>{
                let peer=text(self.manager_peer);
                if self.banana_peer.as_ref()==Some(&peer)&&!self.banana_inflight{
                    self.banana_inflight=self.submit(Job::Manager(peer,if id==BANANA_BROWSE{model::ManagerAction::BananaBrowse}else{model::ManagerAction::BananaTest}),false);
                }
            }
            MANAGER_TITLES=>{self.submit(Job::Manager(text(self.manager_peer),model::ManagerAction::Titles),false);}
            MANAGER_REFRESH=>{self.submit(Job::Manager(text(self.manager_peer),model::ManagerAction::Status),false);}
            MANAGER_LAUNCH|MANAGER_STOP_GAME=>{
                let peer=text(self.manager_peer);let title=text(self.ssd_title);
                let launch=id==MANAGER_LAUNCH;
                if self.manager_title_peer.as_ref()==Some(&peer)&&self.manager_titles.contains(&title)&&(!launch||!self.ssd_dirty){
                    if launch||confirm(self.hwnd,&format!("Close {title} on PS5 {peer}? Unsaved progress may be lost.")){
                        self.submit(Job::Manager(peer,if launch{model::ManagerAction::Launch(title)}else{model::ManagerAction::StopGame(title)}),false);
                    }
                }
            }
            MANAGER_HOME_REFRESH=>{
                let peer=text(self.manager_peer);let title=text(self.ssd_title);
                if !self.ssd_dirty&&self.manager_title_peer.as_ref()==Some(&peer)&&self.manager_titles.contains(&title)&&confirm(self.hwnd,"Queue a Home refresh for this installed title? The console must be idle."){
                    self.submit(Job::Manager(peer,model::ManagerAction::RefreshHome(title,false)),false);
                }
            }
            MANAGER_APPLY=>{
                self.page(IO);
            }
            GRAPH_TYPE=>{self.graph_latency=!self.graph_latency;set(self.graph_button,if self.graph_latency{"Show throughput"}else{"Show latency"});self.render();}
            LOAD_SERVER=>{if !self.config_dirty()||confirm(self.hwnd,"Discard unsaved server settings?"){if let Some(v)=self.state.as_ref().map(|v|v["settings"].clone()){self.set_config(v);}}}
            SAVE_SERVER=>{if let Some(base)=self.config_base.clone(){match self.read_fields(&self.server_fields,&base,false){
                Ok(draft)=>{self.submit(Job::Config(base,draft,model::SERVER_FIELDS.iter().map(|(k,_,_)|*k).collect()),false);},Err(e)=>self.show_notice(&e)}}}
            NEW_ROOT=>{unsafe{SendMessageW(self.roots,LB_SETCURSEL,usize::MAX,0);}set(self.library_path,"");set(self.library_alias,"");}
            RELOAD_ROOTS=>{if self.roots_base.as_ref()==Some(&json!(self.roots_draft))||confirm(self.hwnd,"Discard unsaved root edits?"){
                if let Some(v)=self.state.as_ref().map(|v|v["settings"]["roots"].clone()){self.set_roots(v);}
            }}
            ADD_ROOT=>{let path=text(self.library_path);let alias=text(self.library_alias);if path.trim().is_empty(){self.show_notice("Choose or enter a folder path.");return;}
                let value=json!({"path":path.trim(),"alias":alias.trim()});
                if let Some(i)=selected(self.roots){if i<self.roots_draft.len(){self.roots_draft[i]=value;}}
                else{self.roots_draft.push(value);}self.render_roots();self.show_notice("Folder draft changed. Save roots then Scan.");}
            REMOVE_ROOT=>{if let Some(i)=selected(self.roots){if i<self.roots_draft.len(){self.roots_draft.remove(i);self.render_roots();}}}
            ROOT_LIST if code==LBN_SELCHANGE as u32=>{if let Some(r)=selected(self.roots).and_then(|i|self.roots_draft.get(i)){set(self.library_path,r["path"].as_str().unwrap_or(""));set(self.library_alias,r["alias"].as_str().unwrap_or(""));}}
            SAVE_ROOTS=>{if let (Some(base),Some(roots))=(self.config_base.clone(),self.roots_base.clone()){let mut baseline=base;baseline["roots"]=roots;let mut draft=baseline.clone();draft["roots"]=json!(self.roots_draft);self.submit(Job::Config(baseline,draft,vec!["roots"]),false);}}
            SCAN=>{if self.roots_base.as_ref()!=Some(&json!(self.roots_draft)){self.show_notice("Save or discard root draft before Scan.");}else{self.submit(Job::Scan,false);}}
            CLEAR=>{if confirm(self.hwnd,"Clear the server RAM cache? Active reads may refill it."){self.submit(Job::Clear,false);}}
            BROWSE=>{
                match pick_folder(self.hwnd){
                    Ok(Some(path))=>{
                        set(self.library_path,&path);
                        self.folder_result=Value::Null;list(self.folders,std::iter::empty::<String>());
                        set(self.folder_caption,"Loading selected folder…");
                        if !self.submit(Job::Browse(Some(path)),false){
                            self.show_notice("Folder selected. Add / update, then Save roots to apply.");
                        }
                    },
                    Ok(None)=>{},
                    Err(e)=>{
                        self.show_notice(&format!("Folder picker unavailable: {e}. Use the folder list."));
                        self.submit(Job::Browse(None),false);
                    }
                }
            }
            PARENT=>{let path=self.folder_result["parent"].as_str().map(str::to_owned);self.submit(Job::Browse(path),false);}
            BROWSE_LIST if code==LBN_DBLCLK as u32=>{if let Some(path)=selected(self.folders).and_then(|i|self.folder_result["entries"].get(i)).and_then(|v|v["path"].as_str()).map(str::to_owned){self.submit(Job::Browse(Some(path)),false);}}
            USE_FOLDER=>{if let Some(path)=selected(self.folders).and_then(|i|self.folder_result["entries"].get(i)).and_then(|v|v["path"].as_str()).or_else(||self.folder_result["path"].as_str()){set(self.library_path,path);self.show_notice("Folder selected. Add / update, then Save roots.");}}
            SSD_LOAD=>{if self.live_pending.is_some(){return;}if self.ssd_dirty&&!confirm(self.hwnd,"Discard unsaved title policy edits?"){return;}self.live_target=None;self.ssd_dirty=false;set(self.ssd_save,"Save reader policy");let title=text(self.ssd_title).trim().to_owned();if !self.ssd_inflight{self.ssd_inflight=self.submit(Job::GetSsd(title,false),false);}}
            SSD_SAVE=>{if self.ssd_inflight||self.live_pending.is_some(){return;}
                if let Some(v)=&self.ssd_response{
                let title=text(self.ssd_title).trim().to_owned();if v["title_id"]!=title{return;}
                if let Some(rev)=v["revision"].as_u64().and_then(|n|u32::try_from(n).ok()){match self.read_fields(&self.ssd_fields,&model::saved_reader_values(v),true){
                    Ok(reader)=>{
                        let n=|k:&str| reader[k].as_u64().unwrap_or(0);
                        if n("lanes")+n("usb_reader")*n("usb_lanes")+n("usb2_reader")*n("usb2_lanes")>10 {
                            self.show_notice("Reduce enabled readers to 10 total.");return;
                        }
                        if n("lan_batch_mib")>n("lan_batch_windows"){
                            self.show_notice("Increase LAN windows to match LAN MiB.");return;
                        }
                        for (enabled,adaptive,initial,max,windows,msg) in [
                            ("usb_reader","adaptive","usb1_initial_mib","usb1_max_mib","usb_batch_windows","Increase USB 1 windows or lower its target."),
                            ("usb2_reader","usb2_adaptive","usb2_initial_mib","usb2_max_mib","usb2_batch_windows","Increase USB 2 windows or lower its target.")
                        ] {
                            if n(enabled)!=0 && n(if n(adaptive)!=0 {max}else{initial})>n(windows){
                                self.show_notice(msg);return;
                            }
                        }
                        let policy=model::with_saved_readers(v,reader);
                        let peer=text(self.manager_peer);
                        let refresh=if policy!=model::policy_values(v)&&self.manager_title_peer.as_ref()==Some(&peer)&&self.manager_titles.contains(&title){Some(peer)}else{None};
                        self.ssd_inflight=self.submit(Job::SaveSsd(title,rev,policy,refresh),false);
                    },Err(e)=>self.show_notice(&e)}}}}
            EVENT_PAUSE=>{self.event_paused=!self.event_paused;set(self.event_pause,if self.event_paused{"Resume"}else{"Pause"});self.render();}
            EVENT_EXPORT=>{let dir=self.config_path.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
                let stamp=SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
                let path=dir.join(format!("monkey-events-{stamp}.txt"));
                match OpenOptions::new().write(true).create_new(true).open(&path).and_then(|mut file|file.write_all(self.event_text().as_bytes())){
                    Ok(_)=>self.show_notice(&format!("Exported {}",path.display())),Err(e)=>self.show_notice(&e.to_string())}}
            _=>{}
        }
        self.refresh_buttons();
    }
    fn stop(&self){if confirm(self.hwnd,"Stop Monkey Network Server and close the application?"){self.stopping.store(true,Ordering::Release);unsafe{DestroyWindow(self.hwnd);}}}
    fn restart(&self){if confirm(self.hwnd,"Restart Monkey Network Server to apply saved restart-required settings? Active connections will be interrupted."){
        RESTART_REQUESTED.store(true,Ordering::Release);self.stopping.store(true,Ordering::Release);unsafe{DestroyWindow(self.hwnd);}
    }}
    fn tray_message(&self,lparam:LPARAM){unsafe{
        match lparam as u32{
            WM_LBUTTONUP|WM_LBUTTONDBLCLK=>{ShowWindow(self.hwnd,SW_RESTORE);SetForegroundWindow(self.hwnd);}
            WM_RBUTTONUP=>{
                let menu=CreatePopupMenu();if menu.is_null(){return;}
                AppendMenuW(menu,MF_STRING,TRAY_SHOW,w("Open Monkey Network Server").as_ptr());AppendMenuW(menu,MF_STRING,RESTART,w("Restart server").as_ptr());AppendMenuW(menu,MF_STRING,STOP,w("Stop server and exit").as_ptr());
                let mut pt:POINT=mem::zeroed();GetCursorPos(&mut pt);SetForegroundWindow(self.hwnd);
                let cmd=TrackPopupMenu(menu,TPM_RETURNCMD|TPM_RIGHTBUTTON,pt.x,pt.y,0,self.hwnd,ptr::null()) as usize;
                DestroyMenu(menu);PostMessageW(self.hwnd,WM_NULL,0,0);
                if cmd==STOP{self.stop();}else if cmd==RESTART{self.restart();}else if cmd==TRAY_SHOW{ShowWindow(self.hwnd,SW_RESTORE);}
            }_=>{}
        }
    }}
    fn paint(&self){unsafe{
        let mut ps:PAINTSTRUCT=mem::zeroed();let dc=BeginPaint(self.hwnd,&mut ps);
        let mut r:RECT=mem::zeroed();GetClientRect(self.hwnd,&mut r);
        view::fill(dc,r,view::BG);
        view::brand(dc,&self.theme,r.right,self.state.as_ref().and_then(|v|v["version"].as_str()).unwrap_or("—"),self.online);
        view::line(dc,216,99,216,r.bottom,view::LINE,1);
        EndPaint(self.hwnd,&ps);
    }}
    fn paint_document(&self,hwnd:HWND){unsafe{
        let mut ps:PAINTSTRUCT=mem::zeroed();let dc=BeginPaint(hwnd,&mut ps);let mut r:RECT=mem::zeroed();GetClientRect(hwnd,&mut r);
        let (w,h)=(r.right-r.left,r.bottom-r.top);
        if w>0&&h>0{
            let buffer=CreateCompatibleDC(dc);let bitmap=CreateCompatibleBitmap(dc,w,h);
            if !buffer.is_null()&&!bitmap.is_null(){
                let old=SelectObject(buffer,bitmap);view::draw(buffer,&self.theme,w,h,self.scroll,&self.blocks,&self.history);
                BitBlt(dc,0,0,w,h,buffer,0,0,SRCCOPY);SelectObject(buffer,old);
            }else{view::draw(dc,&self.theme,w,h,self.scroll,&self.blocks,&self.history);}
            if !bitmap.is_null(){DeleteObject(bitmap);}if !buffer.is_null(){DeleteDC(buffer);}
        }
        EndPaint(hwnd,&ps);
    }}

}
impl Drop for App{fn drop(&mut self){self.cancel.store(true,Ordering::Release);if self.tray{self.tray_icon(false);}if let Some(worker)=self.worker.take(){let _=worker.join();}}}

unsafe extern "system" fn wndproc(hwnd:HWND,msg:u32,wp:WPARAM,lp:LPARAM)->LRESULT{
    // Native controls can request colors and owner drawing synchronously
    // while App is mutably borrowed. These messages need no application state.
    if matches!(msg,WM_CTLCOLORSTATIC|WM_CTLCOLOREDIT|WM_CTLCOLORLISTBOX|WM_CTLCOLORBTN|WM_CTLCOLORSCROLLBAR){
        return CONTROL_THEME.with(|theme|unsafe{
            let dc=wp as HDC;
            let nav=msg==WM_CTLCOLORLISTBOX&&GetDlgCtrlID(lp as HWND)==NAV as i32;
            let input=!nav&&matches!(msg,WM_CTLCOLOREDIT|WM_CTLCOLORLISTBOX);
            SetTextColor(dc,view::TEXT);
            SetBkColor(dc,if input{view::INPUT}else{view::BG});
            SetBkMode(dc,OPAQUE as i32);
            if input{theme.input as LRESULT}else{theme.bg as LRESULT}
        });
    }
    if msg==WM_DRAWITEM&&lp!=0{
        return CONTROL_THEME.with(|theme|unsafe{draw_item(theme,&*(lp as *const DrawItem));1});
    }
    // Do not unwind across Win32 or borrow state recursively when native
    // controls send synchronous notifications during programmatic updates.
    let handled=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| APP.with(|cell|{
        let Ok(mut slot)=cell.try_borrow_mut() else{return None;};
        let Some(app)=slot.as_mut() else{return None;};
        if msg==app.taskbar_created&&msg!=0{app.tray_icon(true);return Some(0);}
        match msg{
            WM_SIZE=>{app.layout();app.update_scroll();Some(0)}
            WM_ERASEBKGND=>Some(1),
            WM_COMMAND=>{app.command(wp&0xffff,((wp>>16)&0xffff)as u32);Some(0)}
            WM_TIMER=>{app.tick();Some(0)}
            WM_PAINT=>{app.paint();Some(0)}
            TRAY_MSG=>{app.tray_message(lp);Some(0)}
            WM_CLOSE=>{if app.tray{unsafe{ShowWindow(hwnd,SW_HIDE);}}else{app.stop();}Some(0)}
            WM_QUERYENDSESSION=>Some(1),
            WM_ENDSESSION=>{if wp!=0{app.stopping.store(true,Ordering::Release);unsafe{DestroyWindow(hwnd);}}Some(0)}
            WM_GETMINMAXINFO=>{let m=unsafe{&mut *(lp as *mut MINMAXINFO)};m.ptMinTrackSize.x=1100;m.ptMinTrackSize.y=760;Some(0)}
            _=>None,
        }
    })));
    if msg==WM_DESTROY{unsafe{KillTimer(hwnd,1);PostQuitMessage(0);}return 0;}
    match handled{Ok(Some(v))=>v,Ok(None)=>unsafe{DefWindowProcW(hwnd,msg,wp,lp)},Err(_)=>{unsafe{PostQuitMessage(1);}0}}
}

pub fn start(stopping:Arc<AtomicBool>,config_path:PathBuf)->io::Result<JoinHandle<io::Result<()>>>{
    thread::Builder::new().name("monkey-native-desktop".into()).spawn(move||{
        let result=run(stopping,config_path);
        if let Err(e)=&result{
            error_dialog(&format!("Native desktop failed: {e}. The server continues running."));
        }
        result
    })
}
// Exact Win32 DRAWITEMSTRUCT ABI (UINTs, handles, RECT, ULONG_PTR).
#[repr(C)]
struct DrawItem{ctl_type:u32,ctl_id:u32,item_id:u32,item_action:u32,item_state:u32,hwnd:HWND,dc:HDC,rect:RECT,item_data:usize}
unsafe fn draw_item(theme:&view::Theme,d:&DrawItem){unsafe{
    let selected=d.item_state&1!=0;let disabled=d.item_state&4!=0;
    let r=d.rect;let width=r.right-r.left;let height=r.bottom-r.top;
    if d.ctl_id as usize==NAV{
        view::fill(d.dc,r,view::BG);
        if let Some(name)=PAGES.get(d.item_id as usize){
            if selected{view::box_round(d.dc,view::rect(r.left+1,r.top+2,width-2,height-4),view::PANEL,view::LINE);}
            view::words(d.dc,view::rect(r.left+14,r.top,width-25,height),name,theme.normal,if selected{view::ACCENT}else{view::MUTED},0);
        }
    }else if d.ctl_type==3{ // ODT_COMBOBOX
        let color=if selected{view::PANEL}else{view::INPUT};
        view::fill(d.dc,r,color);
        if d.item_id!=u32::MAX{
            let n=SendMessageW(d.hwnd,COMBO_GET_LEN,d.item_id as usize,0);
            if (0..=65536).contains(&n){
                let mut value=vec![0u16;n as usize+1];
                let copied=SendMessageW(d.hwnd,COMBO_GET_TEXT,d.item_id as usize,value.as_mut_ptr() as LPARAM);
                if copied>=0{
                    let value=String::from_utf16_lossy(&value[..(copied as usize).min(n as usize)]);
                    view::words(d.dc,view::rect(r.left+5,r.top,width-10,height),&value,theme.normal,
                        if selected{view::ACCENT}else if disabled{view::MUTED}else{view::TEXT},0);
                }
            }
        }
    }else{
        view::fill(d.dc,r,view::BG);
        let primary=matches!(d.ctl_id as usize,SAVE_SERVER|SAVE_ROOTS|SSD_SAVE|MANAGER_APPLY);
        let bg=if disabled{view::INPUT}else if primary{view::ACCENT}else{view::PANEL};
        view::box_round(d.dc,r,bg,if selected{view::ACCENT}else{view::LINE});
        view::words(d.dc,r,&text(d.hwnd),theme.normal,if disabled{view::MUTED}else if primary{view::BG}else{view::TEXT},1);
    }
}}
unsafe extern "system" fn document_proc(hwnd:HWND,msg:u32,wp:WPARAM,lp:LPARAM)->LRESULT{
    let result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| APP.with(|cell|{
        let Ok(mut slot)=cell.try_borrow_mut()else{return None;};let Some(a)=slot.as_mut()else{return None;};
        match msg{
            WM_PAINT=>{a.paint_document(hwnd);Some(0)}
            WM_ERASEBKGND=>Some(1),
            WM_LBUTTONDOWN=>{unsafe{SetFocus(hwnd);}Some(0)}
            WM_MOUSEWHEEL=>{let delta=((wp>>16)as u16)as i16 as i32;a.scroll_to(a.scroll-delta*92/120);Some(0)}
            WM_VSCROLL=>{let kind=wp&0xffff;let pos=((wp>>16)&0xffff)as i32;let new=match kind{0=>a.scroll-32,1=>a.scroll+32,2=>a.scroll-300,3=>a.scroll+300,4|5=>pos,6=>0,7=>a.scroll_max,_=>a.scroll};a.scroll_to(new);Some(0)}
            WM_KEYDOWN=>{let new=match wp{0x21=>a.scroll-300,0x22=>a.scroll+300,0x24=>0,0x23=>a.scroll_max,0x26=>a.scroll-32,0x28=>a.scroll+32,_=>return None};a.scroll_to(new);Some(0)}
            _=>None,
        }
    })));
    match result{Ok(Some(v))=>v,Ok(None)=>unsafe{DefWindowProcW(hwnd,msg,wp,lp)},Err(_)=>0}
}
fn run(stopping:Arc<AtomicBool>,config_path:PathBuf)->io::Result<()>{
    unsafe{
        let instance=GetModuleHandleW(ptr::null());
        let class=w("MonkeyNetworkServerDesktop");
        let mut document:WNDCLASSW=mem::zeroed();
        document.lpfnWndProc=Some(document_proc);document.hInstance=instance;document.hCursor=LoadCursorW(ptr::null_mut(),IDC_ARROW);
        let document_class=w("MonkeyNativeDashboard");document.lpszClassName=document_class.as_ptr();
        if RegisterClassW(&document)==0{return Err(last_error());}
        let mut wc:WNDCLASSW=mem::zeroed();
        wc.lpfnWndProc=Some(wndproc);wc.hInstance=instance;wc.hCursor=LoadCursorW(ptr::null_mut(),IDC_ARROW);
        wc.hIcon=LoadIconW(ptr::null_mut(),IDI_APPLICATION);wc.hbrBackground=GetSysColorBrush(COLOR_BTNFACE);wc.lpszClassName=class.as_ptr();
        if RegisterClassW(&wc)==0{return Err(last_error());}
        let hwnd=CreateWindowExW(0,class.as_ptr(),w("Monkey Network Server · Native").as_ptr(),
            WS_OVERLAPPEDWINDOW|WS_CLIPCHILDREN,CW_USEDEFAULT,CW_USEDEFAULT,1280,850,
            ptr::null_mut(),ptr::null_mut(),instance,ptr::null());
        if hwnd.is_null(){return Err(last_error());}
        let mut app=match App::new(hwnd,stopping,config_path){Ok(a)=>a,Err(e)=>{DestroyWindow(hwnd);return Err(e);}};
        app.tray_icon(true);app.page(OVERVIEW);app.refresh_buttons();
        APP.with(|cell|*cell.borrow_mut()=Some(app));
        SetTimer(hwnd,1,500,None);ShowWindow(hwnd,SW_SHOW);UpdateWindow(hwnd);
        detach_private_console();
        let mut msg:MSG=mem::zeroed();
        let mut result=Ok(());
        loop{let n=GetMessageW(&mut msg,ptr::null_mut(),0,0);
            if n==0{if msg.wParam!=0{result=Err(io::Error::other("Native window terminated unexpectedly"));}break;}if n<0{result=Err(last_error());break;}
            TranslateMessage(&msg);DispatchMessageW(&msg);
        }
        APP.with(|cell|{cell.borrow_mut().take();});
        if IsWindow(hwnd)!=0{DestroyWindow(hwnd);}
        result
    }
}
