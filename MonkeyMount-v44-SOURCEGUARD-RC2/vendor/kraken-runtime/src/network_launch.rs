// Modified by Monkey Incorporate, 2026-12-08 — SourceGuard RC1 management and compatibility integration.
//! Network-only Home installation and mount ownership. Uses the existing
//! Kraken installer/overlay infrastructure, not the local cache or profiles.
use std::{fs,io,io::Write,os::unix::fs::PermissionsExt,path::{Path,PathBuf}};
use serde_json::{json,Value};
use crate::{network,register,web::State};
const ROOT:&str="/data/MonkeyNetwork";
const SPRX_052:&[u8]=include_bytes!("../vendor/banana-ampr-network/libSceAmpr.sprx");
const SPRX_051:&[u8]=include_bytes!("../vendor/banana-ampr-network-051/libSceAmpr.sprx");
fn runtime_version(profile:&Value)->&'static str{if profile["ampr"]=="0.5.1"{"0.5.1"}else{"0.5.2"}}
fn error(s:impl Into<String>)->io::Error{io::Error::other(s.into())}
fn valid_tid(t:&str)->bool{crate::scan::valid_tid(t)&&t.starts_with("PPSA")}
fn record(tid:&str)->PathBuf{Path::new(ROOT).join("registered").join(format!("{tid}.json"))}
// Even a damaged/pending ownership record protects the title from the local
// scanner. The watcher only uses a fully verified, registered owner.
pub(crate) fn owned(tid:&str)->bool{valid_tid(tid)&&!matches!(fs::symlink_metadata(record(tid)),Err(e) if e.kind()==io::ErrorKind::NotFound)}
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
    let p=PathBuf::from(network::string(v,"overlay")?);let base=Path::new(ROOT).join("overlays").join(tid);
    if p.parent()!=Some(base.as_path())||!p.file_name().and_then(|n|n.to_str()).is_some_and(|n|!n.is_empty()&&n.bytes().all(|b|b.is_ascii_digit()))||fs::canonicalize(&p)?!=p{return Err(error("invalid network overlay ownership"))}Ok(p)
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
fn prepare_runtime(app0:&Path,cfg:&Value,tid:&str)->io::Result<PathBuf> {
    let profile=&cfg["profile"];let version=runtime_version(profile);let sprx=if version=="0.5.1"{SPRX_051}else{SPRX_052};if sprx.len()<4096{return Err(error("missing network SPRX build"))}
    // Use the actually connected IPv4 address (hostname may be configured).
    let peer=network::runtime_endpoint(cfg)?;
    let ip=peer.ip().octets();let prefix=network::string(cfg,"remote_root")?.as_bytes();
    if prefix.len()>4000{return Err(error("network path exceeds runtime limit"))}
    let options=&cfg["options"];
    let timeout=network::num(options,"timeout_sec")?.clamp(1,60)as u8;
    let workers=network::num(options,"workers")?.clamp(1,8)as u8;
    let (cache_enabled,cache_crc,cache_max_bytes)=effective_disk_cache(tid,cfg,profile);
    let flags=u8::from(network::flag(profile,"debug"))
        |u8::from(network::flag(profile,"logging"))*2
        |u8::from(network::flag(profile,"reconnect"))*4
        |u8::from(!cache_enabled)*8
        |u8::from(network::flag(profile,"debug")&&cache_enabled)*16|u8::from(network::flag(&cfg["options"],"prefetch")&&cache_enabled)*32;
    let mut b=b"BNET0001".to_vec();b.extend(ip);b.extend(peer.port().to_be_bytes());b.extend([timeout,flags,workers,0]);b.extend((prefix.len()as u16).to_be_bytes());b.extend(prefix);
    let cache_flags=u8::from(cache_enabled)|u8::from(cache_crc)*2;
    b.extend(b"BCACHE01");
    b.push(cache_flags);
    b.push(0);
    b.extend(cache_max_bytes.to_be_bytes());
    atomic_bytes(&app0.join("banana-network.bin"),&b,0o644)?;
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
        Ok(v)=>{if v["status"]=="uninstall_pending"{return Err(error("complete network uninstall first"))}
            if v["host"]!=cfg["host"]||v["port"]!=cfg["port"]||v["remote_root"].as_str()!=Some(p){return Err(error("title owned by another network source; uninstall first"))}
            let old=owner_path(tid,&v)?;
            if matches!(register::network_mount_health(tid,&old),"foreign"|"uncertain"|"unknown"|"unreadable"){return Err(error("another or uncertain mount protects this title"))}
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
                json!({"state":status,"mount":m,"home":home,"detail":v["status"],"source":v["remote_root"],"host":v["host"],"port":v["port"],"prepared_profile":prepared})},
            Err(e)if e.kind()==io::ErrorKind::NotFound=>{let managed=state.titles.lock().unwrap().contains(tid);match crate::web::network_home_present(tid){Ok(b)if b||managed=>json!({"state":"local_or_foreign","detail":"Existing Home entry or mount; protected"}),Ok(_)=>json!({"state":"available","detail":"No existing Home owner found"}),Err(e)=>json!({"state":"unknown","detail":e.to_string()})}},
            Err(e)=>json!({"state":"unknown","detail":e.to_string()}),
        }
    };result["running"]=json!(running);result
}
pub(crate) fn install(state:&State,body:&[u8])->io::Result<Value>{
    if state.mutation_hold(){return Err(error("close active game first"))}
    network::progress_phase("ownership_check","",0,0);
    let request:Value=serde_json::from_slice(body).map_err(io::Error::other)?;
    let source=network::string(&request,"path")?;let settings=network::load()?;
    let (expected_tid,_,_)=network::inspect_game(&settings,source)?;
    guard_source(state,&expected_tid,&settings,source)?;
    let (rc,s)=network::handle("POST","/api/banana-network/stage",body,||state.mutation_hold());
    let staged:Value=serde_json::from_str(&s).map_err(io::Error::other)?;
    if rc!=200{return Err(error(staged["error"].as_str().unwrap_or("cache preparation failed")))}
    let app0=PathBuf::from(network::string(&staged,"path")?);
    let cfg=network::read_json_file(&app0.join("network.json"),16*1024*1024)?;
    let tid=network::string(&cfg,"title_id")?;
    if tid!=expected_tid||!valid_tid(tid)||cfg["format"]!="zstd"||cfg["archive"]["verified"]!=true{return Err(error("first runtime supports verified PS5 ZSTD only"))}
    if !app0.join("ampr_emu.index").is_file(){return Err(error("ampr_emu.index is missing"))}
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
    network::progress_phase("runtime_overlay",tid,0,0);let overlay=prepare_runtime(&app0,&cfg,tid)?;
    let manifest=network::read_json_file(&app0.join(".monkey-network-source.json"),16*1024*1024)?;
    let mut owner=json!({"schema":1,"status":"install_pending","title_id":tid,"app0":app0,"overlay":overlay,"host":cfg["host"],"port":cfg["port"],"remote_root":cfg["remote_root"],"title_name":manifest["title_name"],"ampr":runtime_version(&cfg["profile"])});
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
    state.titles.lock().unwrap().insert(tid.to_owned());state.wake();
    // Cleanup is optional maintenance, never a reason to report a successful install as failed.
    // Require a verified live nullfs for automatic cleanup, not only a visible Home row.
    let cleanup=if request["preserve_old_cache"]==true {json!({"ok":true,"skipped":["source switch retains previous cache generations"]})}else if register::network_mount_health(tid,&app0)=="mounted" {
        network::progress_phase("clear_old_cache",tid,0,0);
        match crate::network_cleanup::clean(Path::new(ROOT),Some((&app0,tid)),||state.mutation_hold(),crate::web::mount_table){Ok(v)=>v,Err(e)=>json!({"ok":false,"skipped":[e.to_string()]})}
    }else{json!({"ok":false,"skipped":["new mount not verified; old caches retained"]})};
    Ok(json!({"ok":true,"title_id":tid,"path":app0,"home_installed":true,"launch_ready":true,"message":"Network game mounted and registered. Start its own title from PS5 Home.","runtime":format!("Banana AMPR {} Network",runtime_version(&cfg["profile"])),"cleanup":cleanup}))
}
pub(crate) fn restore(state:&State){
    if state.mutation_hold(){return}
    for tid in active_ids(){if state.mutation_hold(){break}let Some(p)=active_path(&tid)else{continue};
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
        if !m.is_file()||m.file_type().is_symlink(){return Err(error("invalid runtime log"))}
        let mut f=fs::File::open(p)?;f.seek(SeekFrom::Start(m.len().saturating_sub(max)))?;let mut data=Vec::new();f.take(max).read_to_end(&mut data)?;Ok(String::from_utf8_lossy(&data).into_owned())
    }
    let current=tail(&base.join("banana-runtime.log"),65536)?;
    let previous=tail(&base.join("banana-runtime.previous.log"),65536)?;
    Ok(json!({"title_id":tid,"runtime":v["ampr"].as_str().unwrap_or("0.5.2"),"log":if current.is_empty(){"No current runtime log yet".to_owned()}else{current},"previous_log":previous}))
}

/// Reconcile a completed network owner after system-side deletion. No cache or content removal.
pub(crate) fn reconcile_deleted(state:&State){
    for v in list(){
        if state.mutation_hold(){return}
        let Some(tid)=v["title_id"].as_str().filter(|t|valid_tid(t))else{continue};
        if v["status"]!="installed"||crate::web::physical_install_guard_tid(tid).is_err(){continue}
        if !crate::web::network_home_present(tid).is_ok_and(|present|!present){continue}
        let Ok(path)=owner_path(tid,&v)else{continue};
        if register::network_mount_health(tid,&path)!="missing"{continue}
        if crate::monkey_policy::disarm_home(tid).is_err(){continue}
        if finish_uninstall(tid).is_ok(){state.titles.lock().unwrap().remove(tid);log!("{tid}: absent network Home reconciled; original data and cache retained");}
    }
}


fn parse_mirror_num(v:&Value,default:u64)->u64{
    v.as_u64().or_else(||v.as_str().and_then(|s|s.parse::<u64>().ok())).unwrap_or(default)
}

fn existing_cache_bytes(tid:&str)->u64{
    let Ok(v)=read_record(tid) else{return 0};
    let Ok(base)=owner_path(tid,&v) else{return 0};
    let dir=base.join(".bnet-cache");
    ["index.bin","data.bin"].iter()
        .filter_map(|n|fs::metadata(dir.join(n)).ok().map(|m|m.len()))
        .sum()
}

fn data_free_bytes()->u64{
    crate::storage::drives().into_iter().find(|d|d.mount=="/data")
        .map(|d|d.free)
        .unwrap_or(32768*1024*1024)
}

fn effective_disk_cache_for_existing(existing:u64,cfg:&Value,profile:&Value)->(bool,bool,u64,u64){
    const MAX_CACHE_BYTES:u64=32768*1024*1024;
    const MIN_CACHE_BYTES:u64=64*1024*1024;
    const RESERVE_BYTES:u64=512*1024*1024;
    let enabled=profile.get("disk_cache_enabled").and_then(Value::as_bool).unwrap_or(true);
    let crc=profile.get("disk_cache_crc").and_then(Value::as_bool).unwrap_or(true);
    let base_mib=profile.get("disk_cache_max_mib").and_then(Value::as_u64).unwrap_or(2048).clamp(64,32768);
    let raw_free=data_free_bytes();
    let free_cap=raw_free.saturating_add(existing).saturating_sub(RESERVE_BYTES);
    let hard_max=MAX_CACHE_BYTES.min(free_cap);
    if !enabled||hard_max<MIN_CACHE_BYTES{return (false,crc,0,hard_max)}
    if profile.get("mirror_enabled").and_then(Value::as_bool)==Some(true){
        match profile["mirror_mode"].as_str().unwrap_or("auto"){
            "off"=>return (false,crc,0,hard_max),
            "manual"=>{
                let gib=parse_mirror_num(&profile["mirror_manual_gib"],2);
                if gib==0{return (false,crc,0,hard_max)}
                let bytes=gib.saturating_mul(1024*1024*1024).clamp(MIN_CACHE_BYTES,hard_max);
                return (true,crc,bytes,hard_max);
            }
            _=>{
                let pct=parse_mirror_num(&profile["mirror_max_percent"],50).min(100);
                if pct==0{return (false,crc,0,hard_max)}
                let packed=cfg["archive"]["volumes"].as_array()
                    .map(|vols|vols.iter().filter_map(|v|v["size"].as_u64()).sum::<u64>())
                    .unwrap_or(base_mib*1024*1024);
                let scaled=(packed.saturating_mul(pct)/100).clamp(MIN_CACHE_BYTES,hard_max);
                return (true,crc,scaled,hard_max);
            }
        }
    }
    (true,crc,(base_mib*1024*1024).clamp(MIN_CACHE_BYTES,hard_max),hard_max)
}

fn effective_disk_cache(tid:&str,cfg:&Value,profile:&Value)->(bool,bool,u64){
    let (en,crc,bytes,_)=effective_disk_cache_for_existing(existing_cache_bytes(tid),cfg,profile);
    (en,crc,bytes)
}

fn header_crc32(data:&[u8])->u32{
    let mut crc=0xFFFF_FFFFu32;
    for &b in data{
        crc^=u32::from(b);
        for _ in 0..8{
            crc=if (crc&1)!=0{(crc>>1)^0xEDB8_8320}else{crc>>1};
        }
    }
    !crc
}

pub(crate) fn block_cache_stats(tid:&str)->io::Result<Value>{
    let v=read_record(tid)?;
    let base=owner_path(tid,&v)?;
    let dir=base.join(".bnet-cache");
    let idx_path=dir.join("index.bin");
    let dat_path=dir.join("data.bin");
    let existing=existing_cache_bytes(tid);
    let raw_free=data_free_bytes();
    let cfg=crate::network::load().unwrap_or_else(|_|json!({}));
    let prof=crate::network::game_profile_snapshot(tid).unwrap_or_else(|_|json!({}));
    let (pol_enabled,_,eff_target_bytes,hard_max_bytes)=effective_disk_cache_for_existing(existing,&cfg,&prof);
    if !idx_path.is_file(){
        return Ok(json!({
            "title_id":tid,
            "active":false,
            "enabled":pol_enabled,
            "valid_blocks":0,
            "total_slots":0,
            "cached_mib":0,
            "capacity_mib":0,
            "effective_capacity_mib":eff_target_bytes/(1024*1024),
            "max_available_mib":hard_max_bytes/(1024*1024),
            "free_space_mib":raw_free/(1024*1024),
            "data_file_mib":0
        }));
    }
    let idx=fs::read(&idx_path)?;
    if idx.len()<64{
        return Ok(json!({"title_id":tid,"active":false,"error":"truncated index header","effective_capacity_mib":eff_target_bytes/(1024*1024),"free_space_mib":raw_free/(1024*1024)}));
    }
    if &idx[0..8]==b"BNCACHE1"{
        return Ok(json!({"title_id":tid,"active":false,"error":"stale BNCACHE1 index format","effective_capacity_mib":eff_target_bytes/(1024*1024),"free_space_mib":raw_free/(1024*1024)}));
    }
    if &idx[0..8]!=b"BNCACHE2"{
        return Ok(json!({"title_id":tid,"active":false,"error":"unrecognized index header","effective_capacity_mib":eff_target_bytes/(1024*1024),"free_space_mib":raw_free/(1024*1024)}));
    }
    let version=u32::from_le_bytes(idx[8..12].try_into().unwrap());
    let block_size=u32::from_le_bytes(idx[12..16].try_into().unwrap()) as u64;
    let num_sets=u32::from_le_bytes(idx[16..20].try_into().unwrap()) as usize;
    let ways=u32::from_le_bytes(idx[20..24].try_into().unwrap()) as usize;
    let stored_crc=u32::from_le_bytes(idx[40..44].try_into().unwrap());
    if version!=2||block_size!=65536||ways!=4||!(1..=131072).contains(&num_sets)||stored_crc!=header_crc32(&idx[0..40]){
        return Ok(json!({"title_id":tid,"active":false,"error":"corrupt or unsupported BNCACHE2 header","effective_capacity_mib":eff_target_bytes/(1024*1024),"free_space_mib":raw_free/(1024*1024)}));
    }
    let total_slots=num_sets.saturating_mul(ways);
    let expected_len=64usize.saturating_add(total_slots.saturating_mul(16));
    if idx.len()<expected_len{
        return Ok(json!({"title_id":tid,"active":false,"error":"truncated BNCACHE2 slot table","effective_capacity_mib":eff_target_bytes/(1024*1024),"free_space_mib":raw_free/(1024*1024)}));
    }
    let mut valid_blocks=0usize;
    let mut slot=0usize;
    while slot<total_slots{
        let off=64+slot*16;
        let tag=u64::from_le_bytes(idx[off..off+8].try_into().unwrap());
        let is_valid=(tag&(1u64<<63))!=0;
        let is_writing=(tag&(1u64<<62))!=0;
        if is_valid&&!is_writing{valid_blocks+=1;}
        slot+=1;
    }
    let data_bytes=fs::metadata(&dat_path).map(|m|m.len()).unwrap_or(0);
    let cap_bytes=(total_slots as u64).saturating_mul(block_size);
    Ok(json!({
        "title_id":tid,
        "active":true,
        "enabled":pol_enabled,
        "format":"BNCACHE2",
        "valid_blocks":valid_blocks,
        "total_slots":total_slots,
        "fill_percent":if total_slots>0{(valid_blocks*100)/total_slots}else{0},
        "cached_mib":((valid_blocks as u64)*block_size)/(1024*1024),
        "capacity_mib":cap_bytes/(1024*1024),
        "effective_capacity_mib":eff_target_bytes/(1024*1024),
        "max_available_mib":hard_max_bytes/(1024*1024),
        "free_space_mib":raw_free/(1024*1024),
        "data_file_mib":data_bytes/(1024*1024)
    }))
}

pub(crate) fn clear_block_cache(state:&State,tid:&str)->io::Result<Value>{
    if state.mutation_hold()||state.running.lock().unwrap().contains(tid){
        return Err(error("close running game before clearing its SSD block cache"));
    }
    let v=read_record(tid)?;
    let base=owner_path(tid,&v)?;
    let dir=base.join(".bnet-cache");
    let mut freed=0u64;
    if dir.is_dir(){
        for name in ["index.bin","data.bin"]{
            let p=dir.join(name);
            if let Ok(m)=fs::symlink_metadata(&p){
                if m.is_file()&&!m.file_type().is_symlink(){
                    freed=freed.saturating_add(m.len());
                    fs::remove_file(&p)?;
                }
            }
        }
        let _=fs::remove_dir(&dir);
    }
    Ok(json!({"ok":true,"title_id":tid,"freed_bytes":freed,"freed_mib":freed/(1024*1024)}))
}
