// Modified by Monkey Incorporate, 2026-12-08 — SourceGuard RC1 management and compatibility integration.
//! SourceGuard preview: explicit local source preference and read-only ownership evidence.
//! No native removal, cache deletion, or new installer implementation.
use std::{fs,io,path::{Path,PathBuf},collections::HashSet};
use serde_json::{json,Value};
use crate::{scan::{ScanResult,Source,Kind,Packing},web::State};
// Latest successful catalog for the configured network scope; never a live probe.
static CATALOG:std::sync::Mutex<Option<Value>>=std::sync::Mutex::new(None);
pub(crate) fn remember_catalog(cfg:&Value,reply:&Value){
    let mut entries=Vec::new();let mut seen=HashSet::new();
    if let Some(games)=reply["games"].as_array(){for g in games{
        let (Some(tid),Some(path))=(g["title_id"].as_str(),g["path"].as_str())else{continue};
        if crate::scan::valid_tid(tid)&&seen.insert((tid,path)){entries.push(json!({"title_id":tid,"path":path,"version":g["version"],"format":g["format"]}));}
    }}
    *CATALOG.lock().unwrap()=Some(json!({"host":cfg["host"],"port":cfg["port"],"root":cfg["root"],"time_ms":crate::network::now(),"valid":true,"games":entries}));
}
pub(crate) fn invalidate_catalog(){if let Some(v)=CATALOG.lock().unwrap().as_mut(){v["valid"]=json!(false);}}
fn network_candidates(tid:&str)->Value{
    let Ok(cfg)=crate::network::load()else{return json!({"known":false,"reason":"Network settings unavailable"})};
    let snapshot=CATALOG.lock().unwrap();
    let Some(v)=snapshot.as_ref()else{return json!({"known":false,"reason":"No network catalog scanned"})};
    if v["host"]!=cfg["host"]||v["port"]!=cfg["port"]||v["root"]!=cfg["root"]{return json!({"known":false,"reason":"Network scope changed; browse again"})}
    let games:Vec<Value>=v["games"].as_array().into_iter().flatten().filter(|g|g["title_id"].as_str()==Some(tid)).cloned().collect();
    json!({"known":true,"last_browse_succeeded":v["valid"],"count":games.len(),"games":games,"time_ms":v["time_ms"],"root":v["root"],"host":v["host"],"port":v["port"],"live_verified":false})
}
const ROOT:&str="/data/MonkeyVirtualDisc/kraken/source-guard";
fn err(s:impl Into<String>)->io::Error{io::Error::other(s.into())}
fn record(tid:&str)->PathBuf{Path::new(ROOT).join(format!("{tid}.json"))}
fn preference(tid:&str)->io::Result<Option<PathBuf>>{
    if !crate::scan::valid_tid(tid){return Err(err("Invalid title ID"))}
    let p=record(tid);
    match fs::symlink_metadata(&p){
        Ok(m) if m.is_file()&&!m.file_type().is_symlink()&&m.len()<65536=>{
            let v:Value=serde_json::from_slice(&fs::read(&p)?).map_err(io::Error::other)?;
            if v["title_id"].as_str()!=Some(tid){return Err(err("Invalid source preference"))}
            let path=PathBuf::from(v["path"].as_str().ok_or_else(||err("Missing source preference"))?);
            if !path.is_absolute(){return Err(err("Invalid source path"))} Ok(Some(path))
        },
        Ok(_)=>Err(err("Unsafe source preference file")),
        Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(None),Err(e)=>Err(e)
    }
}
/// Keep the selected local copy primary. A missing or unreadable preference never falls back.
/// Legacy titles with no explicit preference retain the original scanner behavior.
pub(crate) fn apply_preferences(r:&mut ScanResult){
    let ids:HashSet<String>=r.games.iter().chain(r.duplicates.iter()).map(|g|g.title_id.clone()).collect();
    for tid in ids {
        let want=match preference(&tid){Ok(None)=>continue,Ok(Some(p))=>Some(p),Err(e)=>{log!("{tid}: SourceGuard preference unreadable: {e}");None}};
        let mut candidates=Vec::new();
        r.games.retain(|g|{if g.title_id==tid{candidates.push(g.clone());false}else{true}});
        r.duplicates.retain(|g|{if g.title_id==tid{candidates.push(g.clone());false}else{true}});
        if let Some(i)=candidates.iter().position(|g|want.as_ref()==Some(&g.path)) {r.games.push(candidates.remove(i));}
        r.duplicates.extend(candidates);
    }
}
fn format(src:&Source)->&'static str{match src.kind{Kind::Pkg=>"PKG/FPKG",Kind::Folder(Packing::Plain)=>"Folder",Kind::Folder(Packing::Zstd)=>"ZSTD",Kind::Folder(Packing::Lz4)=>"LZ4"}}
pub(crate) fn describe(state:&State,tid:&str)->io::Result<Value>{
    if !crate::scan::valid_tid(tid){return Err(err("Invalid title ID"))}
    let sources:Vec<Source>=state.games.lock().unwrap().iter().filter(|g|g.src.title_id==tid).map(|g|g.src.clone()).collect();
    let pref=preference(tid);
    let chosen=pref.as_ref().ok().and_then(|p|p.as_ref());
    let home=crate::register::home_db_presence(tid).ok().map(|(_,v)|v);
    let native=crate::web::physical_install_evidence(tid);
    let network=crate::network_launch::describe(state,tid,None,None);
    let mut local=Vec::new();let mut active:Option<String>=None;let mut seen=HashSet::new();
    for src in sources {
        if !seen.insert(src.path.clone()){continue}
        let available=fs::symlink_metadata(&src.path).is_ok_and(|m|!m.file_type().is_symlink());
        let app0=crate::cache::app0(&src);
        let matches_cache=src.kind!=Kind::Pkg||src.path.to_str().is_some_and(|p|crate::cache::pkg_source(tid).as_deref()==Some(p));
        // A visible row alone is not evidence of the selected mount.
        let mounted=home==Some(true)&&matches_cache&&crate::register::network_mount_health(tid,&app0)=="mounted";
        if mounted{active=Some(src.path.to_string_lossy().into_owned());}
        let prepared=if mounted&&src.kind==Kind::Pkg{crate::network::read_json_file(&crate::cache::dir(tid).join(".ampr"),65536).ok()}else{None};
        let saved=crate::monkey_policy::validate_source_profile(&src).ok().map(|_|crate::monkey_policy::profile_json(&src));
        local.push(json!({"path":src.path,"drive":src.drive,"format":format(&src),"version":src.version,"available":available,"preferred":chosen==Some(&src.path),"mount_verified":mounted,"saved_profile":saved,"prepared_cache_settings":prepared}));
    }
    let owner=match native {Ok(Some(_))=>"native_or_physical",Err(_)=>"unknown_protected",Ok(None) if crate::network_launch::owned(tid)=>if network["state"]=="network"&&network["home"]==true&&network["mount"]=="mounted"{"network"}else{"network_unverified"},Ok(None) if active.is_some()=>"local",Ok(None) if home==Some(false)=>"not_visible",_=>"unknown_protected"};
    let available=local.iter().filter(|v|v["available"]==true).count();
    Ok(json!({"title_id":tid,"local":local,"local_available":available,"home_visible":home,"owner":owner,"active_local":if owner=="local"{active}else{None},"network":network,"network_candidates":network_candidates(tid),"preferred_local":chosen,"preference_error":pref.as_ref().err().map(|e|e.to_string()),"switch":crate::network::read_json_file(&switch_record(tid),65536).ok(),"observed":crate::network::read_json_file(&observed_record(tid),65536).ok(),"running":state.running.lock().unwrap().contains(tid),"scope":"Last local scan; network candidates are listed separately from the last successful browse."}))
}
/// Select a verified scan candidate only when the old registration is completely absent.
/// Never removes a title or calls an installer. Existing Mount to Home is the second step.
pub(crate) fn choose_local(state:&State,body:&[u8])->io::Result<Value>{
    let v:Value=serde_json::from_slice(body).map_err(io::Error::other)?;
    let tid=v["title_id"].as_str().filter(|t|crate::scan::valid_tid(t)).ok_or_else(||err("Invalid title ID"))?;
    let path=v["path"].as_str().ok_or_else(||err("Missing source path"))?;
    if v["confirm"].as_str()!=Some(tid){return Err(err("Explicit source confirmation required"))}
    let _work=state.work.try_lock().map_err(|_|err("Engine busy; retry after scan"))?;
    let _settings=state.settings.lock().unwrap();
    if state.mutation_hold(){return Err(err("Close the running title and start engine first"))}
    if crate::network_launch::owned(tid){return Err(err("Remove the verified Banana Network registration first"))}
    crate::web::physical_install_guard_tid(tid)?;
    if crate::web::network_home_present(tid)?{return Err(err("Existing Home entry or mount detected; remove its verified registration first"))}
    let src=state.games.lock().unwrap().iter().find(|g|g.src.title_id==tid&&g.src.path.to_str()==Some(path)).map(|g|g.src.clone()).ok_or_else(||err("Selected source is no longer in the scan"))?;
    let meta=fs::symlink_metadata(&src.path)?;
    if meta.file_type().is_symlink()||!(meta.is_file()||meta.is_dir()){return Err(err("Source unavailable or unsafe"))}
    crate::web::registration_source_guard(state,&src)?;
    // Prevent automatic registration until the user expressly mounts the new source.
    crate::monkey_policy::disarm_home(tid).map_err(err)?;
    state.forced.lock().unwrap().remove(tid);state.retry_home.lock().unwrap().remove(tid);
    state.folder_install.lock().unwrap().remove(tid);state.folder_rebuild.lock().unwrap().remove(tid);
    state.titles.lock().unwrap().remove(tid);state.direct_folders.lock().unwrap().remove(tid);
    crate::network::atomic_json(&record(tid),&json!({"title_id":tid,"path":path}))?;
    state.wake();log!("{tid}: SourceGuard local preference saved; Home unchanged");
    Ok(json!({"saved":true,"title_id":tid,"mount_queued":false,"message":"Source selected. Wait for rescan, review the profile, then Mount to Home."}))
}
/// Read-only, bounded size inspection. Do not follow symlinks or nested mounts.
pub(crate) fn storage_inspect(tid:&str)->io::Result<Value>{
    use std::os::unix::fs::MetadataExt;
    if !crate::scan::valid_tid(tid){return Err(err("Invalid title ID"))}
    let db=crate::register::home_db_presence(tid).ok();
    let home=db.map(|(_,v)|v);
    let evidence=crate::web::physical_install_evidence(tid)?;
    let mounts=crate::web::mount_table()?;
    let mut entries=Vec::new();
    let mut paths:Vec<(PathBuf,&str)>=["/user/app","/mnt/ext0/user/app","/mnt/ext1/user/app","/mnt/ext0/ps5/user/app","/mnt/ext1/ps5/user/app"].iter().map(|root|(Path::new(root).join(tid),"system_install_path")).collect();
    paths.push((crate::cache::dir(tid),"local_runtime_cache"));
    for (p,kind) in paths{
        let m=match fs::symlink_metadata(&p){Ok(m)=>m,Err(e) if e.kind()==io::ErrorKind::NotFound=>continue,Err(e)=>return Err(e)};
        if !m.is_dir()||m.file_type().is_symlink(){continue}
        if fs::canonicalize(&p)?!=p || mounts.iter().any(|(dst,_,_)|Path::new(dst).starts_with(&p)){entries.push(json!({"path":p,"kind":kind,"complete":false,"detail":"Symlink or nested mount: skipped"}));continue}
        let mut dirs=vec![p.clone()];let mut bytes=0u64;let mut logical=0u64;let mut count=0usize;let mut complete=true;let mut inodes=HashSet::new();
        'walk: while let Some(d)=dirs.pop(){let rd=match fs::read_dir(d){Ok(r)=>r,Err(_)=>{complete=false;continue}};for item in rd{count+=1;if count>100_000{complete=false;break 'walk}let Ok(item)=item else{complete=false;continue};let Ok(meta)=fs::symlink_metadata(item.path()) else{complete=false;continue};if meta.file_type().is_symlink()||meta.dev()!=m.dev(){complete=false;continue}if !inodes.insert((meta.dev(),meta.ino())){continue}if meta.is_dir(){dirs.push(item.path())}else if meta.is_file(){bytes=bytes.saturating_add(meta.blocks().saturating_mul(512));logical=logical.saturating_add(meta.len());}}}
        entries.push(json!({"path":p,"kind":kind,"allocated_bytes_estimate":bytes,"logical_bytes":logical,"complete":complete}));
    }
    Ok(json!({"title_id":tid,"home_visible":home,"home_db_rows":db.map(|(rows,_)|rows),"possible_unregistered_physical_content":db==Some((false,false))&&evidence.is_some(),"physical_install_evidence":evidence,"entries":entries,"read_only":true,"warning":"No files removed. Allocated bytes are estimates, not guaranteed reclaimable space. Unregistered content may still be required."}))
}

/// Reject a queued mount based on a stale scan snapshot after changing the preference.
pub(crate) fn check_selected(src:&Source)->io::Result<()>{
    match preference(&src.title_id)?{Some(p) if p!=src.path=>Err(err("Selected source changed; wait for rescan")),_=>Ok(())}
}

pub(crate) fn switch_record(tid:&str)->PathBuf{Path::new(ROOT).join("switches").join(format!("{tid}.json"))}
pub(crate) fn select_and_queue_locked(state:&State,src:&Source)->io::Result<()> {
    let tid=&src.title_id;
    if state.mutation_hold()||crate::network_launch::owned(tid)||crate::web::network_home_present(tid)?{return Err(err("Home changed before queueing"))}
    crate::web::registration_source_guard(state,src)?;
    crate::monkey_policy::validate_source_profile(src).map_err(err)?;
    // Snapshot target defaults/compatibility before changing the title-wide intent.
    crate::monkey_policy::save_profile(src,&json!({})).map_err(err)?;
    crate::monkey_policy::disarm_home(tid).map_err(err)?;
    crate::network::atomic_json(&record(tid),&json!({"title_id":tid,"path":src.path}))?;
    state.forced.lock().unwrap().remove(tid);state.retry_home.lock().unwrap().remove(tid);
    state.folder_install.lock().unwrap().remove(tid);state.folder_rebuild.lock().unwrap().remove(tid);
    state.titles.lock().unwrap().remove(tid);state.direct_folders.lock().unwrap().remove(tid);
    crate::monkey_policy::arm_home(src).map_err(err)?;
    if src.kind==Kind::Pkg{state.retry_home.lock().unwrap().insert(tid.clone());}else{state.folder_install.lock().unwrap().insert(tid.clone());}
    Ok(())
}
fn observed_record(tid:&str)->PathBuf{Path::new(ROOT).join("observed").join(format!("{tid}.json"))}
// Called under the existing scan work lock before any automatic local registration.
// Only a previously verified Monkey mount can establish a deletion observation.
pub(crate) fn observe_home(state:&State,sources:&[Source]){
    for src in sources{
        let tid=&src.title_id;if state.mutation_hold()||crate::network_launch::owned(tid){continue}
        let obs=observed_record(tid);
        let old=crate::network::read_json_file(&obs,65536).ok();
        if old.is_none()&&!state.titles.lock().unwrap().contains(tid){continue}
        if crate::web::physical_install_guard_tid(tid).is_err(){continue}
        let Ok((rows,visible))=crate::register::home_db_presence(tid)else{continue};
        let mount=crate::register::network_mount_health(tid,&crate::cache::app0(src));
        let matches_cache=src.kind!=Kind::Pkg||src.path.to_str().is_some_and(|p|crate::cache::pkg_source(tid).as_deref()==Some(p));
        if visible&&mount=="mounted"&&matches_cache{
            if old.as_ref().is_none_or(|v|v["path"].as_str()!=src.path.to_str()||v["state"]!="verified"){
                let _=crate::network::atomic_json(&obs,&json!({"title_id":tid,"path":src.path,"state":"verified"}));
            }
            if let Ok(mut j)=crate::network::read_json_file(&switch_record(tid),65536){if j["phase"]=="queued"&&j["target_kind"]=="local"&&j["target_path"].as_str()==src.path.to_str(){j["phase"]=json!("verified");let _=crate::network::atomic_json(&switch_record(tid),&j);}else if j["phase"]=="rollback_queued"&&j["from_local"].as_str()==src.path.to_str(){j["phase"]=json!("rollback_verified");let _=crate::network::atomic_json(&switch_record(tid),&j);}}
        }else if !rows&&!visible && old.as_ref().is_some_and(|v|v["state"]=="verified"&&v["path"].as_str()==src.path.to_str()) {
            // Explicit mount/rebuild intents are not user deletion. A missing row is not permission to delete disk data.
            if state.retry_home.lock().unwrap().contains(tid)||state.folder_install.lock().unwrap().contains(tid){continue}
            if crate::monkey_policy::disarm_home(tid).is_err(){continue}
            state.titles.lock().unwrap().remove(tid);state.direct_folders.lock().unwrap().remove(tid);
            state.forced.lock().unwrap().remove(tid);state.folder_rebuild.lock().unwrap().remove(tid);
            let _=crate::network::atomic_json(&obs,&json!({"title_id":tid,"path":src.path,"state":"home_missing"}));
            log!("{tid}: previously verified Home row absent; automatic registration paused. No files removed.");
        }
    }
}

/// Report asynchronous local switch failures, preserve all source files.
pub(crate) fn report_queue_result(state:&State){
    let failed:Vec<_>=state.games.lock().unwrap().iter().filter(|g|g.status=="error").map(|g|(g.src.clone(),g.error.clone())).collect();
    for (src,error) in failed{
        let tid=&src.title_id;let p=switch_record(tid);
        let Ok(mut j)=crate::network::read_json_file(&p,65536)else{continue};
        let target=j["phase"]=="queued"&&j["target_kind"]=="local"&&j["target_path"].as_str()==src.path.to_str();
        let restore=j["phase"]=="rollback_queued"&&j["from_local"].as_str()==src.path.to_str();
        if !target&&!restore{continue}
        let mut queued=false;
        if target&&j["from_owner"]=="local"&&!state.mutation_hold()&&!crate::network_launch::owned(tid)&&crate::web::network_home_present(tid).is_ok_and(|b|!b)&&crate::web::physical_install_guard_tid(tid).is_ok(){
            let prev=state.games.lock().unwrap().iter().find(|g|g.src.title_id==*tid&&g.src.path.to_str()==j["from_local"].as_str()).map(|g|g.src.clone());
            if let Some(prev)=prev{if fs::canonicalize(&prev.path).is_ok_and(|p|p==prev.path){queued=select_and_queue_locked(state,&prev).is_ok();}}
        }
        j["phase"]=json!(if queued{"rollback_queued"}else{"needs_review"});j["error"]=json!(error);let _=crate::network::atomic_json(&p,&j);
        if queued{state.wake();}
    }
}
