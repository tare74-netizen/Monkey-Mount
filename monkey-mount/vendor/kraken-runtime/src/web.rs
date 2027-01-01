// Modified by Monkey Incorporate, 2026-12-08 — SourceGuard RC1 management and compatibility integration.
//! Tiny HTTP/1.1 server for the web UI opened in the PS5 browser (Connection: close, no keep-alive).
//! Routes: DESIGN.md "Web API".
use crate::config::{self, Settings};
use crate::scan::{Kind, Packing, Source};
use crate::{cache, register, storage, sys};
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub const PORT: u16 = 18765;
const MAX_REQUEST: usize = 16 << 10;
const LOG_LINES: usize = 100;
pub const MONKEY_VERSION: &str = include_str!("monkey_version.txt");
pub const MONKEY_BUILD_ID: &str = match option_env!("MONKEY_BUILD_ID") { Some(v) => v, None => "local-build" };
const UI: &str = include_str!("ui.html");
fn rendered_ui() -> String {
    UI.replace("__VERSION__", env!("CARGO_PKG_VERSION"))
        .replace("__MONKEY_VERSION__", MONKEY_VERSION)
        .replace("__MONKEY_BUILD_ID__", MONKEY_BUILD_ID)
}
const MONKEY_MASCOT: &[u8] = include_bytes!("../ps5/monkey-mascot.webp");
const APP_ICON: &[u8] = include_bytes!("../ps5/icon0.png");

#[derive(Clone)]
pub struct Game {
    pub src: Source,
    /// "pending" | "checking" | "building" | "ready" | "error" | "duplicate"
    pub status: &'static str,
    pub error: Option<String>,
    pub cache_size: u64,
    pub cache_built: Option<u64>,
}

pub struct State {
    /// The last scan: library games first, then duplicates.
    pub games: Mutex<Vec<Game>>,
    pub settings: Mutex<Settings>,
    /// Title ids to rebuild on the next scan.
    pub forced: Mutex<HashSet<String>>,
    pub retry_home: Mutex<HashSet<String>>,
    /// Explicit Install to Home requests for folder sources only.
    pub folder_install: Mutex<HashSet<String>>,
    pub folder_rebuild: Mutex<HashSet<String>>,
    /// Purge requested: done by the scan loop, so it never races a build.
    pub purge: AtomicBool,
    pub busy: AtomicBool,
    pub engine_stopped: Arc<AtomicBool>,
    pub activity_monitor_ready: Arc<AtomicBool>,
    native_sleep: AtomicBool,
    pub web_accept_errors: AtomicU64,
    pub web_rebinds: AtomicU64,
    pub direct_folders: Arc<Mutex<HashSet<String>>>,
    /// Start-up is waiting for this ("kstuff" or "shadowmount", main::wait_ready); None once ready.
    pub waiting: Mutex<Option<&'static str>>,
    /// Held by the scan loop for a whole pass (scan, purge, build, register); delete takes it.
    pub work: Mutex<()>,
    pub low_space: AtomicBool,
    pub cache_total: Mutex<u64>,
    /// Title ids registered by this run or with a built cache; launch::watch overlays only these.
    pub titles: Arc<Mutex<HashSet<String>>>,
    /// Title ids with a live game session (launch::watch); the scan loop pauses while non-empty.
    pub running: Arc<Mutex<HashSet<String>>>,
    /// Independent, serialized title control; no lock held by the launch watcher.
    title_control: Mutex<()>,
    pub(crate) title_observed: Arc<Mutex<HashSet<String>>>,
    title_start_until: AtomicU64,
    title_last_request: Mutex<Option<serde_json::Value>>,
    rescan: Mutex<bool>,
    wake: Condvar,
}

impl State {
    pub fn new(settings: Settings) -> State {
        State {
            games: Mutex::new(Vec::new()),
            settings: Mutex::new(settings),
            forced: Mutex::new(HashSet::new()),
            retry_home: Mutex::new(HashSet::new()),
            folder_install: Mutex::new(HashSet::new()),
            folder_rebuild: Mutex::new(HashSet::new()),
            purge: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            engine_stopped: Arc::new(AtomicBool::new(false)),
            activity_monitor_ready: Arc::new(AtomicBool::new(false)),
            native_sleep: AtomicBool::new(false),
            web_accept_errors: AtomicU64::new(0),
            web_rebinds: AtomicU64::new(0),
            direct_folders: Arc::new(Mutex::new(HashSet::new())),
            waiting: Mutex::new(None),
            work: Mutex::new(()),
            low_space: AtomicBool::new(false),
            cache_total: Mutex::new(0),
            titles: Arc::new(Mutex::new(HashSet::new())),
            running: Arc::new(Mutex::new(HashSet::new())),
            title_control: Mutex::new(()),
            title_observed: Arc::new(Mutex::new(HashSet::new())),
            title_start_until: AtomicU64::new(0),
            title_last_request: Mutex::new(None),
            rescan: Mutex::new(false),
            wake: Condvar::new(),
        }
    }

    /// Updates the entry of the source at `path` (if still listed).
    pub fn update(&self, path: &Path, f: impl FnOnce(&mut Game)) {
        if let Some(g) = self.games.lock().unwrap().iter_mut().find(|g| g.src.path == path) {
            f(g);
        }
    }

    /// Wakes the scan loop now.
    pub fn wake(&self) {
        *self.rescan.lock().unwrap() = true;
        self.wake.notify_all();
    }

    /// Blocks until `wake` or `timeout`, then clears the flag.
    pub fn wait(&self, timeout: Duration) {
        let flag = self.rescan.lock().unwrap();
        let (mut flag, _) = self.wake.wait_timeout_while(flag, timeout, |f| !*f).unwrap();
        *flag = false;
    }

    /// Serialize the sleep flag with the condvar to avoid a lost wake on exit.
    pub(crate) fn set_native_sleep(&self, sleeping: bool) {
        let mut flag = self.rescan.lock().unwrap();
        if self.native_sleep.swap(sleeping, Ordering::SeqCst) != sleeping {
            if !sleeping { *flag = true; }
            self.wake.notify_all();
            log!("native event sleep: {}", if sleeping { "entered" } else { "left" });
        }
    }

    pub(crate) fn native_sleeping(&self) -> bool {
        self.native_sleep.load(Ordering::SeqCst)
    }

    pub(crate) fn wait_native_sleep(&self) {
        let flag = self.rescan.lock().unwrap();
        drop(self.wake.wait_while(flag, |_| self.native_sleeping()).unwrap());
    }

    fn title_starting(&self) -> bool {
        sys::uptime_ms() < self.title_start_until.load(Ordering::SeqCst)
    }

    /// A game runs: no scan/build/register/purge until it exits (requests stay queued).
    pub fn paused(&self) -> bool {
        self.title_starting() || !self.activity_monitor_ready.load(Ordering::SeqCst) || !self.running.lock().unwrap().is_empty() || self.native_sleeping() || crate::register::native_snd0_held()
    }

    /// Read-only explanation of the existing pause conditions; does not change policy.
    fn pause_reasons(&self) -> Vec<&'static str> {
        let mut reasons = Vec::new();
        if !self.activity_monitor_ready.load(Ordering::SeqCst) { reasons.push("activity_monitor_not_ready"); }
        if !self.running.lock().unwrap().is_empty() { reasons.push("title_running"); }
        if self.title_starting() { reasons.push("system_launch_pending"); }
        if self.native_sleeping() { reasons.push("native_sleep"); }
        if crate::register::native_snd0_held() { reasons.push("native_write_hold"); }
        reasons
    }

    /// Manual Stop Engine is also an install-maintenance hold. Read-only UI stays online.
    pub fn mutation_hold(&self) -> bool {
        self.engine_stopped.load(Ordering::SeqCst) || self.paused()
    }

    /// Native hold is already published by the watcher. Do not block it behind
    /// a long scan or database write: retry eligibility until existing work drains.
    pub(crate) fn native_work_drained(&self) -> bool {
        let Ok(_work) = self.work.try_lock() else { return false; };
        let Ok(_settings) = self.settings.try_lock() else { return false; };
        !crate::ssd_idle::active()
            && crate::register::snd0_idle() && !crate::AMPR_UPDATING.load(Ordering::SeqCst)
    }

    /// Title ids of the library (duplicates excluded).
    pub fn library(&self) -> Vec<String> {
        let games = self.games.lock().unwrap();
        games.iter().filter(|g| g.status != "duplicate").map(|g| g.src.title_id.clone()).collect()
    }

    fn source(&self, tid: &str) -> Option<Source> {
        let games = self.games.lock().unwrap();
        games.iter().find(|g| g.src.title_id == tid && g.status != "duplicate").map(|g| g.src.clone())
    }
}

/// `playgo_off`: the setting's title ids; None while add_emulators is off (no stub at all, so the
/// UI shows no switch).
fn game_json(g: &Game, playgo_off: Option<&[String]>, direct: bool) -> serde_json::Value {
    let (kind, packing) = match g.src.kind {
        Kind::Pkg => ("pkg", None),
        Kind::Folder(Packing::Plain) => ("folder", Some("plain")),
        Kind::Folder(Packing::Zstd) => ("folder", Some("zstd")),
        Kind::Folder(Packing::Lz4) => ("folder", Some("lz4")),
    };
    serde_json::json!({
        "title_id": g.src.title_id,
        "monkey_ownership": crate::monkey_policy::classification(&g.src),
        "monkey_mode": crate::monkey_policy::read(&g.src.title_id).mode,
        "title_name": g.src.title_name,
        "version": g.src.version,
        "path": g.src.path.to_string_lossy(),
        "kind": kind,
        "packing": packing,
        "drive": g.src.drive,
        "size": g.src.size,
        "status": g.status,
        "error": g.error,
        "cache_size": g.cache_size,
        "cache_built": g.cache_built,
        "backport": g.src.backport.as_ref().map(|b| b.to_string_lossy()),
        // ponytail: reads the game's .ampr on every state poll (a few hundred bytes per game).
        "playgo": if !direct && (g.src.kind == Kind::Pkg || g.status == "ready") { playgo_off.and_then(|_| crate::cache::playgo_import(&g.src.title_id)) } else { None },
        "direct_folder": direct,
        "playgo_off": direct || playgo_off.is_some_and(|l| l.iter().any(|t| *t == g.src.title_id)),
    })
}

/// Single instance: binds PORT, asking an older copy on it to quit first (POST /api/quit),
/// retrying for 5 s. None: the port stays taken (an older build without /api/quit, or another
/// app), so this copy must not run.
pub fn take_port() -> Option<TcpListener> {
    if let Ok(l) = TcpListener::bind(("0.0.0.0", PORT)) {
        return Some(l);
    }
    if let Ok(mut s) = TcpStream::connect(("127.0.0.1", PORT)) {
        let _ = s.write_all(b"POST /api/quit HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n");
    }
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(250));
        if let Ok(l) = TcpListener::bind(("0.0.0.0", PORT)) {
            return Some(l);
        }
    }
    None
}

/// Listens on 0.0.0.0:PORT forever, one short-lived thread per connection. Once bound, registers
/// the home-screen tile that opens the UI (once, in its own thread).
pub fn serve(state: Arc<State>, listener: TcpListener) {
    log!("web UI on port {PORT}");
    // Tile setup mutates Home: do not do it before the game monitor is ready or during a hold.
    let tile_state = state.clone();
    std::thread::spawn(move || {
        loop {
            if !tile_state.mutation_hold() {
                let _work = tile_state.work.lock().unwrap();
                if !tile_state.mutation_hold() {
                    crate::register::register_tile(PORT);
                    break;
                }
            }
            if tile_state.native_sleeping() { tile_state.wait_native_sleep(); }
            else { std::thread::sleep(Duration::from_secs(1)); }
        }
    });
    // MONKEY_HTTP_RECOVERY: preserve the same endpoint; a listener error must not
    // spin silently or leave the web thread permanently dead. Never evict another listener.
    let mut listener = listener;
    loop {
        match listener.accept() {
            Ok((conn, _)) => {
                let state = state.clone();
                std::thread::spawn(move || { let _ = handle(&state, conn); });
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                state.web_accept_errors.fetch_add(1, Ordering::Relaxed);
                log!("web accept: {e}; attempting listener recovery");
                drop(listener);
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    match TcpListener::bind(("0.0.0.0", PORT)) {
                        Ok(next) => {
                            listener = next;
                            state.web_rebinds.fetch_add(1, Ordering::Relaxed);
                            log!("web listener recovered on port {PORT}");
                            break;
                        }
                        Err(e) => log!("web rebind: {e}"),
                    }
                }
            }
        }
    }
}

struct Reply {
    code: u16,
    ctype: &'static str,
    body: Vec<u8>,
    /// "no-cache" for what the browser's AppCache keeps (page, manifest, images), else "no-store".
    cache: &'static str,
}

fn reply(code: u16, ctype: &'static str, body: impl Into<Vec<u8>>) -> Reply {
    Reply { code, ctype, body: body.into(), cache: "no-store" }
}

/// For the AppCache: revalidated on every load, so a new payload's page replaces the kept one.
fn cached(ctype: &'static str, body: impl Into<Vec<u8>>) -> Reply {
    Reply { cache: "no-cache", ..reply(200, ctype, body) }
}

/// The AppCache manifest: the tile's page opens offline (no payload yet) and starts the saved ELF.
/// Its comment changes with the version and the page, so a new build's page is fetched again.
fn appcache() -> String {
    let hash = UI.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    format!("CACHE MANIFEST\n# {} {} {hash:016x}\nCACHE:\n/\n/app-icon.png\nNETWORK:\n*\n", MONKEY_VERSION, MONKEY_BUILD_ID)
}

fn no_content() -> Reply {
    reply(204, "", "")
}

fn not_found() -> Reply {
    reply(404, "text/plain", "not found")
}

fn handle(state: &State, mut conn: TcpStream) -> std::io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(5)))?;
    conn.set_write_timeout(Some(Duration::from_secs(10)))?;
    let peer = conn.peer_addr().ok();
    let local = conn.local_addr().ok();
    let r = match read_request(&mut conn)? {
        Ok((head, body)) => route(state, &head, &body, peer, local),
        Err(code) => reply(code, "text/plain", "bad or too large request"),
    };
    let reason = match r.code {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    };
    let mut head = format!("HTTP/1.1 {} {reason}\r\nConnection: close\r\n", r.code);
    if r.code != 204 {
        head += &format!("Content-Type: {}\r\nContent-Length: {}\r\n", r.ctype, r.body.len());
    }
    head += &format!("Cache-Control: {}\r\n\r\n", r.cache);
    conn.write_all(head.as_bytes())?;
    if r.code != 204 {
        conn.write_all(&r.body)?;
    }
    conn.flush()
}

/// Request line + headers, and the body by Content-Length; Err(status) when the head exceeds
/// MAX_REQUEST (431), the whole request would (413), or Content-Length is not a number (400).
fn read_request(conn: &mut TcpStream) -> std::io::Result<Result<(String, Vec<u8>), u16>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    // (end of the head, end of the body)
    let mut need: Option<(usize, usize)> = None;
    loop {
        if need.is_none() {
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                let len = head.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>())
                });
                let len = match len {
                    None => 0,
                    Some(Ok(n)) => n,
                    Some(Err(_)) => return Ok(Err(400)),
                };
                // checked: a huge Content-Length must not wrap (panic=abort would end the payload).
                match (end + 4).checked_add(len) {
                    Some(n) if n <= MAX_REQUEST => need = Some((end, n)),
                    _ => return Ok(Err(413)),
                }
            }
        }
        match need {
            Some((end, n)) if buf.len() >= n => {
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                return Ok(Ok((head, buf[end + 4..n].to_vec())));
            }
            None if buf.len() > MAX_REQUEST => return Ok(Err(431)),
            _ => {}
        }
        let n = conn.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

// Do not expose new remote lifecycle mutations to every LAN client by default.
// Native Windows uses the configured server IP and the actual PS5 Manager address.
// A browser must use the same origin; cross-origin forms cannot send JSON here.
fn title_control_allowed(peer:Option<SocketAddr>,local:Option<SocketAddr>,head:&str,post:bool,configured:Option<IpAddr>)->bool {
    let (Some(peer),Some(local))=(peer,local) else{return false;};
    if !peer.ip().is_loopback() && configured!=Some(peer.ip()){return false;}
    let header=|name:&str|head.lines().skip(1).filter_map(|line|line.split_once(':'))
        .find(|(k,_)|k.eq_ignore_ascii_case(name)).map(|(_,v)|v.trim());
    let Some(host)=header("Host")else{return false;};
    if host!=local.to_string().as_str() && !(peer.ip().is_loopback()&&local.ip().is_loopback()&&host==format!("localhost:{}",local.port()).as_str()) {return false;}
    if header("Origin").is_some_and(|v|v!=format!("http://{host}").as_str()){return false;}
    !post || header("Content-Type").is_some_and(|v|v.split(';').next().is_some_and(|m|m.trim().eq_ignore_ascii_case("application/json")))
}
fn title_control_status(state:&State)->serde_json::Value {
    let mut running:Vec<String>=state.title_observed.lock().unwrap().iter().cloned().collect();
    running.sort();
    serde_json::json!({"available":true,"monitor_ready":state.activity_monitor_ready.load(Ordering::SeqCst),
        "starting":state.title_starting(),"running":running,
        "last_request":state.title_last_request.lock().unwrap().clone()})
}
fn title_control_request(state:&State,body:&[u8])->std::io::Result<serde_json::Value>{
    use std::io::Error;
    if body.len()>1024{return Err(Error::other("Title request too large"));}
    let v:serde_json::Value=serde_json::from_slice(body).map_err(Error::other)?;
    let tid=v["title_id"].as_str().filter(|t|crate::scan::valid_tid(t)&&(t.starts_with("PPSA")||t.starts_with("CUSA")))
        .ok_or_else(||Error::other("Invalid title ID"))?;
    if v["confirm"].as_str()!=Some(tid){return Err(Error::other("Title confirmation required"));}
    let op=v["operation"].as_str().filter(|op|matches!(*op,"launch"|"stop")).ok_or_else(||Error::other("Invalid title operation"))?;
    let _ctl=state.title_control.try_lock().map_err(|_|Error::other("Title control busy"))?;
    if !state.activity_monitor_ready.load(Ordering::SeqCst){return Err(Error::other("Activity monitor not ready"));}
    if op=="launch"&&state.title_starting(){return Err(Error::other("Previous launch still within its observation window"));}
    if op=="launch" {
        let _work=state.work.try_lock().map_err(|_|Error::other("Manager busy; retry when idle"))?;
        if state.mutation_hold() || crate::AMPR_UPDATING.load(Ordering::SeqCst){return Err(Error::other("Manager on hold; close other games and start Engine"));}
        if !crate::launch::game_processes()?.is_empty() || sys::foreground_app().is_some(){return Err(Error::other("Another application is running; close it first"));}
        let home=crate::source_guard::describe(state,tid)?;
        if home["home_visible"]!=true || !register::is_registered(tid) || !state.titles.lock().unwrap().contains(tid){return Err(Error::other("Registered managed Home title required"));}
        match home["owner"].as_str(){
            Some("network")=>{crate::network_launch::refresh_owner(tid)?;},
            Some("local")=>{
                let active=home["active_local"].as_str().ok_or_else(||Error::other("Local Home path unavailable"))?;
                if !home["local"].as_array().into_iter().flatten().any(|g|g["path"].as_str()==Some(active)&&g["available"]==true&&g["mount_verified"]==true){
                    return Err(Error::other("Local Home source unavailable"));
                }
            },
            _=>return Err(Error::other("Verified managed Home mount required")),
        }
        let refresh=crate::network_launch::home_refresh_status(state);
        if refresh["active"].as_str()==Some(tid)||refresh["pending"].as_array().into_iter().flatten().any(|t|t.as_str()==Some(tid)){
            return Err(Error::other("Home refresh pending; wait for its result"));
        }
        if state.mutation_hold() || !crate::launch::game_processes()?.is_empty() || sys::foreground_app().is_some(){
            return Err(Error::other("Console activity changed; launch not submitted"));
        }
        // Keep maintenance out of the acceptance-to-watcher gap. This does
        // not create a synthetic running title and expires even if launch fails.
        state.title_start_until.store(sys::uptime_ms().saturating_add(12_000),Ordering::SeqCst);
        match sys::launch_title(tid){
            Ok(())=>{state.title_start_until.store(sys::uptime_ms().saturating_add(12_000),Ordering::SeqCst);},
            Err(e)=>{state.title_start_until.store(0,Ordering::SeqCst);return Err(e);}
        }
    } else {
        // Stop is allowed even if Engine is stopped or source is disconnected.
        // Match the live app to the exact managed game, not a stale UI PID.
        if !state.title_observed.lock().unwrap().contains(tid) ||
            !(state.titles.lock().unwrap().contains(tid)||crate::network_launch::owned(tid)){
            return Err(Error::other("Selected managed title is not observed running"));
        }
        let app=sys::foreground_app().ok_or_else(||Error::other("Foreground game not found"))?;
        if state.title_last_request.lock().unwrap().as_ref().is_some_and(|last|
            last["operation"]=="stop"&&last["title_id"]==tid&&
            last["accepted_at_ms"].as_u64().is_some_and(|ms|sys::uptime_ms().saturating_sub(ms)<3000)){
            return Err(Error::other("Close already submitted; wait for system exit"));
        }
        sys::stop_title(tid,app)?;
    }
    let result=serde_json::json!({"ok":true,"accepted":true,"title_id":tid,"operation":op,
        "accepted_at_ms":sys::uptime_ms(),"message":if op=="launch"{"Launch submitted; wait for observed running state"}else{"Close submitted; wait for observed exit. Unsaved progress may be lost."}});
    *state.title_last_request.lock().unwrap()=Some(result.clone());
    state.wake();
    Ok(result)
}

fn route(state: &State, head: &str, body: &[u8], peer: Option<SocketAddr>, local: Option<SocketAddr>) -> Reply {
    let loopback = peer.is_some_and(|a| a.ip().is_loopback());
    let mut parts = head.lines().next().unwrap_or("").split(' ');
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    match (method, path) {
        ("GET"|"POST", "/api/game-control") => {
            let config = crate::network::load().ok();
            let configured = config.as_ref().and_then(|v|v["host"].as_str())
                .and_then(|v|v.parse::<IpAddr>().ok());
            if !title_control_allowed(peer,local,head,method=="POST",configured) {
                return reply(409,"application/json",serde_json::json!({"error":"Title control requires the console or configured server, numeric Manager address and same-origin JSON"}).to_string());
            }
            if method == "GET" {
                return reply(200,"application/json",title_control_status(state).to_string());
            }
            match title_control_request(state,body) {
                Ok(v)=>reply(200,"application/json",v.to_string()),
                Err(e)=>reply(409,"application/json",serde_json::json!({"error":e.to_string()}).to_string()),
            }
        },
        (_, p) if p.starts_with("/api/banana-network/") => {
            if p=="/api/banana-network/engine-settings" {
                let configured=crate::network::load().ok().as_ref()
                    .and_then(|v|v["host"].as_str()).and_then(|v|v.parse::<IpAddr>().ok());
                if !title_control_allowed(peer,local,head,method=="POST",configured) {
                    return reply(409,"application/json",serde_json::json!({"error":"Live tuning requires the console or configured server, numeric Manager address and same-origin JSON"}).to_string());
                }
            }
            // Network mutation owns the existing work lock, preventing local
            // scanning/registration from racing the network install.
            let _work = if (method=="POST" && matches!(p,"/api/banana-network/settings"|"/api/banana-network/profile")) || matches!(p,"/api/banana-network/read-modes"|"/api/banana-network/stage"|"/api/banana-network/install"|"/api/banana-network/uninstall"|"/api/banana-network/repair"|"/api/banana-network/clear-old-cache") {
                match state.work.try_lock() { Ok(g) => Some(g), Err(_) => return reply(409,"text/plain","local engine busy") }
            } else { None };
            // Only cache lifecycle mutations conflict with offline physical
            // filling. Settings, meters, catalogue reads and title control
            // never wait for the filler. A conflicting operation requests a
            // safe drain rather than racing the active cache generation.
            if method == "POST"
                && matches!(p, "/api/banana-network/stage" | "/api/banana-network/install"
                    | "/api/banana-network/uninstall" | "/api/banana-network/repair"
                    | "/api/banana-network/clear-old-cache")
                && !crate::ssd_idle::request_drain()
            {
                return reply(409,"application/json",serde_json::json!({
                    "error":"SSD preparation pausing for cache lifecycle; retry shortly"
                }).to_string());
            }
            let tracked=_work.is_some() && method=="POST" && !matches!(p,"/api/banana-network/settings"|"/api/banana-network/profile");
            let toast=tracked && crate::network::load().is_ok_and(|cfg|crate::network::flag(&cfg,"notifications"));
            if tracked{crate::network::progress_begin(p.trim_start_matches("/api/banana-network/"));}
            if toast{sys::notify("Banana Network - preparing operation");}
            let network_result: Option<std::io::Result<serde_json::Value>> = match (method,p) {
                ("GET","/api/banana-network/progress") => Some(Ok(crate::network::progress_snapshot())),
                ("GET","/api/banana-network/home-refresh") => Some(Ok(crate::network_launch::home_refresh_status(state))),
                ("POST","/api/banana-network/home-refresh") => Some(crate::network_launch::queue_home_refresh(state,body)),
                ("GET","/api/banana-network/ssd-preparation") => Some(Ok(crate::ssd_idle::snapshot())),
                ("POST","/api/banana-network/ssd-preparation") => Some(crate::network_launch::queue_preparation(state,body)),
                ("POST","/api/banana-network/read-modes") => Some(crate::network_launch::read_modes(state,body)),
                ("POST","/api/banana-network/install") => Some(crate::network_launch::install(state,body)),
                ("GET","/api/banana-network/installed") => Some(Ok(serde_json::json!({"games":crate::network_launch::list().into_iter().map(|mut g|{if let Some(tid)=g["title_id"].as_str().map(str::to_owned){g["ownership"]=crate::network_launch::describe(state,&tid,None,None);}g}).collect::<Vec<_>>()}))),
                ("POST","/api/banana-network/uninstall") => Some(network_uninstall(state,body)),
                ("POST","/api/banana-network/repair") => Some(if state.mutation_hold(){Err(std::io::Error::other("engine on hold"))}else{crate::network_launch::restore(state);Ok(serde_json::json!({"ok":true,"games":crate::network_launch::list()}))}),
                ("POST","/api/banana-network/clear-old-cache") => Some((|| {
                    let v:serde_json::Value=serde_json::from_slice(body).map_err(std::io::Error::other)?;
                    if v["confirm"]!="clear-old-cache" {return Err(std::io::Error::other("cleanup confirmation required"))}
                    crate::network::progress_phase("clear_old_cache","",0,0);
                    if v["preview"]==true {crate::network_cleanup::preview(std::path::Path::new("/data/MonkeyNetwork"),||state.mutation_hold(),mount_table)}else{crate::network_cleanup::clean(std::path::Path::new("/data/MonkeyNetwork"),None,||state.mutation_hold(),mount_table)}
                })()),
                ("POST","/api/banana-network/runtime-log") => Some((||{let v:serde_json::Value=serde_json::from_slice(body).map_err(std::io::Error::other)?;let tid=v["title_id"].as_str().ok_or_else(||std::io::Error::other("missing title id"))?;crate::network_launch::runtime_log(tid)})()),
                ("GET","/api/banana-network/dual-free") => Some(crate::dual_free::get()),
                ("POST","/api/banana-network/dual-free") => Some(crate::dual_free::set(body)),
                ("POST","/api/banana-network/ssd-settings") => Some(crate::dual_free::title_settings(body)),
                ("GET","/api/banana-network/engine-settings") => Some(crate::dual_free::engine_settings(None)),
                ("POST","/api/banana-network/engine-settings") => Some(crate::dual_free::engine_settings(Some(body))),
                ("POST","/api/banana-network/dual-meter") => Some((||{let v:serde_json::Value=serde_json::from_slice(body).map_err(std::io::Error::other)?;let tid=v["title_id"].as_str().ok_or_else(||std::io::Error::other("missing title id"))?;crate::network_launch::dual_meter(tid)})()),
                _ => None,
            };
            if let Some(result)=network_result {
                if tracked{let msg=match &result{Ok(_)=>"Operation completed".to_owned(),Err(e)=>e.to_string()};crate::network::progress_finish(result.is_ok(),&msg);if toast{sys::notify(&format!("Banana Network - {msg}"));}}
                if matches!(p,"/api/banana-network/install"|"/api/banana-network/uninstall"|"/api/banana-network/repair"|"/api/banana-network/clear-old-cache") {if let Ok(cfg)=crate::network::load(){let msg=match &result{Ok(_)=>"ok".to_owned(),Err(e)=>e.to_string()};crate::network::log_event(&cfg,p,&msg);}}
                return match result {Ok(v)=>reply(200,"application/json",v.to_string()),Err(e)=>reply(409,"application/json",serde_json::json!({"error":e.to_string()}).to_string())};}
            let (code, mut data) = crate::network::handle(method,p,body,||state.mutation_hold());
            if code==200 && p=="/api/banana-network/browse" {if let (Ok(mut value),Ok(cfg))=(serde_json::from_str::<serde_json::Value>(&data),crate::network::load()){if let Some(games)=value["games"].as_array_mut(){for g in games{let status=match (g["title_id"].as_str(),g["path"].as_str()){(Some(tid),Some(path))=>crate::network_launch::describe(state,tid,Some(&cfg),Some(path)),_=>serde_json::json!({"state":"unknown","detail":"Remote title identity unavailable"})};g["ownership"]=status;}}crate::source_guard::remember_catalog(&cfg,&value);data=value.to_string();}}
            if code!=200 && p=="/api/banana-network/browse" {crate::source_guard::invalidate_catalog();}
            if tracked{let msg=if code==200{"Operation completed".to_owned()}else{data.clone()};crate::network::progress_finish(code==200,&msg);if toast{sys::notify(&format!("Banana Network - {}",if code==200{"Cache prepared"}else{"Operation failed; see UI"}));}}
            reply(code,"application/json",data)
        },
        ("GET", "/") => cached("text/html; charset=utf-8", rendered_ui()),
        ("GET", "/kraken-settings") => cached("text/html; charset=utf-8", rendered_ui()),
        ("GET", "/monkey-settings") => cached("text/html; charset=utf-8", rendered_ui()),
        ("GET", p) if p.starts_with("/api/monkey/home/") => monkey_home(state, &p["/api/monkey/home/".len()..]),
        ("POST", p) if p.starts_with("/api/monkey/mount-home/") => monkey_safe_home(state, &p["/api/monkey/mount-home/".len()..]),
        ("POST", p) if p.starts_with("/api/monkey/uninstall-home/") => monkey_uninstall_home(state, &p["/api/monkey/uninstall-home/".len()..], body),
        ("POST", "/api/monkey/source-profile") => source_profile_request(state,body),
        ("POST", "/api/monkey/switch-source") => switch_source(state,body),
        ("GET", p) if p.starts_with("/api/monkey/profile/") => monkey_safe_profile(state, &p["/api/monkey/profile/".len()..], method, body),
        ("POST", p) if p.starts_with("/api/monkey/profile/") => monkey_safe_profile(state, &p["/api/monkey/profile/".len()..], method, body),
        ("GET", "/kraken.appcache") => cached("text/cache-manifest", appcache()),
        ("GET", "/app-icon.png") => cached("image/png", APP_ICON),
        ("GET", "/assets/monkey-mascot.webp") => cached("image/webp", MONKEY_MASCOT),
        ("GET", p) if p.starts_with("/api/monkey/source-guard/") => match crate::source_guard::describe(state,&p["/api/monkey/source-guard/".len()..]) { Ok(v)=>reply(200,"application/json",v.to_string()),Err(e)=>reply(409,"text/plain",e.to_string()) },
        ("POST", "/api/monkey/select-local-source") => match crate::source_guard::choose_local(state,body) { Ok(v)=>reply(200,"application/json",v.to_string()),Err(e)=>reply(409,"text/plain",e.to_string()) },
        ("GET", p) if p.starts_with("/api/monkey/storage-inspect/") => match crate::source_guard::storage_inspect(&p["/api/monkey/storage-inspect/".len()..]) { Ok(v)=>reply(200,"application/json",v.to_string()),Err(e)=>reply(409,"text/plain",e.to_string()) },
        ("GET", "/api/state") => reply(200, "application/json", api_state(state)),
        ("GET", "/api/health") => reply(200, "application/json", serde_json::json!({
            "monkey_version": MONKEY_VERSION,
            "monkey_build_id": MONKEY_BUILD_ID,
            "pause_reasons": state.pause_reasons(), "http": "responding",
            "activity_monitor_ready": state.activity_monitor_ready.load(Ordering::SeqCst),
            "engine_stopped": state.engine_stopped.load(Ordering::SeqCst),
            "busy": state.busy.load(Ordering::SeqCst),
            "paused": state.paused(),
            "native_sleep": state.native_sleeping(),
            "native_write_hold": crate::register::native_snd0_held(),
            "native_work_drained": state.native_work_drained(),
            "accept_errors": state.web_accept_errors.load(Ordering::Relaxed),
            "rebinds": state.web_rebinds.load(Ordering::Relaxed),
        }).to_string()),
        ("GET", p) if p.starts_with("/api/sizes/") => sizes(state, &p["/api/sizes/".len()..]),
        ("GET", "/api/monkey/existing-home") => monkey_existing_home_readonly(),
        ("GET", "/api/monkey/scan-depth") => monkey_scan_depth(state,"GET",body),
        ("POST", "/api/monkey/scan-depth") => monkey_scan_depth(state,"POST",body),
        ("GET", "/api/settings") => {
            let v = config::to_json(&state.settings.lock().unwrap());
            reply(200, "application/json", v.to_string())
        }
        ("POST", "/api/settings") => post_settings(state, body),
        ("GET", "/api/ampr") => reply(200, "application/json", crate::ampr_status().to_string()),
        // The UI's "Update now": forced, one attempt, answered when done (one thread per request).
        ("POST", "/api/ampr/update") => match crate::ampr_update(state, true, 1) {
            Ok(m) => reply(200, "text/plain", m),
            Err(e) if e.contains("already running") => reply(409, "text/plain", e),
            Err(e) => reply(502, "text/plain", e),
        },
        // A newer copy taking over the port (loopback, empty body) or the UI's Shut down (body
        // "shutdown", from any host, as Dump Forge's Stop).
        ("POST", "/api/quit") if (loopback || body == b"shutdown") && state.paused() => {
            log!("quit refused: a game is running (its overlay would stay mounted)");
            reply(409, "text/plain", "a game is running")
        }
        ("POST", "/api/quit") if loopback || body == b"shutdown" => {
            let user = body == b"shutdown";
            let toast = user && state.settings.lock().unwrap().notify;
            log!("{}", if user { "shut down from the web UI" } else { "quit requested by a newer copy" });
            std::thread::spawn(move || {
                if toast {
                    sys::notify(crate::i18n::stopped(crate::i18n::lang()));
                }
                std::thread::sleep(Duration::from_millis(200));
                std::process::exit(0)
            });
            no_content()
        }
        ("POST", "/api/engine/stop") => {
            state.engine_stopped.store(true, Ordering::SeqCst);
            state.wake();
            // Wait for the scan/Home transaction already in progress. Do not force-abort it.
            let _work = state.work.lock().unwrap();
            state.busy.store(false, Ordering::SeqCst);
            reply(200,"text/plain","Engine stopped; current scan transaction drained. Use Start Engine after Dev Install")
        }
        ("POST", "/api/engine/start") => {
            state.engine_stopped.store(false, Ordering::SeqCst);
            state.wake();
            reply(200,"text/plain","Engine enabled")
        }
        ("POST", "/api/engine/cancel-queued") => {
            state.folder_install.lock().unwrap().clear();
            state.folder_rebuild.lock().unwrap().clear();
            state.forced.lock().unwrap().clear();
            state.retry_home.lock().unwrap().clear();
            state.purge.store(false, Ordering::SeqCst);
            reply(200,"text/plain","Queued operations cleared; active operation is not interrupted")
        }
        ("POST", "/api/rescan") => {
            state.wake();
            no_content()
        }
        ("POST", "/api/rebuild-all") => {
            let tids:Vec<String>=state.games.lock().unwrap().iter()
                .filter(|g|g.status!="duplicate" && g.src.kind == Kind::Pkg)
                .map(|g|g.src.title_id.clone()).collect();
            log!("rebuild of all {} PKG/FPKG games requested", tids.len());
            state.forced.lock().unwrap().extend(tids);
            state.wake();
            no_content()
        }
        ("POST", p) if p.starts_with("/api/playgo/") => post_playgo(state, &p["/api/playgo/".len()..], body),
        ("POST", p) if p.starts_with("/api/rebuild/") => rebuild(state, &p["/api/rebuild/".len()..]),
        ("POST", p) if p.starts_with("/api/delete/") => reply(403, "text/plain", "Monkey Mount protects all original sources"),
        ("POST", "/api/eject") => eject(state, body),
        ("POST", "/api/purge") => {
            // Upstream scans every cache, including unknown titles. Guard here and
            // recheck inside the scan thread + cache code before any deletion.
            if state.mutation_hold() { return reply(409,"text/plain","Engine on hold; cache purge refused"); }
            let cache_count=state.games.lock().unwrap().iter()
                .filter(|g|g.status!="duplicate" && g.src.kind == Kind::Pkg && crate::cache::built_at(&g.src.title_id).is_some()).count();
            if cache_count==0 {return no_content();}

            log!("cache purge requested");
            state.purge.store(true, Ordering::SeqCst);
            state.wake();
            no_content()
        }
        ("GET", p) if p.starts_with("/icon/") => image(state, &p["/icon/".len()..], &["icon0.png"]),
        ("GET", p) if p.starts_with("/pic/") => image(state, &p["/pic/".len()..], &["pic0.png", "pic1.png"]),
        // Debug: read a file under /data (logs, klog.txt). Read-only.
        ("GET", p) if p.starts_with("/file/data/") && state.settings.lock().unwrap().debug => {
            dbg_file(&p["/file".len()..], query)
        }
        _ => not_found(),
    }
}

fn post_settings(state: &State, body: &[u8]) -> Reply {
    let parsed = serde_json::from_slice::<serde_json::Value>(body)
        .map_err(|e| format!("settings: {e}"))
        .and_then(|v| Ok((config::from_json(&v)?, v.get("playgo_off").is_some(), v.get("ampr_version").is_some())));
    let (mut s, has_playgo_off, has_ampr_version) = match parsed {
        Ok(s) => s,
        Err(e) => {
            log!("settings rejected: {e}");
            return reply(400, "text/plain", e);
        }
    };
    // Held across the save: a concurrent /api/playgo change is not lost.
    let mut cur = state.settings.lock().unwrap();
    if crate::register::native_snd0_held() { return reply(409,"text/plain","native activity; settings unchanged"); }
    // The settings form does not send the per-game list: keep it.
    if !has_playgo_off || !has_ampr_version {
        // Keep settings the submitting form did not edit, from the current file.
        let saved = config::load();
        if !has_playgo_off { s.playgo_off = saved.playgo_off; }
        if !has_ampr_version { s.ampr_version = saved.ampr_version; }
    }
    if let Err(e) = config::save(&s) {
        log!("settings: save {}: {e}", config::CONFIG_PATH);
        return reply(500, "text/plain", e.to_string());
    }
    log!("settings saved");
    *cur = s;
    drop(cur);
    state.wake();
    no_content()
}

/// POST /api/playgo/<TID>, body `on` or `off`: the bundled PlayGo stub for one game (playgo_off).
fn post_playgo(state: &State, tid: &str, body: &[u8]) -> Reply {
    if !crate::scan::valid_tid(tid) || state.source(tid).is_none() {
        return not_found();
    }
    let off = match body {
        b"on" => false,
        b"off" => true,
        _ => return reply(400, "text/plain", "expected on or off"),
    };
    let mut cur = state.settings.lock().unwrap();
    if crate::register::native_snd0_held() { return reply(409,"text/plain","native activity; settings unchanged"); }
    // From the file, not state.settings: a scan pass may have put an older copy there.
    let mut s = config::load();
    s.playgo_off.retain(|t| t != tid);
    if off {
        s.playgo_off.push(tid.to_string());
    }
    if let Err(e) = config::save(&s) {
        log!("{tid}: PlayGo stub: save {}: {e}", config::CONFIG_PATH);
        return reply(500, "text/plain", e.to_string());
    }
    log!("{tid}: PlayGo stub {}", if off { "off" } else { "on" });
    *cur = s;
    drop(cur);
    state.wake();
    no_content()
}

/// Serves an absolute path under /data (no traversal above /data). Whole file: first 256 KiB as
/// text. With ?off=N&len=M: those bytes (M <= 16 MiB) as octet-stream, read in place, so large
/// files can be pulled in pieces.
fn dbg_file(path: &str, query: &str) -> Reply {
    use std::os::unix::fs::FileExt;
    if path.contains("..") {
        return not_found();
    }
    let arg = |k: &str| {
        query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')?.parse::<u64>().ok())
    };
    if let (Some(off), Some(len)) = (arg("off"), arg("len")) {
        let Ok(f) = std::fs::File::open(path) else { return not_found() };
        let mut buf = vec![0u8; len.min(16 << 20) as usize];
        let mut n = 0;
        while n < buf.len() {
            match f.read_at(&mut buf[n..], off + n as u64) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(_) => return not_found(),
            }
        }
        buf.truncate(n);
        return reply(200, "application/octet-stream", buf);
    }
    match std::fs::read(path) {
        Ok(mut b) => {
            b.truncate(256 * 1024);
            reply(200, "text/plain; charset=utf-8", b)
        }
        Err(_) => not_found(),
    }
}

fn api_state(state: &State) -> Vec<u8> {
    let playgo_off = {
        let s = state.settings.lock().unwrap();
        s.add_emulators.then(|| s.playgo_off.clone())
    };
    let direct = state.direct_folders.lock().unwrap().clone();
    let games: Vec<_> = state.games.lock().unwrap().iter().map(|g| game_json(g, playgo_off.as_deref(), g.src.kind != Kind::Pkg && direct.contains(&g.src.title_id))).collect();
    let all = storage::drives();
    let drives: Vec<_> = all
        .iter()
        .map(|d| serde_json::json!({"mount": d.mount, "label": d.label, "kind": d.kind, "total": d.total, "free": d.free,
            "ejectable": storage::ejectable(&d.mount)}))
        .collect();
    let free = all.iter().find(|d| d.mount == "/data").map_or(0, |d| d.free);
    let log = log_tail();
    let log = String::from_utf8_lossy(&log);
    let lines: Vec<&str> = log.lines().collect();
    let tail = &lines[lines.len().saturating_sub(LOG_LINES)..];
    let mut running: Vec<String> = state.running.lock().unwrap().iter().cloned().collect();
    running.sort();
    let v = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "monkey_version": MONKEY_VERSION,
        "monkey_build_id": MONKEY_BUILD_ID,
        "pause_reasons": state.pause_reasons(),
        "activity_monitor_ready": state.activity_monitor_ready.load(Ordering::SeqCst),
        "web_accept_errors": state.web_accept_errors.load(Ordering::Relaxed),
        "web_rebinds": state.web_rebinds.load(Ordering::Relaxed),
        "engine_stopped": state.engine_stopped.load(Ordering::SeqCst),
        "busy": state.busy.load(Ordering::SeqCst),
        "paused": state.paused(),
        "native_sleep": state.native_sleeping(),
        "waiting": *state.waiting.lock().unwrap(),
        "running": running,
        "games": games,
        "drives": drives,
        "cache": {
            "path": cache::CACHES,
            "size": *state.cache_total.lock().unwrap(),
            "free": free,
            "low_space": state.low_space.load(Ordering::SeqCst),
            "ampr_present": Path::new(cache::AMPR_DIR).join("libSceAmpr.sprx").is_file(),
        },
        "log": tail,
    });
    v.to_string().into_bytes()
}

/// The last LOG_TAIL bytes of kraken.log (sys.rs rotates it at ~4 MiB), from a line start.
fn log_tail() -> Vec<u8> {
    use std::io::{Seek, SeekFrom};
    const LOG_TAIL: u64 = 64 << 10;
    let Ok(mut f) = std::fs::File::open(sys::LOG_PATH) else { return Vec::new() };
    let len = f.metadata().map_or(0, |m| m.len());
    let off = len.saturating_sub(LOG_TAIL);
    let mut b = Vec::new();
    if f.seek(SeekFrom::Start(off)).is_err() || f.take(LOG_TAIL).read_to_end(&mut b).is_err() {
        return Vec::new();
    }
    if off > 0 {
        let cut = b.iter().position(|&c| c == b'\n').map_or(b.len(), |i| i + 1);
        b.drain(..cut);
    }
    b
}

fn rebuild(state: &State, tid: &str) -> Reply {
    if !crate::scan::valid_tid(tid) { return not_found(); }
    let Some(src) = state.source(tid) else { return not_found(); };
    log!("{tid}: rebuild requested");
    if src.kind == Kind::Pkg {
        state.forced.lock().unwrap().insert(tid.to_string());
    } else {
        state.folder_rebuild.lock().unwrap().insert(tid.to_string());
    }
    state.wake();
    no_content()
}

fn sizes(state: &State, tid: &str) -> Reply {
    if !crate::scan::valid_tid(tid) {
        return not_found();
    }
    let Some(src) = state.source(tid) else { return not_found() };
    let game = match src.kind {
        Kind::Pkg => fs::metadata(&src.path).map(|m| m.len()).unwrap_or_else(|e| {
            log!("{tid}: stat {}: {e}", src.path.display());
            src.size
        }),
        Kind::Folder(_) => cache::du(&src.path),
    };
    let dlc: u64 = [
        "/user/addcont", "/mnt/ext0/user/addcont", "/mnt/ext0/ps5/user/addcont",
        "/mnt/ext1/user/addcont", "/mnt/ext1/ps5/user/addcont",
    ].iter().map(|root| cache::du(&Path::new(root).join(tid))).sum();
    let family = if tid.starts_with("PPSA") { "savedata_prospero" } else { "savedata" };
    let save = match fs::read_dir("/user/home") {
        Ok(entries) => {
            let mut total = 0;
            let mut failed = false;
            for entry in entries {
                match entry.and_then(|e| Ok((e.file_name(), e.file_type()?, e.path()))) {
                    Ok((name, ty, home)) => {
                        let name = name.to_string_lossy();
                        if ty.is_dir() && name.len() == 8 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
                            total += cache::du(&home.join(family).join(tid));
                        }
                    }
                    Err(e) => {
                        log!("{tid}: read /user/home: {e}");
                        failed = true;
                        break;
                    }
                }
            }
            if failed { None } else { Some(total) }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(0),
        Err(e) => {
            log!("{tid}: read /user/home: {e}");
            None
        }
    };
    reply(200, "application/json", serde_json::json!({
        "game": game, "dlc": dlc, "save": save, "cache": cache::size(tid),
    }).to_string())
}

fn safe_delete_source(src: &Source, roots: &[String]) -> Result<(), &'static str> {
    let path = &src.path;
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err("source path is not a safe absolute path");
    }
    if ["/", "/data", "/user", "/mnt", "/system", "/system_ex"].iter().any(|p| path == Path::new(p))
        || path.parent() == Some(Path::new("/mnt"))
        || storage::drives().iter().any(|d| path == Path::new(&d.mount)) {
        return Err("source path is a protected root");
    }
    let roots: Vec<&Path> = roots.iter().map(|r| {
        let trimmed = r.trim_end_matches('/');
        Path::new(if trimmed.is_empty() { "/" } else { trimmed })
    }).collect();
    if roots.iter().any(|root| path == *root || root.starts_with(path)) {
        return Err("source path is a scan root or its parent");
    }
    let Some(root) = roots.iter().filter(|root| path.starts_with(root)).max_by_key(|r| r.as_os_str().len()) else {
        return Err("source path is outside scan roots");
    };
    // No symlink from the scan root down to the source: the path text must be where it lives.
    // ponytail: links above the root are not checked (system paths may be links; the root is the user's choice).
    // ponytail: checked once; a link swapped in before remove_dir_all is not caught (std does not follow it).
    if path.ancestors().skip(1).take_while(|a| a.starts_with(root))
        .any(|a| fs::symlink_metadata(a).map(|m| m.file_type().is_symlink()).unwrap_or(true)) {
        return Err("source path goes through a symlink");
    }
    let meta = fs::symlink_metadata(path).map_err(|_| "source path is missing or inaccessible")?;
    match src.kind {
        Kind::Pkg if meta.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pkg")) => Ok(()),
        Kind::Folder(_) if meta.is_dir() => Ok(()),
        Kind::Pkg => Err("source is not a .pkg file"),
        Kind::Folder(_) => Err("source is not a directory"),
    }
}

fn delete(state: &State, tid: &str, body: &[u8]) -> Reply {
    if !crate::scan::valid_tid(tid) {
        return not_found();
    }
    // The scan loop holds `work` while it scans, builds or registers; never wait a build out here.
    let Ok(_work) = state.work.try_lock() else {
        return reply(409, "text/plain", "a scan or build is in progress; try again in a moment");
    };
    let Some(src) = state.source(tid) else { return not_found() };
    // The UI sends the path it showed in the confirmation; a scan may have picked another copy since.
    if body != src.path.as_os_str().as_encoded_bytes() {
        log!("{tid}: delete refused: asked for {:?}, library source is {}", String::from_utf8_lossy(body), src.path.display());
        return reply(409, "text/plain", "the library changed; reopen the game and try again");
    }
    if state.paused() || state.running.lock().unwrap().contains(tid) {
        return reply(409, "text/plain", "a game is running");
    }
    if state.games.lock().unwrap().iter().any(|g| g.src.title_id == tid && matches!(g.status, "building" | "checking")) {
        return reply(409, "text/plain", "the game is being built");
    }
    let roots = {
        let settings = state.settings.lock().unwrap();
        if settings.scan_paths.is_empty() { storage::default_scan_roots() } else { settings.scan_paths.clone() }
    };
    if let Err(reason) = safe_delete_source(&src, &roots) {
        log!("{tid}: delete rejected {}: {reason}", src.path.display());
        return reply(409, "text/plain", reason);
    }
    if let Err(e) = register::unmount_title(tid) {
        log!("{tid}: unmount {}: {e}", src.path.display());
        return reply(409, "text/plain", e.to_string());
    }
    // Source first: if it cannot be removed, the cache (game-written files) and the tile stay.
    let result = match src.kind {
        Kind::Pkg => fs::remove_file(&src.path),
        Kind::Folder(_) => fs::remove_dir_all(&src.path),
    };
    if let Err(e) = result {
        log!("{tid}: delete source {}: {e}", src.path.display());
        // Unmounted above: the next pass remounts it (process: register::mount on a registered title).
        // ponytail: a folder remove_dir_all that failed midway leaves a partial source; not restored.
        state.wake();
        return reply(500, "text/plain", e.to_string());
    }
    if let Err(e) = register::uninstall(tid) {
        // ponytail: the tile may stay; the next scan does not re-register a deleted source.
        log!("{tid}: uninstall {}: {e}", src.path.display());
    }
    state.titles.lock().unwrap().remove(tid);
    state.direct_folders.lock().unwrap().remove(tid);
    state.games.lock().unwrap().retain(|g| g.src.path != src.path);
    state.wake();
    let cache_dir = cache::dir(tid);
    if cache_dir.exists() {
        if let Err(e) = fs::remove_dir_all(&cache_dir) {
            log!("{tid}: delete cache {}: {e}", cache_dir.display());
            return reply(500, "text/plain", format!("source deleted; cache not: {e}"));
        }
    }
    log!("{tid}: deleted {}", src.path.display());
    if state.settings.lock().unwrap().notify {
        sys::notify(&crate::i18n::deleted(crate::i18n::lang(), &src.title_name));
    }
    no_content()
}

// Lives in ps5/usb.c (IPMI to SceAutoMounterIpc, SMP sm_usb.c port).
extern "C" {
    fn km_usb_eject(path: *const libc::c_char, source: *const libc::c_char, fsid: u64, native_status: *mut i32) -> i32;
}

/// (mount point, source, fsid) of every mount. getfsstat into our own buffer: ps5/compat.c's
/// getmntinfo shares one static buffer with the launch watcher's thread.
pub(crate) fn mount_table() -> std::io::Result<Vec<(String, String, u64)>> {
    let mut extra = 8; // room for mounts added between the two calls
    for _ in 0..4 {
        let n = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        if n < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut buf: Vec<libc::statfs> = vec![unsafe { std::mem::zeroed() }; n as usize + extra];
        let bytes = (buf.len() * std::mem::size_of::<libc::statfs>()) as libc::c_long;
        let n = unsafe { libc::getfsstat(buf.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
        if n < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // A full buffer may be a cut table: the dependency checks need every mount.
        if (n as usize) < buf.len() {
            return Ok(buf[..n as usize].iter().map(mount_entry).collect());
        }
        extra *= 4;
    }
    Err(std::io::Error::other("the mount table kept growing"))
}

fn mount_entry(fs: &libc::statfs) -> (String, String, u64) {
    // SMP sm_usb_filesystem_id: the 8-byte fsid as one u64.
    let fsid = unsafe { std::mem::transmute::<libc::fsid_t, u64>(fs.f_fsid) };
    // Bounded: a name that fills its field has no NUL.
    (crate::launch::c_field(&fs.f_mntonname), crate::launch::c_field(&fs.f_mntfromname), fsid)
}

/// The mount exactly at `path`: Ok(None) when the path resolves to its parent FS (an unmounted
/// /mnt/usbN reports /mnt) or is gone (ENOENT); any other statfs error is Err (SMP sm_usb_check_mount).
fn mount_at(path: &str) -> std::io::Result<Option<(String, String, u64)>> {
    let c = std::ffi::CString::new(path).map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut fs) } != 0 {
        let e = std::io::Error::last_os_error();
        return if e.raw_os_error() == Some(libc::ENOENT) { Ok(None) } else { Err(e) };
    }
    Ok(Some(mount_entry(&fs)).filter(|m| m.0 == path))
}

/// SMP usb_disk_source_length: the length of "/dev/daN" when followed by the end, 'p' or 's'.
fn disk_len(source: &str) -> usize {
    let Some(rest) = source.strip_prefix("/dev/da") else { return 0 };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return 0;
    }
    match rest.as_bytes().get(digits) {
        None | Some(b'p' | b's') => 7 + digits,
        _ => 0,
    }
}

/// POST /api/eject: unmounts our titles on the drive, then asks the system to eject it (SMP
/// run_usb_eject_job). `work` is held throughout so the scan loop cannot remount meanwhile.
fn eject(state: &State, body: &[u8]) -> Reply {
    let path = String::from_utf8_lossy(body).into_owned();
    if !storage::ejectable(&path) {
        return reply(400, "text/plain", "not an ejectable drive");
    }
    let (source, fsid) = match mount_at(&path) {
        Ok(Some((_, source, fsid))) => (source, fsid),
        Ok(None) => return reply(404, "text/plain", "the drive is not mounted"),
        Err(e) => {
            log!("eject {path}: statfs: {e}");
            return reply(500, "text/plain", format!("cannot read the drive: {e}"));
        }
    };
    let work = state.work.lock().unwrap();
    if state.paused() || state.engine_stopped.load(Ordering::SeqCst) {
        return reply(409, "text/plain", "engine on hold");
    }
    // ponytail: the drive's identity is taken now, not when the page was drawn; a drive swapped in
    // between is ejected. Harmless: it is only an unmount.
    // An unreadable table fails closed: the dependency checks below need it.
    let mounts = match mount_table() {
        Ok(m) => m,
        Err(e) => {
            log!("eject {path}: getfsstat: {e}");
            return reply(500, "text/plain", format!("cannot read the mount table: {e}"));
        }
    };
    let disk = disk_len(&source);
    let other = mounts.iter().find(|(on, from, _)| {
        *on != path && disk != 0 && disk_len(from) == disk && from[..disk] == source[..disk]
    });
    if let Some((on, from, _)) = other {
        log!("eject {path}: another partition of the drive is mounted: {on} ({from})");
        return reply(409, "text/plain", format!("another partition of this drive is mounted: {on}"));
    }
    let mut tids: Vec<&str> = mounts
        .iter()
        .filter_map(|(on, from, _)| {
            let tid = on.strip_prefix("/system_ex/app/").filter(|t| crate::scan::valid_tid(t))?;
            let from = from.strip_prefix("<above>:").unwrap_or(from);
            (from == path || from.starts_with(&format!("{path}/"))).then_some(tid)
        })
        .collect();
    tids.sort_unstable();
    tids.dedup();
    for tid in tids {
        if let Err(e) = register::unmount_title(tid) {
            log!("eject {path}: {tid}: unmount: {e}");
            drop(work);
            state.wake();
            return reply(409, "text/plain", e.to_string());
        }
    }
    // The launch watcher does not take `work`: a game may have started since the check above (SMP
    // rechecks too). ponytail: a game starting between here and the IPMI call is not caught; its
    // sandbox's /mnt/usbN alias then keeps the drive busy or goes with it.
    let result = if state.paused() {
        log!("eject {path}: a game started; not ejected");
        reply(409, "text/plain", "a game is running")
    } else {
        eject_and_confirm(&path, &source, fsid)
    };
    drop(work);
    // The next pass forgets the gone drive's games; on failure it remounts the titles unmounted above.
    state.wake();
    result
}

fn eject_and_confirm(path: &str, source: &str, fsid: u64) -> Reply {
    let (Ok(cpath), Ok(csource)) = (std::ffi::CString::new(path), std::ffi::CString::new(source)) else {
        return reply(400, "text/plain", "NUL in the path");
    };
    let mut native = 0i32;
    let rc = unsafe { km_usb_eject(cpath.as_ptr(), csource.as_ptr(), fsid, &mut native) };
    if rc == libc::ENOENT || rc == libc::ESTALE {
        log!("eject {path}: the mount changed (errno {rc})");
        return reply(409, "text/plain", "the drive changed; refresh and try again");
    }
    if rc != 0 {
        log!("eject {path}: failed: errno {rc}, native status {:#010x}", native as u32);
        return reply(502, "text/plain", format!("eject failed: errno {rc}, native status {:#010x}", native as u32));
    }
    for _ in 0..50 {
        // Only a seen unmount counts; a statfs error keeps polling (SMP: unconfirmed).
        if let Ok(None) = mount_at(path) {
            log!("eject {path}: done ({source})");
            return no_content();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    log!("eject {path}: requested, but still mounted after 5 s");
    reply(502, "text/plain", "unmount not confirmed; keep the drive connected and refresh")
}

/// The first of `names` in the source's sce_sys, else in /user/appmeta/<TID>/, else (a pkg) in the .pkg.
fn image(state: &State, tid: &str, names: &[&str]) -> Reply {
    if !crate::scan::valid_tid(tid) {
        return not_found();
    }
    let src = state.source(tid);
    let mut dirs: Vec<PathBuf> = src.iter().map(cache::sce_sys).collect();
    dirs.push(Path::new("/user/appmeta").join(tid));
    for dir in &dirs {
        for name in names {
            if let Ok(png) = std::fs::read(dir.join(name)) {
                return reply(200, "image/png", png);
            }
        }
    }
    // A pkg whose cache is not built (yet, or it failed): straight from the .pkg.
    if let Some(src) = src.filter(|s| s.kind == Kind::Pkg) {
        for name in names {
            match cache::pkg_file(&src.path, &format!("sce_sys/{name}")) {
                Ok(png) => return reply(200, "image/png", png),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => log!("{tid}: image {name} from {}: {e}", src.path.display()),
            }
        }
    }
    not_found()
}


// MONKEY_031_HOME_SETTINGS_V3
/// The original Kraken status is scan/build state, not independent Home evidence.
/// Report existing PS5 registration hints without mutating app.db or mounts.
fn monkey_home(state: &State, tid: &str) -> Reply {
    if !crate::scan::valid_tid(tid) { return not_found(); }
    let Some(src) = state.source(tid) else { return not_found(); };
    let (status, error) = {
        let list = state.games.lock().unwrap();
        list.iter().find(|g| g.src.title_id == tid && g.status != "duplicate")
            .map(|g| (g.status.to_string(), g.error.clone()))
            .unwrap_or_else(|| ("unknown".to_string(), None))
    };
    let sce_sys = cache::sce_sys(&src);
    let app0 = cache::app0(&src);
    let staged = Path::new("/user/app").join(tid).join("sce_sys/param.json").is_file();
    let appmeta = Path::new("/user/appmeta").join(tid).join("param.json").is_file();
    let registered = register::is_registered(tid);
    let v = serde_json::json!({
        "title_id": tid, "source": src.path.to_string_lossy(), "scan_status": status,
        "error": error, "registered": registered,
        "staged_param_json": staged, "appmeta_param_json": appmeta,
        "source_param_json": sce_sys.join("param.json").is_file(),
        "source_param_sfo": sce_sys.join("param.sfo").is_file(),
        "eboot_bin": app0.join("eboot.bin").is_file(),
        "eboot2_bin": app0.join("eboot2.bin").is_file(),
        "note": "Registered means Kraken found expected Home metadata and Title ID in app.db; not proof ShellCore is currently displaying a tile"
    });
    reply(200, "application/json", v.to_string())
}

const MONKEY_FLAGS_DIR: &str = "/data/MonkeyVirtualDisc/kraken";
fn monkey_flag(file: &str, tid: &str) -> bool {
    fs::read_to_string(Path::new(MONKEY_FLAGS_DIR).join(file)).ok()
        .is_some_and(|s| s.lines().any(|line| line.trim() == tid))
}
fn monkey_flag_save(file: &str, tid: &str, value: bool) -> std::io::Result<()> {
    let dir = Path::new(MONKEY_FLAGS_DIR);
    fs::create_dir_all(dir)?;
    let path = dir.join(file);
    let old = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut lines: Vec<String> = old.lines().filter(|line| line.trim() != tid)
        .map(|line| line.to_owned()).collect();
    if value { lines.push(tid.to_owned()); }
    let mut output = lines.join("\n");
    if !output.is_empty() { output.push('\n'); }
    let tmp = dir.join(format!("{file}.monkey-write"));
    fs::write(&tmp, output)?;
    fs::rename(tmp, path)
}
fn monkey_profile(state: &State, tid: &str, method: &str, body: &[u8]) -> Reply {
    if !crate::scan::valid_tid(tid) || state.source(tid).is_none() { return not_found(); }
    if method == "GET" {
        let v = serde_json::json!({"title_id":tid,
           "emulators_only":monkey_flag("emulators-only.txt",tid),
           "force_playgo":monkey_flag("force-playgo.txt",tid)});
        return reply(200,"application/json",v.to_string());
    }
    if method != "POST" { return not_found(); }
    // Do not change a running title or write during a scan/cache build.
    if state.paused() { return reply(409,"text/plain","game running; settings unchanged"); }
    let Ok(_work) = state.work.try_lock() else {
        return reply(409,"text/plain","Kraken scan busy; retry after scan");
    };
    if state.paused() { return reply(409,"text/plain","game started; settings unchanged"); }
    let v: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return reply(400,"text/plain","invalid profile JSON"),
    };
    let (Some(emulators_only),Some(force_playgo)) =
        (v["emulators_only"].as_bool(),v["force_playgo"].as_bool()) else {
        return reply(400,"text/plain","emulators_only and force_playgo must be booleans");
    };
    if let Err(e) = monkey_flag_save("emulators-only.txt",tid,emulators_only) {
        return reply(500,"text/plain",format!("emulators-only: {e}"));
    }
    if let Err(e) = monkey_flag_save("force-playgo.txt",tid,force_playgo) {
        return reply(500,"text/plain",format!("force-playgo: {e}; retry to finish profile"));
    }
    // Legacy flag API must not silently schedule folder work.
    let queued = state.source(tid).is_some_and(|src| src.kind == Kind::Pkg);
    if queued { state.forced.lock().unwrap().insert(tid.to_string()); state.wake(); }
    reply(200,"application/json",serde_json::json!({
        "saved":true,"title_id":tid,"rebuild_queued":queued
    }).to_string())
}


// MONKEY_GUARDED_HOME_V1: explicit PS5Upload-style staging, no instant success claim.
fn monkey_existing_home_readonly() -> Reply {
    // An inventory of existing registrations, NOT a source scan and NOT an ownership claim.
    // A title installed by PS5Upload may not have a source under Monkey scan roots.
    let mut found = std::collections::BTreeMap::<String,String>::new();
    for directory in ["/user/app", "/mnt/ext0/user/app", "/mnt/ext1/user/app",
        "/mnt/ext0/ps5/user/app", "/mnt/ext1/ps5/user/app"] {
        let Ok(entries)=std::fs::read_dir(directory) else {continue};
        for item in entries.take(1200).flatten() {
            let name=item.file_name().to_string_lossy().into_owned();
            if !crate::scan::valid_tid(&name) {continue;}
            let path=item.path();
            let Ok(meta)=std::fs::symlink_metadata(&path) else {continue};
            if !meta.is_dir() || meta.file_type().is_symlink() {continue;}
            found.entry(name).or_insert_with(||path.to_string_lossy().into_owned());
        }
    }
    let entries:Vec<_>=found.into_iter().map(|(id,path)| serde_json::json!({
        "title_id":id,"install_path":path,"registration_kind":"existing_home_read_only"
    })).collect();
    reply(200,"application/json",serde_json::json!({"titles":entries,"readonly":true}).to_string())
}
fn monkey_safe_home(state:&State,tid:&str)->Reply {
    let _work=state.work.lock().unwrap();
    if !crate::scan::valid_tid(tid) {return not_found();}
    let Some(src)=state.source(tid) else {return not_found()};
    if let Err(e)=crate::source_guard::check_selected(&src){return reply(409,"text/plain",e.to_string());}
    let _intent = state.settings.lock().unwrap();
    if let Err(e)=crate::source_guard::check_selected(&src){return reply(409,"text/plain",e.to_string());}
    if state.mutation_hold() { return reply(409,"text/plain","Engine on hold"); }
    if let Err(e) = physical_install_guard(&src) { return reply(409,"text/plain",e.to_string()); }
    match crate::monkey_policy::arm_home(&src) {
        Err(e)=>reply(409,"text/plain",e),
        Ok(profile)=>{
            if src.kind == Kind::Pkg {
                state.retry_home.lock().unwrap().insert(tid.to_string());
            } else {
                state.folder_install.lock().unwrap().insert(tid.to_string());
            }
            state.wake();
            reply(200,"application/json",serde_json::json!({"queued":true,"title_id":tid,"profile":profile,
                "note":"Home registration is queued, not confirmed; check /api/monkey/home/<TID>"}).to_string())
        }
    }
}
fn monkey_safe_profile(state:&State,tid:&str,method:&str,body:&[u8])->Reply {
    if !crate::scan::valid_tid(tid) {return not_found();}
    let Some(src)=state.source(tid) else {return not_found()};
    if let Err(e)=crate::source_guard::check_selected(&src){return reply(409,"text/plain",e.to_string());}
    if method=="GET" {
        return reply(200,"application/json",crate::monkey_policy::profile_json(&src).to_string());
    }
    if method!="POST" {return not_found();}
    // Wait for the current pass, instead of rejecting edits. A running game
    // pauses the scan; profile persistence does not touch its active files.
    let _work=state.work.lock().unwrap();
    if let Err(e)=crate::source_guard::check_selected(&src){return reply(409,"text/plain",e.to_string());}
    if crate::register::native_snd0_held() { return reply(409,"text/plain","native activity; settings unchanged"); }
    let v:serde_json::Value=match serde_json::from_slice(body) {
        Ok(v)=>v, Err(_)=>return reply(400,"text/plain","invalid profile JSON")};
    match crate::monkey_policy::save_profile(&src,&v) {
        Err(e)=>reply(400,"text/plain",e),
        Ok(profile)=>{
            // No forced rebuild and no immediate scan wake from a profile save.
            // Normal freshness checks use the saved options on a later pass.
            reply(200,"application/json",serde_json::json!({"saved":true,"rebuild_queued":false,
                "ownership":crate::monkey_policy::classification(&src),"profile":profile}).to_string())
        }
    }
}

// MONKEY_GUARDED_HOME_V1: scan-depth separate from upstream Kraken's config.toml.
fn monkey_scan_depth(state:&State,method:&str,body:&[u8])->Reply {
    const FILE:&str="/data/MonkeyVirtualDisc/kraken/scan-depth.txt";
    if method=="GET" {
        let depth=std::fs::read_to_string(FILE).ok().and_then(|s|s.trim().parse::<u8>().ok())
            .filter(|d|(1..=5).contains(d)).unwrap_or(3);
        return reply(200,"application/json",serde_json::json!({"depth":depth,"max":5}).to_string());
    }
    if method!="POST" {return not_found();}
    let _work=state.work.lock().unwrap();
    if crate::register::native_snd0_held() { return reply(409,"text/plain","native activity; settings unchanged"); }
    let v:serde_json::Value=match serde_json::from_slice(body){Ok(v)=>v,Err(_)=>return reply(400,"text/plain","Invalid JSON")};
    let Some(depth)=v["depth"].as_u64() else {return reply(400,"text/plain","Depth must be integer 1..5")};
    if !(1..=5).contains(&depth) {return reply(400,"text/plain","Depth must be 1..5")};
    let path=std::path::Path::new(FILE);
    if let Some(parent)=path.parent(){if let Err(e)=std::fs::create_dir_all(parent){return reply(500,"text/plain",e.to_string());}}
    let tmp=path.with_extension("monkey-tmp");
    if let Err(e)=std::fs::write(&tmp,format!("{depth}\n")) {return reply(500,"text/plain",e.to_string());}
    if let Err(e)=std::fs::rename(&tmp,path) {return reply(500,"text/plain",e.to_string());}
    state.wake();
    reply(200,"application/json",serde_json::json!({"depth":depth,"scan_queued":true}).to_string())
}


// MONKEY_HOME_UNINSTALL_V1. Never route to delete(), cache purge or savedata.
// Native Uninstall can remove the console's installed COPY. Guard the actual scanned
// sources and refuse when their location overlaps the native uninstall destinations.
const HOME_APP_ROOTS: &[&str] = &["/user/app", "/mnt/ext0/user/app", "/mnt/ext1/user/app",
    "/mnt/ext0/ps5/user/app", "/mnt/ext1/ps5/user/app"];
fn home_removal_paths(tid: &str) -> Vec<PathBuf> {
    let mut roots: Vec<&str> = HOME_APP_ROOTS.to_vec();
    roots.extend(["/user/appmeta", "/system_ex/app", "/system_data/priv/appmeta",
        "/user/patch", "/user/addcont", "/mnt/ext0/user/patch", "/mnt/ext1/user/patch",
        "/mnt/ext0/user/addcont", "/mnt/ext1/user/addcont", "/mnt/ext0/ps5/user/patch",
        "/mnt/ext1/ps5/user/patch", "/mnt/ext0/ps5/user/addcont", "/mnt/ext1/ps5/user/addcont"]);
    roots.into_iter().map(|r| Path::new(r).join(tid)).collect()
}
fn home_path_exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)) => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}
fn home_overlaps(a: &Path, b: &Path) -> bool { a.starts_with(b) || b.starts_with(a) }
fn home_check_sources(state: &State, tid: &str) -> Result<(), String> {
    let targets = home_removal_paths(tid);
    let games = state.games.lock().unwrap();
    for game in games.iter() {
        let p = &game.src.path;
        if !p.is_absolute() || p.components().any(|c| c == Component::ParentDir) {
            if game.src.title_id == tid { return Err("source path is uncertain".into()); }
            continue;
        }
        let real = match fs::canonicalize(p) {
            Ok(real) => Some(real),
            Err(e) if game.src.title_id == tid => return Err(format!("source path could not be verified: {e}")),
            Err(_) => None,
        };
        for target in &targets {
            let resolved = fs::canonicalize(target).ok();
            if home_overlaps(p, target) || real.as_ref().is_some_and(|r| home_overlaps(r, target))
                || resolved.as_ref().is_some_and(|t| home_overlaps(p, t) || real.as_ref().is_some_and(|r| home_overlaps(r, t))) {
                return Err(format!("original source overlaps a console uninstall path: {}", p.display()));
            }
        }
    }
    // A mount under an installation path could expose the original source to native deletion.
    // The one explicit virtual game mount is handled separately, without force.
    let system = Path::new("/system_ex/app").join(tid);
    for (mount, _, _) in mount_table().map_err(|e| format!("mount inventory: {e}"))? {
        let mount = Path::new(&mount);
        if mount == system.as_path() { continue; }
        if targets.iter().any(|t| mount.starts_with(t)) {
            return Err(format!("nested mount in uninstall path: {}", mount.display()));
        }
    }
    // Native deletion should not be sent through a symlinked title root.
    for target in targets.iter().filter(|p| p.as_path() != system.as_path()) {
        match fs::symlink_metadata(target) {
            Ok(m) if m.file_type().is_symlink() => return Err(format!("symlinked uninstall path: {}", target.display())),
            Ok(_) => {},
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)) => {},
            Err(e) => return Err(format!("{}: {e}", target.display())),
        }
    }
    Ok(())
}
// A write/deletion target must be a real path, not a symlink to library media.
fn ordinary_target(path: &Path) -> std::io::Result<()> {
    for p in path.ancestors() {
        match fs::symlink_metadata(p) {
            Ok(m) if m.file_type().is_symlink() => return Err(std::io::Error::other(format!("symlinked target: {}", p.display()))),
            Ok(_) => {},
            Err(e) if e.kind()==std::io::ErrorKind::NotFound => {},
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
// Compare real source and backport paths against the target, even if the target does not exist yet.
fn source_overlap_guard(state:&State, src:&Source, targets:&[PathBuf]) -> std::io::Result<()> {
    for target in targets { ordinary_target(target)?; }
    let sources: Vec<Source> = state.games.lock().unwrap().iter().map(|g| g.src.clone()).collect();
    for game in sources.iter().chain(std::iter::once(src)) {
        for p in std::iter::once(&game.path).chain(game.backport.iter()) {
            let real=fs::canonicalize(p).ok();
            if targets.iter().any(|target| home_overlaps(p,target) || real.as_ref().is_some_and(|p|home_overlaps(p,target))) {
                return Err(std::io::Error::other(format!("original source overlaps target: {}",p.display())));
            }
        }
    }
    Ok(())
}
pub(crate) fn cache_source_guard(state:&State, src:&Source) -> std::io::Result<()> {
    crate::monkey_policy::validate_source_profile(src).map_err(std::io::Error::other)?;
    crate::source_guard::check_selected(src)?;
    if state.mutation_hold() { return Err(std::io::Error::other("engine on hold")); }
    physical_install_guard(src)?;
    let target=crate::cache::dir(&src.title_id);
    source_overlap_guard(state,src,&[target])
}
pub(crate) fn physical_install_guard(src:&Source) -> std::io::Result<()> {
    if crate::network_launch::owned(&src.title_id) { return Err(std::io::Error::other("title is owned by Banana Network; uninstall it there first")); }
    physical_install_guard_tid(&src.title_id)
}
/// Native and incomplete physical install evidence. Check again at the actual launch,
/// not only at discovery, because a Dev Menu install can happen after the previous scan.
pub(crate) fn physical_install_guard_tid(tid:&str) -> std::io::Result<()> {
    if let Some(path) = physical_install_evidence(tid)? {
        return Err(std::io::Error::other(format!("actual installed files protected: {}",path.display())));
    }
    Ok(())
}

pub(crate) fn physical_install_evidence(tid:&str) -> std::io::Result<Option<PathBuf>> {
    if !crate::scan::valid_tid(tid) { return Err(std::io::Error::other("invalid title id")); }
    // Refuse physical installation files or external installed copies, but allow incomplete staging metadata.
    let app=Path::new("/user/app").join(tid);
    for path in [app.join("app.pkg"),app.join("eboot.bin"),app.join("eboot2.bin"),
        Path::new("/mnt/ext0/user/app").join(tid),Path::new("/mnt/ext1/user/app").join(tid),
        Path::new("/mnt/ext0/ps5/user/app").join(tid),Path::new("/mnt/ext1/ps5/user/app").join(tid)] {
        if home_path_exists(&path).map_err(std::io::Error::other)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}
// Only used before actual Home metadata writes, not by the normal mount loop.
pub(crate) fn registration_source_guard(state:&State, src:&Source) -> std::io::Result<()> {
    crate::monkey_policy::validate_source_profile(src).map_err(std::io::Error::other)?;
    if state.mutation_hold() { return Err(std::io::Error::other("engine on hold")); }
    physical_install_guard(src)?;
    let targets: Vec<PathBuf> = ["/user/app", "/user/appmeta", "/system_data/priv/appmeta"]
        .iter().map(|root| Path::new(root).join(&src.title_id)).collect();
    source_overlap_guard(state,src,&targets)
}
// PS5Upload registration_only guard criteria, adapted to Kraken's mount inventory.
fn home_check_package_install(tid: &str) -> Result<(), String> {
    physical_install_guard_tid(tid).map_err(|e| e.to_string())?;
    let mut roots: Vec<PathBuf> = HOME_APP_ROOTS.iter().map(|r| PathBuf::from(*r)).collect();
    for (mount, _, _) in mount_table().map_err(|e| format!("mount inventory: {e}"))? {
        if mount.strip_prefix("/mnt/ext").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            roots.push(Path::new(&mount).join("user/app"));
            roots.push(Path::new(&mount).join("ps5/user/app"));
        }
    }
    for root in roots {
        let package = root.join(tid).join("app.pkg");
        if home_path_exists(&package)? {
            return Err(format!("Console-installed package protected: {}", package.display()));
        }
    }
    let org = register::home_org_path(tid).map_err(|e| format!("Package install location unverified: {e}"))?;
    let staged = Path::new("/user/app").join(tid);
    let tracked = home_path_exists(&staged.join("mount.lnk"))? || home_path_exists(&staged.join("ps5upload.lnk"))?;
    if let Some(org) = org {
        if !tracked && (org.starts_with("/mnt/ext") || org.ends_with("/app.pkg")) {
            return Err(format!("Console package record protected: {org}"));
        }
    }
    Ok(())
}
fn home_presence(tid: &str) -> Result<(bool, bool, bool, bool), String> {
    let (rows, visible) = register::home_db_presence(tid).map_err(|e| e.to_string())?;
    let meta = home_path_exists(&Path::new("/user/appmeta").join(tid))?;
    let mut app = false;
    for root in HOME_APP_ROOTS { app |= home_path_exists(&Path::new(root).join(tid))?; }
    Ok((rows, visible, meta, app))
}
fn home_gone(p: &(bool, bool, bool, bool)) -> bool { !p.0 && !p.1 && !p.2 && !p.3 }
fn home_cleanup_copied_meta(state: &State, tid: &str, known_virtual: bool, accepted: bool,
    p: &(bool, bool, bool, bool)) -> Result<(), String> {
    if !known_virtual || !accepted || p.1 || !p.2 || p.3 { return Ok(()); }
    // As in PS5Upload, remove only the staged appmeta copy for a virtual title.
    // No app directory, cache, source or savedata tree is removed here.
    if state.mutation_hold() { return Err("engine on hold; metadata cleanup deferred".into()); }
    physical_install_guard_tid(tid).map_err(|e| e.to_string())?;
    home_check_sources(state, tid)?;
    let path = Path::new("/user/appmeta").join(tid);
    let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
    if !meta.is_dir() || meta.file_type().is_symlink() || fs::canonicalize(&path).map_err(|e| e.to_string())? != path {
        return Err("copied appmeta path is not an ordinary directory".into());
    }
    if state.mutation_hold() { return Err("engine on hold; metadata cleanup deferred".into()); }
    physical_install_guard_tid(tid).map_err(|e| e.to_string())?;
    fs::remove_dir_all(&path).map_err(|e| format!("copied appmeta cleanup: {e}"))
}
fn monkey_uninstall_home(state: &State, tid: &str, body: &[u8]) -> Reply {
    let _work = state.work.lock().unwrap();
    monkey_uninstall_home_locked(state,tid,body)
}
fn monkey_uninstall_home_locked(state: &State, tid: &str, body: &[u8]) -> Reply {
    if crate::network_launch::owned(tid){return reply(409,"text/plain","Use Banana Network Uninstall for this title");}
    if !crate::scan::valid_tid(tid) || !(tid.starts_with("PPSA") || tid.starts_with("CUSA")) { return not_found(); }
    let request: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return reply(400, "text/plain", "invalid uninstall request"),
    };
    if request["confirm"].as_str() != Some(tid) { return reply(400, "text/plain", "explicit title confirmation required"); }
    if state.mutation_hold() { return reply(409, "text/plain", "engine on hold; close game or start engine first"); }
    let src = state.source(tid);
    let expected = src.as_ref().map(|s| s.path.to_string_lossy().into_owned()).unwrap_or_else(|| format!("existing-home:{tid}"));
    if request["source"].as_str() != Some(expected.as_str()) { return reply(409,"text/plain","selected source changed; refresh and retry"); }
    let before = match home_presence(tid) {
        Ok(v) => v,
        Err(e) => return reply(409,"text/plain",format!("Home status unavailable: {e}")),
    };
    if !before.0 && !before.1 && !before.2 && !before.3 { return reply(409,"text/plain","no Home registration or install found"); }
    if let Err(e) = home_check_package_install(tid) { return reply(409,"text/plain",e); }
    if let Err(e) = home_check_sources(state, tid) { return reply(409,"text/plain",e); }
    // Actual staged layout, not an ownership file, is evidence for optional copied-metadata cleanup.
    let known_virtual = register::is_ours(tid).is_ok();
    if state.mutation_hold() { return reply(409,"text/plain","engine on hold; Home unchanged"); }
    if let Err(e) = physical_install_guard_tid(tid) { return reply(409,"text/plain",e.to_string()); }
    // Stop Kraken from re-registering the same source while it is explicitly uninstalled.
    if let Err(e) = crate::monkey_policy::disarm_home(tid) { return reply(500,"text/plain",format!("could not persist uninstall intent: {e}")); }
    state.forced.lock().unwrap().remove(tid);
    state.retry_home.lock().unwrap().remove(tid);
    state.folder_install.lock().unwrap().remove(tid);
    state.folder_rebuild.lock().unwrap().remove(tid);
    if let Err(e) = register::home_detach_virtual(tid) { return reply(409,"text/plain",format!("Home disabled; unmount failed: {e}")); }
    state.titles.lock().unwrap().remove(tid);
    state.direct_folders.lock().unwrap().remove(tid);
    let mut codes = Vec::new();
    let mut accepted = false;
    // PS5Upload observes duplicate registrations on 13.x. Retry at most twice
    // after an accepted call, only when a live row or install still remains.
    for attempt in 0..3 {
        if state.mutation_hold() { return reply(409,"text/plain","engine on hold; further Home removal stopped"); }
        if let Err(e) = home_check_package_install(tid) { return reply(409,"text/plain",e); }
        match register::home_uninstall_native(tid) {
            Ok(code) => { codes.push(format!("0x{code:08x}")); if code != 0 { break; } accepted = true; },
            Err(e) => return reply(500,"text/plain",format!("Home disabled; native uninstall unavailable: {e}")),
        }
        std::thread::sleep(Duration::from_millis(500));
        match home_presence(tid) {
            Ok(ref p) if home_gone(p) => break,
            Ok(_) if attempt < 2 => continue,
            _ => break,
        }
    }
    // Wait for the native service. A code of zero does not prove removal.
    let mut after = home_presence(tid);
    for _ in 0..20 {
        if let Ok(p) = &after {
            if let Err(e) = home_cleanup_copied_meta(state, tid, known_virtual, accepted, p) {
                state.wake();
                return reply(409,"text/plain",format!("Native {:?}; copied appmeta cleanup failed: {e}",codes));
            }
            if known_virtual && accepted && !p.1 && p.2 && !p.3 { after = home_presence(tid); }
        }
        if after.as_ref().is_ok_and(home_gone) { break; }
        std::thread::sleep(Duration::from_millis(500));
        after = home_presence(tid);
    }
    state.wake();
    match after {
        Ok((false, false, false, false)) => {
            // The selected source is only rechecked, never deleted by this route.
            if src.as_ref().is_some_and(|s| !s.path.exists()) {
                return reply(500,"text/plain","Home removed, but selected source could not be found afterwards; inspect source immediately");
            }
            // Old ownership records are unused; a cleanup failure must not undo a verified removal.
            let _ = crate::monkey_policy::finish_home_uninstall(tid);
            if let Some(src) = &src { state.update(&src.path, |g| { g.status="available"; g.error=None; }); }
            log!("{tid}: verified Home uninstall; native codes {:?}", codes);
            reply(200,"application/json",serde_json::json!({"removed":true,"title_id":tid,"native_codes":codes,"residual_hidden_db_rows":false,"source_exists":src.as_ref().map(|s|s.path.exists())}).to_string())
        },
        Ok((rows,visible,meta,app)) => reply(409,"text/plain",format!("Uninstall not verified: native {:?}; DB rows={rows}, visible={visible}, appmeta={meta}, installed directory={app}. Home auto-registration disabled; no source/cache/savedata deletion requested.",codes)),
        Err(e) => reply(500,"text/plain",format!("Native {:?}; removal unverified: {e}",codes)),
    }
}

// Network owner has its own persistent uninstall intent. The existing native
// uninstall safeguards are reused but local profile/cache files are untouched.
pub(crate) fn network_home_present(tid:&str)->std::io::Result<bool>{
    let (a,b,c,d)=home_presence(tid).map_err(std::io::Error::other)?;
    if a||b||c||d{return Ok(true)}
    let target=format!("/system_ex/app/{tid}");
    Ok(mount_table()?.iter().any(|(p,_,_)|p==&target))
}
fn network_uninstall(state:&State,body:&[u8])->std::io::Result<serde_json::Value>{
    let v:serde_json::Value=serde_json::from_slice(body).map_err(std::io::Error::other)?;
    let tid=v["title_id"].as_str().filter(|t|crate::scan::valid_tid(t)&&t.starts_with("PPSA")).ok_or_else(||std::io::Error::other("invalid network title"))?;
    if v["confirm"].as_str()!=Some(tid)||!crate::network_launch::owned(tid){return Err(std::io::Error::other("network uninstall requires matching owner and confirmation"))}
    if state.mutation_hold(){return Err(std::io::Error::other("close active game first"))}
    home_check_package_install(tid).map_err(std::io::Error::other)?;
    home_check_sources(state,tid).map_err(std::io::Error::other)?;
    let known_virtual=register::is_ours(tid).is_ok();
    crate::network_launch::begin_uninstall(tid)?;
    state.titles.lock().unwrap().remove(tid);
    if state.mutation_hold(){return Err(std::io::Error::other("game activity; uninstall pending"))}
    register::home_detach_virtual(tid)?;
    let before=home_presence(tid).map_err(std::io::Error::other)?;
    if !home_gone(&before){
        let code=register::home_uninstall_native(tid)?;
        if code!=0{return Err(std::io::Error::other(format!("native uninstall 0x{code:08x}")))}
        for _ in 0..20 {if state.mutation_hold(){return Err(std::io::Error::other("game activity; uninstall pending"))}
            let p=home_presence(tid).map_err(std::io::Error::other)?;
            home_cleanup_copied_meta(state,tid,known_virtual,true,&p).map_err(std::io::Error::other)?;
            if home_gone(&home_presence(tid).map_err(std::io::Error::other)?){break}
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    if !home_gone(&home_presence(tid).map_err(std::io::Error::other)?){return Err(std::io::Error::other("uninstall not verified; owner remains pending"))}
    crate::monkey_policy::disarm_home(tid).map_err(std::io::Error::other)?;
    crate::network_launch::finish_uninstall(tid)?;state.wake();
    Ok(serde_json::json!({"removed":true,"title_id":tid,"cache_preserved":true,"source_preserved":true,"saves_untouched":true}))
}

// Source-specific profile reads/writes; explicit path must still be a scanned candidate.
fn source_profile_request(state:&State,body:&[u8])->Reply {
    let run=(||->std::io::Result<serde_json::Value>{
        let v:serde_json::Value=serde_json::from_slice(body).map_err(std::io::Error::other)?;
        let tid=v["title_id"].as_str().filter(|t|crate::scan::valid_tid(t)).ok_or_else(||std::io::Error::other("Invalid title ID"))?;
        let path=v["path"].as_str().ok_or_else(||std::io::Error::other("Missing source"))?;
        let _work=state.work.lock().unwrap();
        let src=state.games.lock().unwrap().iter().find(|g|g.src.title_id==tid&&g.src.path.to_str()==Some(path)).map(|g|g.src.clone()).ok_or_else(||std::io::Error::other("Source no longer scanned"))?;
        crate::monkey_policy::validate_source_profile(&src).map_err(std::io::Error::other)?;
        match v["action"].as_str(){
            Some("get")=>Ok(crate::monkey_policy::profile_json(&src)),
            Some("save")=>{
                if crate::register::native_snd0_held(){return Err(std::io::Error::other("Native activity; settings unchanged"))}
                if v["settings"].get("mode").is_some() && state.source(tid).as_ref().map(|x|&x.path)!=Some(&src.path){return Err(std::io::Error::other("Home management mode is shared; edit on primary source only"))}
                let p=crate::monkey_policy::save_profile(&src,&v["settings"]).map_err(std::io::Error::other)?;
                Ok(serde_json::json!({"saved":true,"profile":p,"note":"Saved, not proof of active runtime settings"}))
            },_=>Err(std::io::Error::other("Invalid profile action"))
        }
    })();
    match run{Ok(v)=>reply(200,"application/json",v.to_string()),Err(e)=>reply(409,"text/plain",e.to_string())}
}
// All destructive work is delegated to the already guarded owner-specific removal routes.
// A persistent intent documents interrupted operations. Never attempt a second uninstall on ambiguity.
fn switch_source(state:&State,body:&[u8])->Reply {
    let Ok(_work)=state.work.try_lock() else{return reply(409,"text/plain","Engine busy; retry source switch")};
    if !crate::ssd_idle::request_drain() {
        return reply(409,"text/plain","SSD preparation pausing for source switch; retry shortly");
    }
    crate::network::progress_begin("source-switch");
    let result=(||->std::io::Result<serde_json::Value>{
        use serde_json::{json,Value};use std::io::Error;
        let v:Value=serde_json::from_slice(body).map_err(Error::other)?;
        let tid=v["title_id"].as_str().filter(|t|crate::scan::valid_tid(t)).ok_or_else(||Error::other("Invalid title ID"))?;
        if v["confirm"].as_str()!=Some(tid){return Err(Error::other("Explicit title confirmation required"))}
        let path=v["path"].as_str().ok_or_else(||Error::other("Missing target source"))?;
        let kind=v["kind"].as_str().ok_or_else(||Error::other("Missing source kind"))?;
        if state.mutation_hold(){return Err(Error::other("Close active titles and resume engine first"))}
        physical_install_guard_tid(tid)?;
        let old=crate::source_guard::describe(state,tid)?;
        if old["owner"]!=v["expected_owner"] || old["active_local"]!=v["expected_local"] || old["network"]["source"]!=v["expected_network"] || old["network"]["host"]!=v["expected_host"] || old["network"]["port"]!=v["expected_port"] {return Err(Error::other("Home source changed; refresh and retry"))}
        let owner=old["owner"].as_str().unwrap_or("unknown_protected");
        if !matches!(owner,"local"|"network"|"not_visible"){return Err(Error::other("Home ownership unverified or native; no changes made"))}
        if owner=="not_visible" && network_home_present(tid)?{return Err(Error::other("Residual Home metadata or mount; inspect before switching"))}
        crate::network::progress_phase("source_preflight",tid,0,0);
        let target=if kind=="local" {
            let src=state.games.lock().unwrap().iter().find(|g|g.src.title_id==tid&&g.src.path.to_str()==Some(path)).map(|g|g.src.clone()).ok_or_else(||Error::other("Local target no longer scanned"))?;
            if v["version"].as_str().is_some_and(|x|x!=src.version.as_str()){return Err(Error::other("Selected source version changed; refresh catalog"))}
            let m=fs::symlink_metadata(&src.path)?;if m.file_type().is_symlink()||!(m.is_dir()||m.is_file())||fs::canonicalize(&src.path)?!=src.path{return Err(Error::other("Local target unavailable or unsafe"))}
            crate::monkey_policy::validate_source_profile(&src).map_err(Error::other)?;
            let targets:Vec<PathBuf>=["/user/app","/user/appmeta","/system_data/priv/appmeta"].iter().map(|root|Path::new(root).join(tid)).collect();
            source_overlap_guard(state,&src,&targets)?;
            let p=crate::monkey_policy::read_source(&src);
            if matches!(src.kind,Kind::Folder(Packing::Zstd|Packing::Lz4))&&!matches!(p.ampr.as_str(),"on"|"0.5.0"|"0.5.1"|"0.5.2"|"0.5.3"|"0.5.4"){return Err(Error::other("Enable AMPR in the target packed-folder profile first"))}
            if owner=="local"&&old["active_local"].as_str()==Some(path){return Err(Error::other("Already active"))}
            Some(src)
        }else if kind=="network" {
            let cfg=crate::network::load()?;
            if cfg["host"]!=v["host"]||cfg["port"]!=v["port"]{return Err(Error::other("Network settings changed; browse again"))}
            let (found,_,version)=crate::network::inspect_game(&cfg,path)?;
            if v["version"].as_str().is_some_and(|x|x!=version.as_str()){return Err(Error::other("Remote version changed; browse again"))}
            if found!=tid{return Err(Error::other("Remote title identity changed"))}
            if owner=="network"&&old["network"]["source"].as_str()==Some(path)&&old["network"]["host"]==cfg["host"]&&old["network"]["port"]==cfg["port"]{return Err(Error::other("Already active (or ambiguous remote host); refresh"))}
            // Prepare and verify remote cache while the old registration still exists.
            let req=json!({"path":path,"force":false}).to_string();
            let (code,data)=crate::network::handle("POST","/api/banana-network/stage",req.as_bytes(),||state.mutation_hold());
            if code!=200{return Err(Error::other(format!("Target preparation failed; old Home unchanged: {data}")))}
            let staged:Value=serde_json::from_str(&data).map_err(Error::other)?;
            if crate::network_launch::read_mode(&v)?==Some(true) {
                crate::network_launch::check_split(state,&staged,tid)?;
            }
            if staged["archive"]["verified"]!=true{return Err(Error::other("Only verified ZSTD network sources can be switched"))}
            None
        }else{return Err(Error::other("Unknown target kind"))};
        // Store recovery information before any Home removal, without claiming rollback succeeded.
        let intent=crate::source_guard::switch_record(tid);
        let mut journal=json!({"title_id":tid,"from_owner":owner,"from_local":old["active_local"],"from_network":old["network"]["source"],"from_host":old["network"]["host"],"from_port":old["network"]["port"],"target_kind":kind,"target_path":path,"target_host":v["host"],"target_port":v["port"],"phase":"prepared"});
        crate::network::atomic_json(&intent,&journal)?;
        let operation=(||->std::io::Result<Value>{
            crate::network::progress_phase("source_remove_old_home",tid,0,0);
            if owner=="local"{
                let primary=state.source(tid).ok_or_else(||Error::other("Current local source not scanned"))?;
                if old["active_local"].as_str()!=primary.path.to_str(){return Err(Error::other("Current source is not the primary scanned source; remove explicitly"))}
                let req=json!({"confirm":tid,"source":primary.path}).to_string();
                let removed=monkey_uninstall_home_locked(state,tid,req.as_bytes());
                if removed.code!=200{return Err(Error::other(format!("Old Home removal not verified: {}",String::from_utf8_lossy(&removed.body))))}
            }else if owner=="network"{
                network_uninstall(state,json!({"title_id":tid,"confirm":tid}).to_string().as_bytes())?;
            }
            if network_home_present(tid)?||crate::network_launch::owned(tid){return Err(Error::other("Home removal not fully verified"))}
            crate::monkey_policy::disarm_home(tid).map_err(Error::other)?;
            state.titles.lock().unwrap().remove(tid);state.direct_folders.lock().unwrap().remove(tid);
            state.forced.lock().unwrap().remove(tid);state.retry_home.lock().unwrap().remove(tid);
            state.folder_install.lock().unwrap().remove(tid);state.folder_rebuild.lock().unwrap().remove(tid);
            journal["phase"]=json!("old_home_removed");crate::network::atomic_json(&intent,&journal)?;
            if let Some(src)=target.as_ref(){
                crate::network::progress_phase("source_queue_local",tid,0,0);
                crate::source_guard::select_and_queue_locked(state,src)?;
                journal["phase"]=json!("queued");crate::network::atomic_json(&intent,&journal)?;
                state.wake();Ok(json!({"queued":true,"message":"New local source queued. Verify Home and mount before launch; previous source retained."}))
            }else{
                // No automatic cleanup of previous network cache generations during a source switch.
                let installed=crate::network_launch::install(state,json!({"path":path,"force":false,"read_mode":v["read_mode"],"preserve_old_cache":true}).to_string().as_bytes())?;
                let check=crate::source_guard::describe(state,tid)?;
                if check["owner"]!="network"||check["network"]["source"].as_str()!=Some(path)||check["network"]["host"]!=v["host"]||check["network"]["port"]!=v["port"]{return Err(Error::other("New network registration not verified; inspect before retry"))}
                journal["phase"]=json!("verified");crate::network::atomic_json(&intent,&journal)?;
                Ok(json!({"verified":true,"message":installed["dual_warning"].as_str().map(|warning|format!("Network Home source verified. {warning}")).unwrap_or_else(||"Network Home source verified".to_owned()), "result":installed}))
            }
        })();
        if let Err(ref e)=operation{
            journal["error"]=json!(e.to_string());
            let clean=journal["phase"]=="old_home_removed"&&!state.mutation_hold()&&!crate::network_launch::owned(tid)&&network_home_present(tid).is_ok_and(|b|!b)&&physical_install_guard_tid(tid).is_ok();
            let mut rollback_queued=false;
            if clean&&owner=="local"{
                crate::network::progress_phase("source_rollback",tid,0,0);
                let prev=state.games.lock().unwrap().iter().find(|g|g.src.title_id==tid&&g.src.path.to_str()==old["active_local"].as_str()).map(|g|g.src.clone());
                if let Some(prev)=prev{if fs::canonicalize(&prev.path).is_ok_and(|p|p==prev.path){rollback_queued=crate::source_guard::select_and_queue_locked(state,&prev).is_ok();}}
            }
            journal["phase"]=json!(if rollback_queued{"rollback_queued"}else{"needs_review"});
            let _=crate::network::atomic_json(&intent,&journal);state.wake();
        }
        operation
    })();
    let msg=match &result{Ok(v)=>v["message"].as_str().unwrap_or("Switch request completed").to_owned(),Err(e)=>e.to_string()};
    crate::network::progress_finish(result.is_ok(),&msg);
    match result{Ok(v)=>reply(200,"application/json",v.to_string()),Err(e)=>reply(409,"text/plain",format!("{e}. Review the SourceGuard journal. A safe local rollback may be queued only if no new Home installation remains."))}
}

#[cfg(test)]
mod title_control_tests {
    use super::*;
    #[test]
    fn title_control_restricts_peer_host_origin_and_json() {
        let local=Some("192.168.100.18:18765".parse().unwrap());
        let peer=Some("192.168.100.13:50000".parse().unwrap());
        let cfg=Some("192.168.100.13".parse().unwrap());
        let h="POST /api/game-control HTTP/1.1\r\nHost: 192.168.100.18:18765\r\nContent-Type: application/json\r\n";
        assert!(title_control_allowed(peer,local,h,true,cfg));
        assert!(!title_control_allowed(Some("192.168.100.2:50000".parse().unwrap()),local,h,true,cfg));
        assert!(!title_control_allowed(peer,local,&format!("{h}Origin: http://outside.invalid\r\n"),true,cfg));
        assert!(!title_control_allowed(peer,local,&h.replace("application/json","text/plain"),true,cfg));
        assert!(!title_control_allowed(peer,local,&h.replace("192.168.100.18:18765","outside.invalid:18765"),true,cfg));
        assert!(title_control_allowed(Some("127.0.0.1:50000".parse().unwrap()),Some("127.0.0.1:18765".parse().unwrap()),
            &h.replace("192.168.100.18:18765","localhost:18765"),true,None));
    }
}
