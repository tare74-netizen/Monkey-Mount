// Modified by Monkey Incorporate, 2026-12-08 — SourceGuard RC1 management and compatibility integration.
//! Network-only Home installation and mount ownership. Uses the existing
//! Kraken installer/overlay infrastructure, not the local cache or profiles.
use std::{fs,io,io::Write,os::unix::fs::PermissionsExt,path::{Path,PathBuf}};
use serde_json::{json,Value};
use crate::{network,register,web::State};
const ROOT:&str="/data/MonkeyNetwork";
const SPRX_050: &[u8] = include_bytes!("../vendor/banana-ampr-network-050/libSceAmpr.sprx");
const SPRX_054: &[u8] = include_bytes!("../vendor/banana-ampr-network-054/libSceAmpr.sprx");
const SPRX_053:&[u8]=include_bytes!("../vendor/banana-ampr-network-053/libSceAmpr.sprx");
const SPRX_052:&[u8]=include_bytes!("../vendor/banana-ampr-network/libSceAmpr.sprx");
const SPRX_051:&[u8]=include_bytes!("../vendor/banana-ampr-network-051/libSceAmpr.sprx");

fn runtime_version(profile:&Value)->&'static str{
    match profile["ampr"].as_str() {
        Some("0.5.0") => "0.5.0",
        Some("0.5.1") => "0.5.1",
        Some("0.5.2") => "0.5.2",
        Some("0.5.3") => "0.5.3",
        Some("0.5.4") => "0.5.4",
        _ => "0.5.2",
    }
}

fn runtime_sprx(version:&str)->&'static [u8]{
    match version {
        "0.5.0" => SPRX_050,
        "0.5.1" => SPRX_051,
        "0.5.2" => SPRX_052,
        "0.5.3" => SPRX_053,
        "0.5.4" => SPRX_054,
        _ => SPRX_052,
    }
}

fn error(s:impl Into<String>)->io::Error{io::Error::other(s.into())}
fn valid_tid(t:&str)->bool{crate::scan::valid_tid(t)&&t.starts_with("PPSA")}
fn record(tid:&str)->PathBuf{Path::new(ROOT).join("registered").join(format!("{tid}.json"))}
// Even a damaged/pending ownership record protects the title from the local
// scanner. The watcher only uses a fully verified, registered owner.
pub(crate) fn owned(tid:&str)->bool{valid_tid(tid)&&!matches!(fs::symlink_metadata(record(tid)),Err(e) if e.kind()==io::ErrorKind::NotFound)}

// Validate the existing locator against the shared archive index.
// No additional archive map and no runtime file identity comparison.
fn usb_locator_root<'a>(
    b: &'a [u8],
    index: &[u8;128],
) -> Option<(&'a str, &'a str)> {
    const BASE:usize = 32 + 2 + 1024;

    if b.len() < BASE || &index[..8] != b"AMPRZPK1" {
        return None;
    }

    let legacy = &b[..8] == b"BREP0001";

    if !legacy && &b[..8] != b"BUSB0001" {
        return None;
    }

    let volumes = u32::from_le_bytes(b[8..12].try_into().ok()?) as usize;

    if volumes == 0
        || volumes > 4096
        || b[8..12] != index[20..24]
        || b[12..16] != [1,0,0,0]
        || b[16..32] != index[24..40]
    {
        return None;
    }

    let expected = BASE + if legacy { volumes * 56 } else { 0 };

    if b.len() != expected {
        return None;
    }

    let n = u16::from_le_bytes(b[32..34].try_into().ok()?) as usize;

    if !(9..=960).contains(&n)
        || b[34+n..BASE].iter().any(|&v| v != 0)
    {
        return None;
    }

    let root = core::str::from_utf8(&b[34..34+n]).ok()?;
    let r = root.as_bytes();

    if !r.starts_with(b"/mnt/usb")
        || !(b'0'..=b'7').contains(&r[8])
        || (r.len() > 9 && r[9] != b'/')
        || r.contains(&0)
        || root[1..].split('/').any(|p| {
            p.is_empty() || p == "." || p == ".."
        })
    {
        return None;
    }

    Some((root, &root[..9]))
}

fn usb_open_input(path:&Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;

    if !f.metadata()?.is_file() {
        return Err(error("Invalid USB source input"));
    }

    Ok(f)
}

fn usb_index_header(path:&Path) -> io::Result<([u8;128],u64)> {
    use std::io::Read;

    let mut f = usb_open_input(path)?;
    let len = f.metadata()?.len();

    if len < 128 {
        return Err(error("Invalid USB index size"));
    }

    let mut header = [0u8;128];
    f.read_exact(&mut header)?;

    Ok((header,len))
}

/// Each independently verified, present USB source of an installed FREE title.
pub(crate) fn usb_mounts(tid:&str) -> Vec<String> {
    use std::io::Read;

    let mut selected = Vec::new();
    for locator in ["banana-replicas.bin", "banana-replicas-2.bin"] {
    let source = (|| -> Option<String> {
        let owner = read_record(tid).ok()?;

        if owner["status"] != "installed"
            || owner["read_mode"] != "split"
        {
            return None;
        }

        let app0 = owner_path(tid,&owner).ok()?;

        let mut cfg = [0u8;20];

        usb_open_input(&app0.join("banana-network.bin"))
            .ok()?
            .read_exact(&mut cfg)
            .ok()?;

        if &cfg[..8] != b"BNET0001" || cfg[15] & 0x40 == 0 {
            return None;
        }

        let staged = usb_index_header(
            &app0.join("ampr_zstd.index")
        ).ok()?;

        let mut b = Vec::new();

        usb_open_input(&app0.join(locator))
            .ok()?
            .take((1058 + 4096 * 56 + 1) as u64)
            .read_to_end(&mut b)
            .ok()?;

        let (root,alias) = usb_locator_root(&b,&staged.0)?;

        if !crate::storage::mounted_aliases()
            .iter()
            .any(|p| p == alias)
        {
            return None;
        }

        let root = Path::new(root);

        if fs::canonicalize(root).ok().as_deref() != Some(root) {
            return None;
        }

        // Fast launch-time identity check only.
        // Full replica verification remains in the existing preflight.
        let usb = usb_index_header(
            &root.join("ampr_zstd.index")
        ).ok()?;

        if usb != staged {
            return None;
        }

        Some(alias.to_owned())
    })();

        if let Some(alias)=source {
            if !selected.contains(&alias) { selected.push(alias); }
        }
    }
    selected
}

fn read_record(tid:&str)->io::Result<Value>{if !valid_tid(tid){return Err(error("invalid network title"))}network::read_json_file(&record(tid),65536)}
fn owner_path(tid:&str,v:&Value)->io::Result<PathBuf>{
    let p=PathBuf::from(network::string(v,"app0")?);let games=Path::new(ROOT).join("games");
    let d=p.parent().ok_or_else(||error("cache parent missing"))?;
    if d.parent()!=Some(games.as_path())||!p.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.starts_with(".cache-"))||fs::canonicalize(&p)?!=p{return Err(error("invalid network cache ownership"))}
    let m=network::read_json_file(&p.join(".monkey-network-source.json"),16*1024*1024)?;
    if m["title_id"].as_str()!=Some(tid)||m["format"]!="zstd"||m["archive"]["verified"]!=true{return Err(error("wrong or unverified cache title"))}
    let overlay=overlay_path(tid,v)?.join("libSceAmpr.sprx");
    if fs::symlink_metadata(&overlay)?.file_type().is_symlink()||!overlay.is_file()||!p.join("banana-network.bin").is_file()||!p.join("eboot.bin").is_file(){return Err(error("network runtime/cache missing"))}
    Ok(p)
}
fn overlay_path(tid:&str,v:&Value)->io::Result<PathBuf>{
    let p=PathBuf::from(network::string(v,"overlay")?);let overlays=Path::new(ROOT).join("overlays").join(tid);
    if p.parent()!=Some(overlays.as_path())||fs::canonicalize(&p)?!=p{return Err(error("invalid network overlay path"))}
    Ok(p)
}
pub(crate) fn active_overlay(tid:&str)->Option<PathBuf>{let v=read_record(tid).ok()?;if v["status"]!="installed"||crate::web::physical_install_guard_tid(tid).is_err(){return None}let p=owner_path(tid,&v).ok()?;if matches!(register::network_mount_health(tid,&p),"foreign"|"uncertain"|"unknown"|"unreadable"){return None}overlay_path(tid,&v).ok()}
pub(crate) fn active_path(tid:&str)->Option<PathBuf>{let v=read_record(tid).ok()?;if v["status"]!="installed"{return None}owner_path(tid,&v).ok()}
pub(crate) fn active_ids()->Vec<String>{
    let Ok(items)=fs::read_dir(Path::new(ROOT).join("registered"))else{return Vec::new()};
    items.filter_map(|e|{let e=e.ok()?;let n=e.file_name();let tid=n.to_str()?.strip_suffix(".json")?;active_path(tid)?;Some(tid.to_owned())}).collect()
}
fn atomic_bytes(path:&Path,b:&[u8],mode:u32)->io::Result<()> {
    let parent=path.parent().ok_or_else(||error("missing cache parent"))?;network::local_dir(parent)?;
    if let Ok(m)=fs::symlink_metadata(path){if !m.is_file()||m.file_type().is_symlink(){return Err(error("unsafe generated file target"))}}
    let tmp=parent.join(format!(".network-write-{}-{}",std::process::id(),network::now()));
    let result=(||{let mut f=fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;f.write_all(b)?;f.sync_all()?;drop(f);fs::set_permissions(&tmp,fs::Permissions::from_mode(mode))?;fs::rename(&tmp,path)})();if result.is_err(){let _=fs::remove_file(&tmp);}result
}
fn copy_libs(src:&Path,dst:&Path,filter_full:bool,from_fakelib2:bool)->io::Result<()> {
    if !src.exists(){return Ok(())}network::local_dir(dst)?;
    for e in fs::read_dir(src)?{let e=e?;let p=e.path();let ty=e.file_type()?;let out=dst.join(e.file_name());
        if ty.is_symlink(){return Err(error("symlink in game library cache"))}
        if ty.is_dir(){copy_libs(&p,&out,filter_full,from_fakelib2)?;}else if ty.is_file(){let name=e.file_name();let name=name.to_string_lossy();if name.eq_ignore_ascii_case("libSceAmpr.sprx")||(filter_full&&(name.eq_ignore_ascii_case("libkernel.sprx")||(!from_fakelib2&&name.eq_ignore_ascii_case("libSceSaveData.native.sprx")))){continue}let b=fs::read(&p)?;atomic_bytes(&out,&b,0o777)?;}
    }Ok(())
}
// A second source must be a different mounted USB alias, not a second
// directory on the same drive. Never stage an unverified second source.
fn remove_usb_locator(app0:&Path,name:&str)->io::Result<()> {
    let path=app0.join(name);
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink()=>fs::remove_file(path),
        Ok(_)=>Err(error("Unsafe stale USB locator")),
        Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(()),
        Err(e)=>Err(e),
    }
}
fn usb_candidates(state:&State,tid:&str)->Vec<PathBuf>{
    let candidates:Vec<PathBuf>=state.games.lock().unwrap().iter()
        .filter(|g|g.src.title_id==tid&&g.src.kind==crate::scan::Kind::Folder(crate::scan::Packing::Zstd))
        .map(|g|g.src.path.clone()).collect();
    candidates.into_iter().filter(|p|(0..=7).any(|i|p.starts_with(PathBuf::from(format!("/mnt/usb{i}"))))).collect()
}
pub(crate) fn check_split(state:&State,staged:&Value,tid:&str)->io::Result<()> {
    let app0=PathBuf::from(network::string(staged,"path")?);
    let cfg=network::read_json_file(&app0.join("network.json"),16*1024*1024)?;
    if network::string(&cfg,"title_id")?!=tid {return Err(error("Staged title changed"))}
    network::split_plan(&cfg,&app0,&usb_candidates(state,tid),||state.mutation_hold()).map(|_|()).map_err(|e|{log!("USB preflight {tid}: {e}");e})
}

/// `None` is automatic. An explicit "single" or "split" is still honoured.
pub(crate) fn read_mode(request:&Value)->io::Result<Option<bool>>{
    match request.get("read_mode").filter(|x|!x.is_null()).map(Value::as_str) {
        None|Some(Some("auto"))=>Ok(None),
        Some(Some("single"))=>Ok(Some(false)),
        Some(Some("split"))=>Ok(Some(true)),
        _=>Err(error("Choose Single LAN or Dual")),
    }
}

pub(crate) fn read_modes(state:&State,body:&[u8])->io::Result<Value>{
    if state.mutation_hold(){return Err(error("Close active game first"))}
    let req:Value=serde_json::from_slice(body).map_err(io::Error::other)?;
    let tid=network::string(&req,"title_id")?;
    if !valid_tid(tid){return Err(error("Invalid title"))}
    let single=json!({"modes":["single"]});
    if usb_candidates(state,tid).is_empty(){Ok(single)}else{Ok(json!({"modes":["single","split"],"requires_verification":true}))}
}

fn prepare_runtime(state:&State,split:bool,app0:&Path,cfg:&Value,tid:&str,require_server_policy:bool)->io::Result<PathBuf> {
    let profile=&cfg["profile"];let version=runtime_version(profile);let sprx=runtime_sprx(version);if sprx.len()<4096{return Err(error("missing network SPRX build"))}
    // Use the actually connected IPv4 address (hostname may be configured).
    let peer=network::runtime_endpoint(cfg)?;
    let saved_title_settings=if require_server_policy {
        crate::dual_free::strict_saved_text_for_title(peer,tid)?
    } else { crate::dual_free::saved_text_for_title(peer,tid) };
    // Keep old cached data intact, but never activate its policy in 6.0 FREE.
    let mut saved_title_settings=saved_title_settings.lines().filter(|line|
        !line.starts_with("ssd=") && !line.starts_with("ssd_") && !line.starts_with("telemetry=")
    ).collect::<Vec<_>>().join("\n");
    saved_title_settings.push_str("\nssd=0\ntelemetry=0\n");
    let ssd_enabled=false;
    let mut verified_archive: Option<[u8;16]> = None;
    let ip=peer.ip().octets();let prefix=network::string(cfg,"remote_root")?.as_bytes();
    if prefix.len()>4000{return Err(error("network path exceeds runtime limit"))}
    
    // RC49_MODULE_OVERRIDE
    let global=network::load()?;

    // RC49_VERSION_OVERRIDES
    let mut effective_override=global["module_override"].clone();

    if effective_override["enabled"]==true{
        if let Some(selected)=global["module_override"]["versions"]
            .get(version)
        {
            for k in [
                "workers","timeout_sec",
                "debug","logging","reconnect"
            ]{
                if !selected[k].is_null(){
                    effective_override[k]=selected[k].clone();
                }
            }
        }
    }

    let overrides=&effective_override;


    let mut resolved_options=cfg["options"].clone();
    let mut resolved_profile=cfg["profile"].clone();

    if overrides["enabled"]==true{
        for k in ["workers","timeout_sec"]{
            if !overrides[k].is_null(){
                resolved_options[k]=overrides[k].clone();
            }
        }

        for k in ["reconnect","debug","logging"]{
            if !overrides[k].is_null(){
                resolved_profile[k]=overrides[k].clone();
            }
        }
    }

    let options=&resolved_options;
    let profile=&resolved_profile;

    let timeout=network::num(options,"timeout_sec")?.clamp(1,60)as u8;
    let workers=if split {4u8}else{network::num(options,"workers")?.clamp(1,8)as u8};
    let flags=u8::from(network::flag(profile,"debug"))|u8::from(network::flag(profile,"logging"))*2|u8::from(network::flag(profile,"reconnect"))*4;
    network::validate_staged_index(app0)?;
    // Always provision the shared meter, independent of Learning or SSD Assist.
    atomic_bytes(&app0.join("banana-io.stats"),
        &[0u8; crate::ssd_control_wire::IO_SNAPSHOT_LEN * 2], 0o644)?;
    let flags=if split {
        let candidates=usb_candidates(state,tid);
        let plan=network::split_plan(cfg,app0,&candidates,||state.mutation_hold()).map_err(|e|{log!("USB preflight {tid}: {e}");e})?;
        let locator=network::usb_runtime_locator(&plan)?;
        let archive:[u8;16]=plan[16..32].try_into().map_err(|_|error("Invalid archive identity"))?;
        let (staged_header,_)=usb_index_header(&app0.join("ampr_zstd.index"))?;
        let (_,alias)=usb_locator_root(&locator,&staged_header).ok_or_else(||error("Invalid first USB locator"))?;
        let remaining:Vec<_>=candidates.into_iter().filter(|p|!p.starts_with(Path::new(alias))).collect();
        let second=if remaining.is_empty(){None}else{
            match network::split_plan(cfg,app0,&remaining,||state.mutation_hold()) {
                Ok(plan)=>Some(network::usb_runtime_locator(&plan)?),
                Err(e) if state.mutation_hold()=>return Err(e),
                Err(e)=>{log!("USB2 preflight {tid}: {e}");None}
            }
        };
        if state.mutation_hold(){return Err(error("Close active game first"))}
        remove_usb_locator(app0,"banana-replicas-2.bin")?;
        if let Some(second)=second {
            let (_,other)=usb_locator_root(&second,&staged_header).ok_or_else(||error("Invalid second USB locator"))?;
            if alias==other {return Err(error("USB sources must have distinct aliases"))}
            atomic_bytes(&app0.join("banana-replicas-2.bin"),&second,0o644)?;
            log!("USB2 verified {tid}: {other}");
        }
        atomic_bytes(&app0.join("banana-replicas.bin"),&locator,0o644)?;
        verified_archive = Some(archive);
        atomic_bytes(&app0.join("banana-dual.stats"),&[32u8;192],0o644)?;
        atomic_bytes(&app0.join("banana-dual.conf"),saved_title_settings.as_bytes(),0o644)?;
        atomic_bytes(&app0.join("banana-dual.active"),&[32u8;192],0o644)?;
        flags | 0x40
    } else {
        // A newly prepared Single mount must not retain an old
        // Dual source locator from a reused staging cache.
        remove_usb_locator(app0,"banana-replicas.bin")?;
        remove_usb_locator(app0,"banana-replicas-2.bin")?;

        // Single uses the shared settings for SSD assist, telemetry and I/O monitoring.
        let saved=saved_title_settings;
        let conf=app0.join("banana-dual.conf");
        if saved.contains("telemetry=")
            || saved.contains("ssd=1")
            || saved.lines().any(|line| line == "meter=1") {
            atomic_bytes(&app0.join("banana-dual.stats"),&[32u8;192],0o644)?;
            atomic_bytes(&conf,saved.as_bytes(),0o644)?;
        } else if let Err(e)=std::fs::remove_file(&conf) {
            if e.kind()!=io::ErrorKind::NotFound{return Err(e)}
        }
        flags
    };
    // RC3.1.1 readers require reserved byte 17 to be zero.
    let mut b=b"BNET0001".to_vec();b.extend(ip);b.extend(peer.port().to_be_bytes());b.extend([timeout,flags,workers,0]);b.extend((prefix.len()as u16).to_be_bytes());b.extend(prefix);
    atomic_bytes(&app0.join("banana-network.bin"),&b,0o644)?;
    if ssd_enabled {
        // Provision only locally owned empty metadata before the title can
        // start. A verified USB source is still mandatory for actual copies.
        // Single can open an empty map without a USB copy; its existing
        // read mode and outside-game preparation policy remain unchanged.
        let initialized = (|| -> io::Result<bool> {
            let archive = match verified_archive {
                Some(archive) => archive,
                None => network::verified_staged_archive_id(cfg,app0,||state.mutation_hold())?,
            };
            crate::ssd_prepare::initialize_empty(app0,archive,&||!state.mutation_hold())
        })();
        match initialized {
            Ok(true) => { log!("{tid} SSD: initialized empty archive map"); }
            Ok(false) => { log!("{tid} SSD: existing archive map retained; runtime will validate"); }
            Err(e) => { log!("{tid} SSD initialization deferred: {e}"); }
        }
    }
    // Same fakelib preference as Kraken: fakelib2 is exclusive when present.
    // Short independent overlay path avoids FreeBSD11 statfs f_mntfromname truncation.
    let overlay=Path::new(ROOT).join("overlays").join(tid).join(network::now().to_string());network::local_dir(&overlay)?;
    let from_fakelib2=app0.join("fakelib2").is_dir();let src=app0.join(if from_fakelib2{"fakelib2"}else{"fakelib"});
    let mode=profile["fakelib"].as_str().unwrap_or("auto");
    if mode!="off"&&!network::flag(profile,"emulators_only"){copy_libs(&src,&overlay,mode=="full",from_fakelib2)?;}
    if (network::flag(profile,"playgo")||network::flag(profile,"force_playgo"))&&!overlay.join("libScePlayGo.sprx").exists(){atomic_bytes(&overlay.join("libScePlayGo.sprx"),include_bytes!("../vendor/pgo_stub/libScePlayGo.sprx"),0o777)?;}
    // Explicit DLC opt-in. Never mix a game-supplied DLC set with bundled modules.
    let dlc:[(&str,&[u8]);3]=[("libSceAppContent.sprx",include_bytes!("../vendor/dlc_emu/libSceAppContent.sprx")),("libSceNpEntitlementAccess.sprx",include_bytes!("../vendor/dlc_emu/libSceNpEntitlementAccess.sprx")),("libSceGameUpdate.sprx",include_bytes!("../vendor/dlc_emu/libSceGameUpdate.sprx"))];
    if profile["dlc"]=="on"&&!dlc.iter().any(|(name,_)|overlay.join(name).exists()){for (name,bytes) in dlc{atomic_bytes(&overlay.join(name),bytes,0o777)?;}}
    atomic_bytes(&overlay.join("libSceAmpr.sprx"),sprx,0o777)?;
    // No global tune file is used by this SPRX. The upstream fixed memory
    // ledger still limits actual cache size and worker count.
    Ok(overlay)
}
// Ownership is always keyed by the original title ID, never by folder name.
fn guard_source(state:&State,tid:&str,cfg:&Value,p:&str)->io::Result<()> {
    if !valid_tid(tid){return Err(error("unsupported PS5 title ID"))}
    crate::web::physical_install_guard_tid(tid)?;
    match read_record(tid){
        Ok(v)=>{
            if v["status"]=="uninstall_pending"{return Err(error("complete network uninstall first"))}
            if v["host"]!=cfg["host"]||v["port"]!=cfg["port"]||v["remote_root"].as_str()!=Some(p){return Err(error("title already owned by another network source; uninstall first"))}
            let app0=owner_path(tid,&v)?;
            if fs::symlink_metadata(&app0).is_err(){return Err(error("registered network cache missing"))}
        },
        Err(e) if e.kind()==io::ErrorKind::NotFound=>{
            if state.titles.lock().unwrap().contains(tid)||crate::web::network_home_present(tid)?{return Err(error("title already has a local/foreign Home installation; uninstall it explicitly first"))}
        },Err(e)=>return Err(e),
    }Ok(())
}
pub(crate) fn describe(state:&State,tid:&str,cfg:Option<&Value>,path:Option<&str>)->Value {
    if !valid_tid(tid){return json!({"state":"unknown","detail":"Title ID not verified"})}
    let running=state.running.lock().unwrap().contains(tid);
    let physical=crate::web::physical_install_evidence(tid);
    let mut result=match physical {
        Ok(Some(p))=>json!({"state":"native","detail":format!("Console install protected: {}",p.display())}),
        Err(e)=>json!({"state":"unknown","detail":e.to_string()}),
        Ok(None)=>match read_record(tid){
            Ok(v)=>{let same=cfg.zip(path).map(|(c,p)|v["host"]==c["host"]&&v["port"]==c["port"]&&v["remote_root"].as_str()==Some(p)).unwrap_or(true);
                let m=owner_path(tid,&v).map(|p|register::network_mount_health(tid,&p)).unwrap_or("unknown");
                let home=register::home_db_presence(tid).ok().map(|(_,b)|b);
                let status=if !same{"other_network"}else if v["status"]=="installed"{"network"}else{"pending"};
                let prepared=if home==Some(true)&&m=="mounted"&&v["status"]=="installed"{owner_path(tid,&v).ok().and_then(|p|network::read_json_file(&p.join("network.json"),16*1024*1024).ok()).map(|p|p["profile"].clone())}else{None};
                json!({"state":status,"mount":m,"home":home,"detail":v["status"],"source":v["remote_root"],"host":v["host"],"port":v["port"],"read_mode":v["read_mode"],"prepared_profile":prepared})},
            Err(e)if e.kind()==io::ErrorKind::NotFound=>{let managed=state.titles.lock().unwrap().contains(tid);match crate::web::network_home_present(tid){Ok(b)if b||managed=>json!({"state":"local_or_foreign","detail":"Existing Home entry or mount; protected"}),Ok(_)=>json!({"state":"available","detail":"No existing Home owner found"}),Err(e)=>json!({"state":"unknown","detail":e.to_string()})}},
            Err(e)=>json!({"state":"unknown","detail":e.to_string()}),
        }
    };result["running"]=json!(running);result
}
pub(crate) fn install(state:&State,body:&[u8])->io::Result<Value>{
    if state.mutation_hold(){return Err(error("close active game first"))}
    network::progress_phase("ownership_check","",0,0);
    let request:Value=serde_json::from_slice(body).map_err(io::Error::other)?;
    let requested=read_mode(&request)?;
    let source=network::string(&request,"path")?;let settings=network::load()?;
    let (expected_tid,_,_)=network::inspect_game(&settings,source)?;
    if let Some(expected)=request["expected_title_id"].as_str() {
        if expected != expected_tid { return Err(error("Refresh source title changed")); }
    }
    guard_source(state,&expected_tid,&settings,source)?;
    let (rc,s)=network::handle("POST","/api/banana-network/stage",body,||state.mutation_hold());
    let staged:Value=serde_json::from_str(&s).map_err(io::Error::other)?;
    if rc!=200{return Err(error(staged["error"].as_str().unwrap_or("cache preparation failed")))}
    let app0=PathBuf::from(network::string(&staged,"path")?);
    let cfg=network::read_json_file(&app0.join("network.json"),16*1024*1024)?;
    let tid=network::string(&cfg,"title_id")?;
    if tid!=expected_tid{return Err(error("staged title ID mismatch"))}
    if let Some(expected)=request.get("expected_archive") {
        if !expected.is_object() || &cfg["archive"]!=expected {
            return Err(error("Registered archive changed; explicit Install to Home required"));
        }
        let manifest=network::read_json_file(&app0.join(".monkey-network-source.json"),16*1024*1024)?;
        if manifest["version"]!=request["expected_version"] {
            return Err(error("Registered title version changed; explicit Install to Home required"));
        }
    }
    crate::web::physical_install_guard_tid(tid)?;
    let had=match read_record(tid){Ok(v)=>Some(v),Err(e)if e.kind()==io::ErrorKind::NotFound=>None,Err(e)=>return Err(e)};
    if let Some(v)=&had {
        if v["status"]=="uninstall_pending" {return Err(error("complete network uninstall first"))}
        if v["host"]!=cfg["host"]||v["port"]!=cfg["port"]||v["remote_root"]!=cfg["remote_root"]{return Err(error("title already owned by another network source; uninstall first"))}
    } else {
        // Never replace a local virtual Home entry, an actual install or a
        // foreign pending registration even if the source is on an absent USB.
        if state.titles.lock().unwrap().contains(tid)||crate::web::network_home_present(tid)?{return Err(error("title already has a local/foreign Home installation; uninstall it explicitly first"))}
    }
    if state.mutation_hold(){return Err(error("game started during preparation"))}
    // Automatic: two compatible sources mean Dual FREE, one means Single. The
    // check is the same one Dual itself requires, done once at Mount.
    let (split,dual_warning)=match requested{
        Some(split)=>(split,None),
        None=>match network::split_plan(&cfg,&app0,&usb_candidates(state,tid),||state.mutation_hold()) {
            Ok(_)=>(true,None),
            Err(e)=>{
                let warning=format!("Automatic Dual preflight failed: {e}. Mounted mode will be Single.");
                log!("USB preflight {tid}: {warning}");
                network::log_event(&settings,"dual-preflight",&warning);
                (false,Some(warning))
            }
        },
    };
    if state.mutation_hold(){return Err(error("game started during preparation"))}
    network::progress_phase("runtime_overlay",tid,0,0);let overlay=prepare_runtime(state,split,&app0,&cfg,tid,request["require_server_policy"]==true)?;
    let manifest=network::read_json_file(&app0.join(".monkey-network-source.json"),16*1024*1024)?;
    let mut owner=json!({"schema":1,"status":"install_pending","read_mode":(if split {"split"} else {"single"}),"title_id":tid,"app0":app0,"overlay":overlay,"host":cfg["host"],"port":cfg["port"],"remote_root":cfg["remote_root"],"title_name":manifest["title_name"],"ampr":runtime_version(&cfg["profile"])});
    owner_path(tid,&owner)?;
    // Persist intent BEFORE calling the same installer. On error the title is
    // reserved for a retry; the local scanner cannot take over a partial install.
    network::atomic_json(&record(tid),&owner)?;
    state.direct_folders.lock().unwrap().remove(tid);
    if state.mutation_hold(){return Err(error("game started before registration"))}
    network::progress_phase("home_registration",tid,0,0);let already=register::is_registered(tid)&&register::home_db_presence(tid).is_ok_and(|(_,v)|v);
    if already{register::mount(tid,&app0,None)?;}else if !register::register(tid,&app0,&app0.join("sce_sys"),None)?{register::install_all(&[tid.to_owned()])?;}
    network::progress_phase("verify_home",tid,0,0);let mut visible=false;
    for _ in 0..20 {if register::home_db_presence(tid).is_ok_and(|(_,v)|v){visible=true;break}std::thread::sleep(std::time::Duration::from_millis(250));}
    if !visible{return Err(error("installer returned but Home row is not yet visible; retry Install to Home"))}
    owner["status"]=json!("installed");network::atomic_json(&record(tid),&owner)?;
    state.titles.lock().unwrap().insert(tid.to_owned());

    let ssd_queued = staged_ssd_enabled(tid)
        && crate::ssd_idle::enqueue(tid, "installed");

    state.wake();

    // Cleanup is optional maintenance, never a reason to report a successful install as failed.
    // Require a verified live nullfs for automatic cleanup, not only a visible Home row.
    let cleanup=if request["preserve_old_cache"]==true {json!({"ok":true,"skipped":["source switch retains previous cache generations"]})}else if register::network_mount_health(tid,&app0)=="mounted" {
        network::progress_phase("clear_old_cache",tid,0,0);
        match crate::network_cleanup::clean(Path::new(ROOT),Some((&app0,tid)),||state.mutation_hold(),crate::web::mount_table){Ok(v)=>v,Err(e)=>json!({"ok":false,"skipped":[e.to_string()]})}
    }else{json!({"ok":false,"skipped":["new mount not verified; old caches retained"]})};
    Ok(json!({"ok":true,"title_id":tid,"path":app0,"home_installed":true,"launch_ready":true,"message":dual_warning.as_ref().map(|warning|format!("Network game mounted and registered. {warning}")).unwrap_or_else(||"Network game mounted and registered. Start its own title from PS5 Home.".to_owned()),"read_mode":(if split {"split"}else{"single"}),"dual_warning":dual_warning,"runtime":format!("Banana AMPR {} Network",runtime_version(&cfg["profile"])),"cleanup":cleanup,"ssd_preparation_queued":ssd_queued}))
}
// A saved policy needs a freshly staged mount, not a live remount of an
// executing title. This queue owns no mount paths: the existing installer
// and its work lock/mutation holds remain the sole mutation authority.
const HOME_REFRESH_LIMIT: usize = 32;
#[derive(Clone)]
struct HomeRefresh {
    title: String,
    owner: Value,
    strict_policy: bool,
}
struct HomeRefreshQueue {
    pending: std::collections::VecDeque<HomeRefresh>,
    active: Option<String>,
    last: Option<Value>,
}
static HOME_REFRESH: std::sync::Mutex<HomeRefreshQueue> = std::sync::Mutex::new(HomeRefreshQueue {
    pending: std::collections::VecDeque::new(), active: None, last: None,
});
pub(crate) fn refresh_owner(tid:&str)->io::Result<Value> {
    let owner=read_record(tid)?;
    if owner["status"]!="installed" || owner["title_id"].as_str()!=Some(tid) {
        return Err(error("Verified installed network title required"));
    }
    crate::web::physical_install_guard_tid(tid)?;
    let app0=owner_path(tid,&owner)?;
    if !register::is_registered(tid) || !register::home_db_presence(tid).is_ok_and(|(_,visible)|visible)
        || register::network_mount_health(tid,&app0)!="mounted" {
        return Err(error("Home owner or mount not verified; refresh not queued"));
    }
    let cfg=network::load()?;
    if cfg["enabled"]!=true || cfg["host"]!=owner["host"] || cfg["port"]!=owner["port"] {
        return Err(error("Configured server differs from registered source"));
    }
    if !matches!(owner["read_mode"].as_str(),Some("single"|"split")) {
        return Err(error("Registered read mode unavailable"));
    }
    Ok(owner)
}
fn same_refresh_owner(a:&Value,b:&Value)->bool {
    // Overlay/app0 generation changes invalidate an earlier queued request.
    ["status","title_id","app0","overlay","host","port","remote_root","read_mode"]
        .iter().all(|key|a[*key]==b[*key])
}
fn queue_refresh(q:&mut HomeRefreshQueue,job:HomeRefresh)->bool {
    if let Some(old)=q.pending.iter_mut().find(|old|old.title==job.title) {
        // Never downgrade a pending saved-policy refresh to a fallback one.
        if same_refresh_owner(&old.owner,&job.owner) {
            old.strict_policy |= job.strict_policy;
        } else { *old=job; }
        return true;
    }
    if q.pending.len()>=HOME_REFRESH_LIMIT {return false;}
    q.pending.push_back(job); true
}
pub(crate) fn queue_home_refresh(state:&State,body:&[u8])->io::Result<Value> {
    if body.len()>1024 {return Err(error("Home refresh request too large"));}
    let request:Value=serde_json::from_slice(body).map_err(io::Error::other)?;
    let tid=network::string(&request,"title_id")?;
    let owner=refresh_owner(tid)?;
    if let Some(expected)=request.get("expected_source") {
        if !expected.is_object() || expected["path"]!=owner["remote_root"] || expected["host"]!=owner["host"] || expected["port"]!=owner["port"] {
            return Err(error("Saved profile source no longer matches Home owner"));
        }
    }
    let job=HomeRefresh { title:tid.to_owned(), owner, strict_policy:request["require_server_policy"]==true };
    if !queue_refresh(&mut HOME_REFRESH.lock().unwrap(),job) {return Err(error("Home refresh queue is full"));}
    state.wake();
    Ok(json!({"ok":true,"queued":true,"title_id":tid,"held":state.mutation_hold()}))
}
pub(crate) fn home_refresh_status(state:&State)->Value {
    let q=HOME_REFRESH.lock().unwrap();
    json!({"held":state.mutation_hold(),"pending":q.pending.iter().map(|j|&j.title).collect::<Vec<_>>(),
           "active":q.active,"last":q.last})
}
/// Called only from the existing idle scan while it holds State::work.
/// One request per pass; failures are reported, not retried blindly after
/// a potentially partial install. The user can retry after re-verification.
pub(crate) fn process_home_refresh(state:&State) {
    if state.mutation_hold(){return;}
    // A queued refresh wins over offline filling. Keep the refresh queued
    // while the physical writer finishes its current safe boundary.
    if !HOME_REFRESH.lock().unwrap().pending.is_empty()
        && !crate::ssd_idle::request_drain() { return; }
    let job={let mut q=HOME_REFRESH.lock().unwrap();
        let Some(job)=q.pending.pop_front() else{return;};q.active=Some(job.title.clone());job};
    if state.mutation_hold(){
        let mut q=HOME_REFRESH.lock().unwrap();q.active=None;
        if !q.pending.iter().any(|j|j.title==job.title){
            if q.pending.len()<HOME_REFRESH_LIMIT {q.pending.push_front(job);}
            else {q.last=Some(json!({"title_id":job.title,"state":"failed","error":"Queue full during hold; retry refresh"}));}
        }
        return;
    }
    let result=(||->io::Result<Value>{
        let owner=refresh_owner(&job.title)?;
        if !same_refresh_owner(&owner,&job.owner){return Err(error("Registered source changed; request refresh again"));}
        let app0=owner_path(&job.title,&owner)?;
        let cfg=network::read_json_file(&app0.join("network.json"),16*1024*1024)?;
        let manifest=network::read_json_file(&app0.join(".monkey-network-source.json"),16*1024*1024)?;
        if cfg["archive"]["verified"]!=true||!manifest["version"].is_string(){return Err(error("Registered archive/version not verified"));}
        let request=json!({"path":owner["remote_root"],"read_mode":owner["read_mode"],"force":false,
            "preserve_old_cache":true,"expected_title_id":job.title,"require_server_policy":job.strict_policy,
            "expected_archive":cfg["archive"],"expected_version":manifest["version"]});
        if state.mutation_hold(){return Err(error("Game started before refresh; request refresh again after closing"));}
        let result=install(state,&serde_json::to_vec(&request).map_err(io::Error::other)?)?;
        if result["ok"]!=true||result["title_id"].as_str()!=Some(job.title.as_str()) {
            return Err(error("Home refresh acknowledgement unavailable"));
        }
        // Existing install's completion and current mounted Home evidence
        // are both required; neither is a live runtime policy acknowledgement.
        refresh_owner(&job.title)?;
        Ok(result)
    })();
    let last=match result {
        Ok(v)=>json!({"title_id":job.title,"state":"refreshed","result":v}),
        Err(e)=>json!({"title_id":job.title,"state":"failed","error":e.to_string()}),
    };
    log!("Home refresh {}: {}",job.title,last["state"]);
    let mut q=HOME_REFRESH.lock().unwrap();q.active=None;q.last=Some(last);
    if !q.pending.is_empty(){state.wake();}
}

#[cfg(test)]
mod home_refresh_tests {
    use super::*;
    fn job(title:&str,source:&str,strict:bool)->HomeRefresh {
        HomeRefresh{title:title.into(),owner:json!({"title_id":title,"remote_root":source,"read_mode":"single","status":"installed","app0":"cache","overlay":"overlay","host":"server","port":18773}),strict_policy:strict}
    }
    #[test]
    fn refresh_queue_is_bounded_and_deduplicates_without_downgrade(){
        let mut q=HomeRefreshQueue{pending:std::collections::VecDeque::new(),active:None,last:None};
        assert!(queue_refresh(&mut q,job("PPSA00001","first",true)));
        assert!(queue_refresh(&mut q,job("PPSA00001","first",false)));
        assert_eq!(q.pending.len(),1);assert!(q.pending[0].strict_policy);
        assert!(queue_refresh(&mut q,job("PPSA00001","second",false)));
        assert_eq!(q.pending[0].owner["remote_root"],"second");
        for i in 2..=HOME_REFRESH_LIMIT{assert!(queue_refresh(&mut q,job(&format!("PPSA{i:05}"),"root",false)));}
        assert!(!queue_refresh(&mut q,job("PPSA99999","root",true)));
        assert_eq!(q.pending.len(),HOME_REFRESH_LIMIT);
    }
    #[test]
    fn stale_owner_cannot_refresh_another_source_or_mode(){
        let a=job("PPSA00001","first",true).owner;
        let mut b=a.clone();assert!(same_refresh_owner(&a,&b));
        for (key,value) in [("remote_root","different"),("read_mode","split"),("overlay","other"),("host","other")]{
            b=a.clone();b[key]=json!(value);assert!(!same_refresh_owner(&a,&b));
        }
    }
}

pub(crate) fn reconcile_deleted(state:&State){if crate::ssd_idle::active(){return}for v in list(){if state.mutation_hold(){return}let Some(tid)=v["title_id"].as_str().filter(|t|valid_tid(t))else{continue};if v["status"]!="installed"||crate::web::physical_install_guard_tid(tid).is_err(){continue}if !crate::web::network_home_present(tid).is_ok_and(|present|!present){continue}let Ok(path)=owner_path(tid,&v)else{continue};if register::network_mount_health(tid,&path)!="missing"{continue}if crate::monkey_policy::disarm_home(tid).is_err(){continue}if finish_uninstall(tid).is_ok(){state.titles.lock().unwrap().remove(tid);log!("{tid}: absent network Home reconciled; original data and cache retained");}}}
pub(crate) fn restore(state:&State){
    if state.mutation_hold(){return}
    let ids = active_ids();

    crate::ssd_idle::registered(
        &ids,
        ids.iter().any(|tid| staged_ssd_enabled(tid)),
    );

    // Notify only on a newly scanned USB candidate. This never approves
    // a source: prepare_registered repeats the original full verification.
    let usb_sources = {
        let games = state.games.lock().unwrap();
        games.iter()
            .filter(|g| g.src.kind == crate::scan::Kind::Folder(crate::scan::Packing::Zstd)
                && (0..=7).any(|i| g.src.path.starts_with(format!("/mnt/usb{i}"))))
            .map(|g| (g.src.title_id.clone(), g.src.path.clone()))
            .collect()
    };
    crate::ssd_idle::usb_sources(usb_sources);

    // Registration/mount repair is a cache lifecycle operation. Continue
    // updating the scan and queue while a preparation lease is active.
    if crate::ssd_idle::active() { return; }
    for tid in ids{if state.mutation_hold(){break}let Some(p)=active_path(&tid)else{continue};
        if crate::web::physical_install_guard_tid(&tid).is_err(){state.titles.lock().unwrap().remove(&tid);continue}
        // Never recreate a title the user removed directly from Home.
        if !register::is_registered(&tid)||!register::home_db_presence(&tid).is_ok_and(|(_,visible)|visible){state.titles.lock().unwrap().remove(&tid);continue}
        if matches!(register::network_mount_health(&tid,&p),"foreign"|"uncertain"|"unknown"|"unreadable"){state.titles.lock().unwrap().remove(&tid);continue}
        match register::mount(&tid,&p,None){Ok(())=>{state.titles.lock().unwrap().insert(tid);},Err(e)=>log!("network remount {tid}: {e}")}
    }
}
pub(crate) fn list()->Vec<Value>{let Ok(items)=fs::read_dir(Path::new(ROOT).join("registered"))else{return Vec::new()};items.filter_map(|e|{let e=e.ok()?;let n=e.file_name();let tid=n.to_str()?.strip_suffix(".json")?;let v=read_record(tid).ok()?;Some(v)}).collect()}
pub(crate) fn begin_uninstall(tid:&str)->io::Result<()> {let mut v=read_record(tid)?;let p=owner_path(tid,&v)?;if matches!(register::network_mount_health(tid,&p),"foreign"|"uncertain"|"unknown"|"unreadable"){return Err(error("foreign or uncertain mount; uninstall refused"))}v["status"]=json!("uninstall_pending");network::atomic_json(&record(tid),&v)}
pub(crate) fn finish_uninstall(tid:&str)->io::Result<()>{fs::remove_file(record(tid))}
pub(crate) fn runtime_log(tid:&str)->io::Result<Value>{
    use std::io::{Read,Seek,SeekFrom};let v=read_record(tid)?;let base=owner_path(tid,&v)?;
    fn tail(p:&Path,max:u64)->io::Result<String>{
        let m=match fs::symlink_metadata(p){Ok(m)=>m,Err(e)if e.kind()==io::ErrorKind::NotFound=>return Ok(String::new()),Err(e)=>return Err(e)};
        if !m.is_file()||m.file_type().is_symlink(){return Err(error("unsafe log file"))}
        let mut f=fs::File::open(p)?;let len=f.metadata()?.len();f.seek(SeekFrom::Start(len.saturating_sub(max)))?;
        let mut s=String::new();f.read_to_string(&mut s)?;Ok(s)
    }
    let current=tail(&base.join("banana-runtime.log"),65536)?;
    let previous=tail(&base.join("banana-runtime.previous.log"),65536)?;
    Ok(json!({"ok":true,"title_id":tid,"current":current,"previous":previous}))
}

fn io_sample(dir: &Path) -> io::Result<Value> {
    use std::io::Read;
    use crate::ssd_control_wire::{IoSnapshot, IO_SNAPSHOT_LEN};
    let missing = || json!({"available": false});
    let path = dir.join("banana-io.stats");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(missing()),
        Err(e) => return Err(e),
    };
    if !metadata.is_file() || metadata.len() != (2 * IO_SNAPSHOT_LEN) as u64 {
        return Ok(missing());
    }
    let mut bytes = [0; 2 * IO_SNAPSHOT_LEN];
    fs::File::open(path)?.read_exact(&mut bytes)?;
    if bytes[..IO_SNAPSHOT_LEN] != bytes[IO_SNAPSHOT_LEN..] {
        return Ok(missing());
    }
    let Some(s) = IoSnapshot::decode(&bytes[..IO_SNAPSHOT_LEN]) else {
        return Ok(missing());
    };
    let Some(age_ms) = crate::sys::uptime_ms().checked_sub(s.sample_us / 1000) else {
        return Ok(missing());
    };
    let row = |index: usize| {
        if s.measured & (1 << index) == 0 {
            return Value::Null;
        }
        let r = s.rows[index];
        json!({
            "bytes": r.total.bytes, "reads": r.total.reads,
            "errors": r.total.errors, "latency_sum_us": r.total.latency_us,
            "latency_peak_us": (r.total.reads != 0).then_some(r.total.peak_us),
            "average_latency_us": r.total.latency_us.checked_div(r.total.reads),
            "interval_bytes": r.interval.bytes, "interval_reads": r.interval.reads,
            "interval_errors": r.interval.errors, "interval_latency_us": r.interval.latency_us
        })
    };
    let mut result=json!({
        "available": true, "age_ms": age_ms, "session": s.session.to_string(),
        "sample_us": s.sample_us, "span_us": s.span_us,
        "active_mode": s.active_mode, "usb_state": s.usb_state,
        "ssd_gate": crate::ssd_control_wire::ssd_gate_reason(s.ssd_gate),
        "lan": row(0), "usb": row(1)
    });
    if bytes.starts_with(b"MIO3"){
        result["usb2"]=row(2);
        result["source_layout"]=json!("lan_usb1_usb2");
        result.as_object_mut().unwrap().remove("ssd_gate");
    }else{result["ssd"]=row(2);}
    Ok(result)
}

pub(crate) fn dual_meter(tid:&str)->io::Result<Value>{
    use std::io::Read;
    let v=read_record(tid)?;
    let dir=owner_path(tid,&v)?;
    let from_server = || -> io::Result<Value> {
        let root = network::string(&v, "remote_root")?.as_bytes();
        let endpoint = crate::ssd_idle::staged_endpoint(
            &preparation_file(&dir.join("banana-network.bin"), 4020)?, root)?;
        crate::ssd_control::monitor_io(endpoint, root)
    };
    let (io, origin) = match from_server() {
        Ok(sample) => (sample, "server"),
        Err(_) => (io_sample(&dir)?, "local"),
    };
    // Legacy values are optional compatibility output, never a dependency
    // of the new measurement display.
    let old_text = |name: &str| -> String {
        let path = dir.join(name);
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len()==192) {
            return String::new();
        }
        let mut bytes=[0u8;192];
        if fs::File::open(&path).and_then(|mut file| file.read_exact(&mut bytes)).is_err() {
            return String::new();
        }
        std::str::from_utf8(&bytes).unwrap_or("").trim().to_owned()
    };
    Ok(json!({"sample":old_text("banana-dual.stats"),
        "active":old_text("banana-dual.active"),"io":io,"origin":origin}))
}

/// Enqueue only. The existing maintenance worker owns physical writes.
pub(crate) fn queue_preparation(
    state: &State,
    body: &[u8],
) -> io::Result<Value> {
    let req: Value = serde_json::from_slice(body)
        .map_err(io::Error::other)?;

    let tid = network::string(&req, "title_id")?;

    if active_path(tid).is_none() {
        return Err(error("Verified installed network title required"));
    }

    if !staged_ssd_enabled(tid) {
        return Err(error("Enable SSD Assist for this title and refresh Home mount first"));
    }

    if !crate::ssd_idle::enqueue(tid, "manual") {
        return Err(error("SSD preparation queue is full"));
    }

    state.wake();

    Ok(json!({
        "ok": true,
        "queued": true,
        "title_id": tid,
    }))
}

/// Read bounded local generated files without following a symlink.
fn preparation_file(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let before = fs::symlink_metadata(path)?;

    if !before.is_file()
        || before.file_type().is_symlink()
        || before.nlink() != 1
        || before.len() > max
    {
        return Err(error("Unsafe SSD preparation input"));
    }

    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;

    let actual = file.metadata()?;

    if !actual.is_file()
        || actual.dev() != before.dev()
        || actual.ino() != before.ino()
        || actual.len() != before.len()
    {
        return Err(error("SSD preparation input changed"));
    }

    let mut bytes = Vec::new();

    file.take(max + 1).read_to_end(&mut bytes)?;

    if bytes.len() as u64 != before.len() {
        return Err(error("SSD preparation input changed during read"));
    }

    Ok(bytes)
}

fn staged_ssd_enabled(_: &str) -> bool {false}

fn prepare_registered(
    state: &State,
    tid: &str,
    allowed: &dyn Fn() -> bool,
    published: &dyn Fn(),
    evicted: &dyn Fn(),
) -> io::Result<Value> {
    if !allowed() {
        return Err(error("Engine on hold"));
    }

    let owner = read_record(tid)?;

    if owner["status"] != "installed" {
        return Err(error("Network title is not installed"));
    }

    crate::web::physical_install_guard_tid(tid)?;

    if !register::is_registered(tid)
        || !register::home_db_presence(tid)
            .is_ok_and(|(_, visible)| visible)
    {
        return Err(error("Network Home ownership not verified"));
    }

    let app0 = owner_path(tid, &owner)?;

    if register::network_mount_health(tid, &app0) != "mounted" {
        return Err(error("Network mount is not verified"));
    }

    let cfg = network::read_json_file(
        &app0.join("network.json"),
        16 * 1024 * 1024,
    )?;

    if cfg["title_id"].as_str() != Some(tid)
        || cfg["archive"]["verified"] != true
        || cfg["archive"]["format"] != "zstd"
        || cfg["host"] != owner["host"]
        || cfg["port"] != owner["port"]
        || cfg["remote_root"] != owner["remote_root"]
    {
        return Err(error("Registered SSD source identity mismatch"));
    }

    let version = runtime_version(&cfg["profile"]);

    if owner["ampr"].as_str() != Some(version) {
        return Err(error("Registered runtime version mismatch"));
    }

    let installed = overlay_path(tid, &owner)?
        .join("libSceAmpr.sprx");

    let bundled = runtime_sprx(version);

    let actual = preparation_file(
        &installed,
        bundled.len() as u64,
    )?;

    if !crate::ssd_idle::runtime_ready(bundled, &actual) {
        return Ok(json!({
            "state": "deferred",
            "deferred_reason": "refresh_runtime",
            "detail": "Refresh Home mount with the new lock-aware runtime"
        }));
    }

    let conf = match preparation_file(
        &app0.join("banana-dual.conf"),
        4096,
    ) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(json!({
                "state": "disabled",
                "detail": "SSD is not enabled in the staged runtime"
            }));
        }
        Err(e) => return Err(e),
    };

    let conf = std::str::from_utf8(&conf)
        .map_err(io::Error::other)?;

    let Some(bounds) = crate::ssd_idle::staged_bounds(conf)? else {
        return Ok(json!({
            "state": "disabled",
            "detail": "Refresh Home mount after enabling SSD Assist"
        }));
    };

    if !allowed() {
        return Err(error("Engine on hold"));
    }

    let root = network::string(&cfg, "remote_root")?.as_bytes();

    let endpoint = crate::ssd_idle::staged_endpoint(
        &preparation_file(&app0.join("banana-network.bin"), 4020)?,
        root,
    )?;

    // Revalidate the actual attached USB archive against the staged
    // index and volume identities. No cached compatibility guess.
    network::validate_staged_index(&app0)?;

    let candidates = usb_candidates(state, tid);

    if candidates.is_empty() {
        return Ok(json!({
            "state": "deferred",
            "deferred_reason": "usb_unavailable",
            "detail": "Compatible USB source not currently available"
        }));
    }

    let plan = network::split_plan(
        &cfg,
        &app0,
        &candidates,
        || !allowed(),
    )?;

    let archive: [u8; 16] = plan.get(16..32)
        .ok_or_else(|| error("Missing verified archive identity"))?
        .try_into()
        .map_err(|_| error("Invalid verified archive identity"))?;

    let replica = crate::ssd_prepare::VerifiedReplica::from_plan(
        &plan,
        archive,
    )?;

    if !allowed() {
        return Err(error("Engine on hold"));
    }

    let report = crate::ssd_control::prepare(
        endpoint,
        root,
        &app0,
        &replica,
        bounds,
        crate::dual_free::offline_options_for_title(endpoint,tid)?,
        allowed,
        published,
        evicted,
    )?;

    let ready = report.shrink_reserved.is_none()
        && report.copied == report.missing_before;

    let (status, detail) = match report.shrink_reserved {
        Some(0) => (
            "shrink_blocked",
            "No safely eligible SSD eviction candidates",
        ),

        Some(_) if report.removed == 0 => (
            "shrink_deferred",
            "No physical eviction completed before the reservation ended",
        ),

        Some(_) if !report.inventory_synced => (
            "shrink_paused",
            "Physical removals completed; inventory synchronization pending",
        ),

        Some(_) => (
            "shrunk",
            "Verified physical SSD removals synchronized",
        ),

        None if ready => (
            "ready",
            "All requested missing blocks prepared",
        ),

        None => (
            "partial",
            "Only the currently permitted blocks were prepared",
        ),
    };

    Ok(json!({
        "state": status,
        "desired_blocks": report.desired,
        "missing_before": report.missing_before,
        "remaining_missing": report.missing_after,
        "used_blocks": report.used_blocks,
        "room_blocks": report.room_blocks,
        "removed_blocks": report.removed,
        "shrink_reserved_blocks": report.shrink_reserved,
        "inventory_synced": report.inventory_synced,
        "detail": detail
    }))
}

/// Dedicated offline worker. No scan or management lock is held during
/// USB/SSD IO, network exchanges, inventory sync, or publication.
pub(crate) fn run_idle_preparation(state: std::sync::Arc<State>) {
    loop {
        prepare_idle_one(&state);
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Admit under the existing lifecycle lock, then drop it immediately.
/// The queue's active entry protects the registered cache generation until
/// the physical writer and its file lock have been released.
fn prepare_idle_one(state: &State) {
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };

    if !crate::ssd_idle::has_ready() { return; }
    let (job, generation) = {
        let Ok(_work) = state.work.try_lock() else { return; };
        if state.mutation_hold()
            || !HOME_REFRESH.lock().unwrap().pending.is_empty()
        {
            return;
        }
        let generation = crate::dual_free::generation();
        let Some(job) = crate::ssd_idle::take() else { return; };
        (job, generation)
    };

    let started = Instant::now();
    let budget = Duration::from_secs(120);
    let copied = Cell::new(0u32);
    let removed = Cell::new(0u32);

    let allowed = || {
        !state.mutation_hold()
            && !crate::ssd_idle::draining()
            && crate::dual_free::generation() == generation
            && started.elapsed() < budget
    };

    let published = || {
        let n = copied.get().saturating_add(1);

        copied.set(n);

        crate::ssd_idle::progress(&job.title, n);
    };

    let evicted = || {
        let n = removed.get().saturating_add(1);

        removed.set(n);

        crate::ssd_idle::removal_progress(&job.title, n);
    };

    let result = prepare_registered(
        state,
        &job.title,
        &allowed,
        &published,
        &evicted,
    );

    let retry;
    let status = match result {
        Ok(value) => {
            // Reinspect after real progress only. A capacity-limited
            // partial result must not produce a busy retry loop.
            retry = crate::ssd_idle::retry_after_success(
                &value, copied.get(), removed.get(),
            ) && crate::dual_free::generation() == generation;

            value
        },

        Err(e) => {
            let unchanged =
                crate::dual_free::generation() == generation;

            let game_hold = state.mutation_hold();
            let drain = crate::ssd_idle::draining();
            let budget_used = started.elapsed() >= budget;

            // One automatic retry on a transient connection/lock failure.
            // Repeated zero-progress errors are not an infinite retry loop.
            let transient = matches!(e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::UnexpectedEof | io::ErrorKind::Interrupted);
            retry = unchanged
                && (game_hold || drain
                    || removed.get() > 0
                    || (budget_used && copied.get() > 0)
                    || (transient && (copied.get() > 0 || job.reason != "resume")));

            json!({
                "state": if !unchanged {
                    "cancelled"
                } else if retry {
                    "paused"
                } else {
                    "failed"
                },
                "detail": e.to_string(),
                "inventory_synced": false
            })
        }
    };

    log!(
        "{} offline SSD: {} copied, {} removed, {} ({})",
        job.title,
        copied.get(),
        removed.get(),
        status["state"].as_str().unwrap_or("unknown"),
        status["detail"].as_str().unwrap_or("")
    );

    crate::ssd_idle::complete(&job, status, retry);
    // Wake a queued Home refresh immediately after the physical lock drains.
    // Do not repeatedly wake the scan for a normal completed preparation.
    if !HOME_REFRESH.lock().unwrap().pending.is_empty() {
        state.wake();
    }
}
