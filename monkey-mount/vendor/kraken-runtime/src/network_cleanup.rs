//! Only generated, unreferenced Banana Network cache generations are removed.
//! No remote path, profile, native installation, save or local Banana Drive
//! cache is ever a deletion target. Caller holds the manager's work lock.
use std::{collections::BTreeSet, fs, io, os::unix::fs::MetadataExt, path::{Path, PathBuf}};
use serde_json::{json, Value};

fn err(s: impl Into<String>) -> io::Error { io::Error::other(s.into()) }
fn generated(n: &str, prefix: &str) -> bool {
    n.strip_prefix(prefix).is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}
fn title_id(s: &str) -> bool { s.len()==9 && s.starts_with("PPSA") && s[4..].bytes().all(|b|b.is_ascii_digit()) }
fn game_key(s: &str) -> bool {
    s.rsplit_once("--").is_some_and(|(a,b)| !a.is_empty() && a.len()<=50 && a.bytes().all(|c|c.is_ascii_alphanumeric() || c==b'-' || c==b'_') && b.len()==16 && b.bytes().all(|c|c.is_ascii_hexdigit()))
}
fn name(p: &Path) -> &str { p.file_name().and_then(|n|n.to_str()).unwrap_or("") }
fn dir(p: &Path) -> io::Result<()> {
    let m=fs::symlink_metadata(p)?;
    if !m.is_dir() || m.file_type().is_symlink() || fs::canonicalize(p)?!=p { return Err(err(format!("unsafe directory: {}",p.display()))) }
    Ok(())
}
fn entries(p: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::symlink_metadata(p) {
        Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(Vec::new()),
        Err(e)=>return Err(e),
        Ok(_)=>dir(p)?,
    }
    let mut v=fs::read_dir(p)?.map(|e|e.map(|e|e.path())).collect::<io::Result<Vec<_>>>()?;
    v.sort(); Ok(v)
}
fn read_json(p: &Path, max:u64) -> io::Result<Value> {
    let m=fs::symlink_metadata(p)?;
    if !m.is_file() || m.file_type().is_symlink() || m.len()>max {return Err(err("unsafe cache metadata"))}
    serde_json::from_slice(&fs::read(p)?).map_err(io::Error::other)
}
fn field_path(v:&Value,k:&str)->io::Result<PathBuf>{v[k].as_str().map(PathBuf::from).ok_or_else(||err(format!("missing {k} pointer")))}
fn cache_path(p:&Path,games:&Path)->io::Result<()> {
    let parent=p.parent().ok_or_else(||err("cache has no parent"))?;
    if parent.parent()!=Some(games) || !game_key(name(parent)) || !generated(name(p),".cache-") {return Err(err("invalid cache pointer"))}
    dir(parent)?;dir(p)
}
fn overlay_path(p:&Path,overlays:&Path,tid:&str)->io::Result<()> {
    let parent=overlays.join(tid);
    if p.parent()!=Some(parent.as_path()) || !generated(name(p),""){return Err(err("invalid overlay pointer"))}
    dir(&parent)?;dir(p)
}
fn manifest(p:&Path)->io::Result<Value>{
    let v=read_json(&p.join(".monkey-network-source.json"),16*1024*1024)?;
    if v["schema"]!=2 || !v["title_id"].as_str().is_some_and(title_id) || !v["host"].is_string() || !v["port"].is_number() || !v["remote_root"].is_string() || !v["files"].is_array(){return Err(err("unrecognized network cache manifest"))}
    Ok(v)
}
fn same_game(a:&Value,b:&Value)->bool { ["title_id","host","port","remote_root"].iter().all(|k|a[*k]==b[*k]) }
fn normal(s:&str)->String {
    let s=s.strip_prefix("<above>:").or_else(||s.strip_prefix("<below>:")).unwrap_or(s);
    if s=="/user/data" {"/data".into()} else if let Some(t)=s.strip_prefix("/user/data/"){format!("/data/{t}")} else {s.to_owned()}
}
fn at_or_under(s:&str,p:&str)->bool {s==p || s.strip_prefix(p).is_some_and(|rest|rest.starts_with('/'))}
// FreeBSD11 mount names can be truncated at 87 bytes. Never infer that a
// matching truncated name belongs to a different generation. A general /data
// mount is not itself a cache mount; only its cache descendants are relevant.
fn possibly_mount(path:&Path,mounts:&[(String,String,u64)])->bool {
    let p=normal(&path.to_string_lossy());
    mounts.iter().any(|(target,source,_)| [target,source].into_iter().any(|raw| {
        let n=normal(raw);
        let prefix=n.split('\u{fffd}').next().unwrap_or("");
        at_or_under(&n,&p) || ((raw.len()>=80 || n.contains('\u{fffd}')) && !prefix.is_empty() && p.starts_with(prefix))
    }))
}
// Validate the whole candidate before deleting. Any unexpected symlink,
// nested mount, special file, or save-like directory/file protects the tree.
fn allowed_cache_files(p:&Path)->io::Result<BTreeSet<PathBuf>>{
    let v=manifest(p)?;
    let mut allowed=BTreeSet::new();
    for f in v["files"].as_array().ok_or_else(||err("missing cache file list"))? {
        let rel=f["path"].as_str().ok_or_else(||err("invalid manifest file path"))?;
        let rel=Path::new(rel);
        if rel.as_os_str().is_empty() || !rel.components().all(|c|matches!(c,std::path::Component::Normal(_))){return Err(err("unsafe manifest file path"))}
        allowed.insert(rel.to_path_buf());
    }
    for n in [".monkey-network-source.json","network.json","banana-network.bin","banana-runtime.log","banana-runtime.previous.log","banana-dual.conf","banana-dual.active","banana-ssd.map","banana-ssd.dat"]{allowed.insert(PathBuf::from(n));}
    Ok(allowed)
}
fn tree_bytes(p:&Path,base:&Path,dev:u64,allowed:Option<&BTreeSet<PathBuf>>)->io::Result<u64>{
    let m=fs::symlink_metadata(p)?;
    if m.dev()!=dev || m.file_type().is_symlink(){return Err(err("linked or cross-device cache content"))}
    let n=name(p).to_ascii_lowercase();
    if matches!(n.as_str(),"save"|"saves"|"savedata"|"save-data"|"save-backups"|"savegame"|"savegames"|"save_data"){return Err(err("save-like content protected"))}
    if m.is_file(){
        if m.nlink()!=1{return Err(err("hard-linked cache file protected"))}
        let rel=p.strip_prefix(base).map_err(|_|err("file outside cache"))?;
        if allowed.is_none() && !n.ends_with(".sprx"){return Err(err(format!("unrecognized overlay file protected: {}",rel.display())))}
        if allowed.is_some_and(|a|!a.contains(rel)){return Err(err(format!("unlisted file protected: {}",rel.display())))}
        return Ok(m.len())
    }
    if !m.is_dir(){return Err(err("unexpected cache file type"))}
    let mut bytes=0u64;for e in fs::read_dir(p)? {bytes=bytes.saturating_add(tree_bytes(&e?.path(),base,dev,allowed)?);}Ok(bytes)
}

/// scope = the cache group and title just successfully mounted, or all groups
/// for the explicit Clear old cache button. Preserve both the newest staged
/// cache and all persisted registered paths (these can be different).
pub(crate) fn clean(root:&Path,scope:Option<(&Path,&str)>,blocked:impl Fn()->bool,mounts:impl Fn()->io::Result<Vec<(String,String,u64)>>)->io::Result<Value>{
    inspect(root,scope,false,blocked,mounts)
}
pub(crate) fn preview(root:&Path,blocked:impl Fn()->bool,mounts:impl Fn()->io::Result<Vec<(String,String,u64)>>)->io::Result<Value>{
    inspect(root,None,true,blocked,mounts)
}
fn inspect(root:&Path,scope:Option<(&Path,&str)>,dry_run:bool,blocked:impl Fn()->bool,mounts:impl Fn()->io::Result<Vec<(String,String,u64)>>)->io::Result<Value>{
    if blocked(){return Err(err("close all games and wait for engine idle"))}
    match fs::symlink_metadata(root){Err(e)if e.kind()==io::ErrorKind::NotFound=>return Ok(json!({"ok":true,"removed_caches":0,"removed_overlays":0,"freed_bytes":0,"eligible_bytes":0,"preview":dry_run,"skipped":[]})),Err(e)=>return Err(e),Ok(_)=>dir(root)?}
    let games=root.join("games");let overlays=root.join("overlays");
    let mut keep=BTreeSet::new();
    // Never use the UI's filtered list: malformed or pending owner records
    // must block cleanup, rather than being silently dropped.
    for r in entries(&root.join("registered"))? {
        let n=name(&r);
        // Ignore only known temporary atomic JSON files; unfinished writes
        // are otherwise guarded by the work lock.
        if generated(n.strip_suffix(".tmp").unwrap_or(""),".network-"){continue}
        let tid=n.strip_suffix(".json").filter(|s|title_id(s)).ok_or_else(||err("unknown registration metadata; cleanup refused"))?;
        let v=read_json(&r,65536)?;
        if v["title_id"].as_str()!=Some(tid) || v["status"]!="installed"{return Err(err("pending or invalid network registration; finish it before cleanup"))}
        let a=field_path(&v,"app0")?;let o=field_path(&v,"overlay")?;
        cache_path(&a,&games)?;overlay_path(&o,&overlays,tid)?;
        let m=manifest(&a)?;if !same_game(&m,&v){return Err(err("registration/cache mismatch; cleanup refused"))}
        keep.insert(a);keep.insert(o);
    }
    let mut candidates=Vec::<(PathBuf,bool)>::new();let mut skipped=Vec::<String>::new();
    for g in entries(&games)? {
        if scope.is_some_and(|(a,_)|a.parent()!=Some(g.as_path())) || !game_key(name(&g)){continue}
        if let Err(e)=dir(&g){skipped.push(format!("{}: {e}",g.display()));continue}
        let current=(||->io::Result<(PathBuf,Value)>{let v=read_json(&g.join("current.json"),65536)?;let p=field_path(&v,"path")?;if p.parent()!=Some(g.as_path()){return Err(err("wrong current cache group"))}cache_path(&p,&games)?;let m=manifest(&p)?;Ok((p,m))})();
        let (p,current)=match current{Ok(v)=>v,Err(e)=>{skipped.push(format!("{}: {e}",g.display()));continue}};
        keep.insert(p);
        for c in entries(&g)? {
            if !generated(name(&c),".cache-") || keep.contains(&c){continue}
            match cache_path(&c,&games).and_then(|_|manifest(&c)) {
                Ok(v) if same_game(&v,&current)=>candidates.push((c,false)),
                _=>skipped.push(format!("{}: unverified cache ownership",c.display())),
            }
        }
    }
    for g in entries(&overlays)? {
        let tid=name(&g);
        if !title_id(tid) || scope.is_some_and(|(_,t)|t!=tid){continue}
        if let Err(e)=dir(&g){skipped.push(format!("{}: {e}",g.display()));continue}
        for c in entries(&g)? {
            if !generated(name(&c),"") || keep.contains(&c){continue}
            if overlay_path(&c,&overlays,tid).is_err() || !fs::symlink_metadata(c.join("libSceAmpr.sprx")).is_ok_and(|m|m.is_file()&&!m.file_type().is_symlink()){skipped.push(format!("{}: unverified overlay",c.display()));continue}
            candidates.push((c,true));
        }
    }
    // Fail closed on a missing/empty mount table, even when nothing appears mounted.
    let snapshot=mounts()?;if snapshot.is_empty(){return Err(err("mount table unavailable; cleanup refused"))}
    let mut caches=0u64;let mut overlay_count=0u64;let mut bytes=0u64;let mut eligible=0u64;let mut eligible_caches=0u64;let mut eligible_overlays=0u64;
    for (p,is_overlay) in candidates {
        if blocked(){skipped.push("Game or engine activity detected; cleanup stopped".into());break}
        if possibly_mount(&p,&snapshot){skipped.push(format!("{}: mounted or mount name ambiguous",p.display()));continue}
        let n=match dir(&p).and_then(|_|{let allowed=if is_overlay{None}else{Some(allowed_cache_files(&p)?)};tree_bytes(&p,&p,fs::metadata(root)?.dev(),allowed.as_ref())}){Ok(n)=>n,Err(e)=>{skipped.push(format!("{}: {e}",p.display()));continue}};
        if blocked(){skipped.push("Game or engine activity detected; cleanup stopped".into());break}
        // Refresh immediately before removal: a sandbox may have appeared
        // since enumeration. No force-unmount or database mutation here.
        let live=match mounts(){Ok(m)if !m.is_empty()=>m,_=>{skipped.push("Mount table unavailable; cleanup stopped".into());break}};
        if possibly_mount(&p,&live){skipped.push(format!("{}: now mounted or uncertain",p.display()));continue}
        if blocked(){skipped.push("Game or engine activity detected; cleanup stopped".into());break}
        eligible=eligible.saturating_add(n);if is_overlay{eligible_overlays+=1}else{eligible_caches+=1}if dry_run{continue}
        match fs::remove_dir_all(&p){Ok(())=>{bytes=bytes.saturating_add(n);if is_overlay{overlay_count+=1}else{caches+=1}},Err(e)=>skipped.push(format!("{}: removal incomplete: {e}",p.display()))}
    }
    Ok(json!({"ok":true,"removed_caches":caches,"removed_overlays":overlay_count,"freed_bytes":bytes,"eligible_bytes":eligible,"eligible_caches":eligible_caches,"eligible_overlays":eligible_overlays,"preview":dry_run,"skipped":skipped,"current_and_registered_preserved":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn write(p:&Path,v:&Value){fs::create_dir_all(p.parent().unwrap()).unwrap();fs::write(p,v.to_string()).unwrap();}
    #[test]
    fn protects_current_registered_mounts_and_saves(){
        let root=std::env::temp_dir().join(format!("monkey-cleanup-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));fs::create_dir(&root).unwrap();let root=fs::canonicalize(root).unwrap();
        let group=root.join("games/Game--0123456789abcdef");let a=group.join(".cache-1");let b=group.join(".cache-2");let c=group.join(".cache-3");let d=group.join(".cache-4");let e=group.join(".cache-5");let f=group.join(".cache-6");let g=group.join(".cache-7");
        let m=json!({"schema":2,"title_id":"PPSA12345","host":"server","port":18773,"remote_root":"Game","files":[{"path":"eboot.bin"}]});
        for p in [&a,&b,&c,&d,&e,&f,&g]{write(&p.join(".monkey-network-source.json"),&m);fs::write(p.join("eboot.bin"),b"test").unwrap();}
        fs::create_dir(e.join("savedata")).unwrap();std::os::unix::fs::symlink(&a,f.join("link")).unwrap();fs::write(g.join("user-created.bin"),b"keep").unwrap();
        write(&group.join("current.json"),&json!({"path":b}));
        let o=root.join("overlays/PPSA12345/1");let old=root.join("overlays/PPSA12345/2");for p in [&o,&old]{fs::create_dir_all(p).unwrap();fs::write(p.join("libSceAmpr.sprx"),b"test").unwrap();}
        let mut owner=m.clone();owner["status"]=json!("installed");owner["app0"]=json!(a);owner["overlay"]=json!(o);let record=root.join("registered/PPSA12345.json");write(&record,&owner);
        let mounts=||Ok(vec![("/system_ex/app/PPSA12345".into(),d.to_string_lossy().into_owned(),1)]);
        owner["status"]=json!("install_pending");write(&record,&owner);assert!(clean(&root,None,||false,mounts).is_err());assert!(c.exists());
        owner["status"]=json!("installed");write(&record,&owner);assert!(clean(&root,None,||true,mounts).is_err());assert!(clean(&root,None,||false,||Ok(vec![])).is_err());
        let check=preview(&root,||false,mounts).unwrap();assert_eq!(check["eligible_caches"],1);assert_eq!(check["eligible_overlays"],1);assert_eq!(check["freed_bytes"],0);assert!(c.exists()&&old.exists());
        let result=clean(&root,None,||false,mounts).unwrap();assert_eq!(result["removed_caches"],1);assert_eq!(result["removed_overlays"],1);assert!(!c.exists());assert!(!old.exists());for p in [&a,&b,&d,&e,&f,&g,&o]{assert!(p.exists());}fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn truncated_and_alias_mounts_are_protected(){let p=Path::new("/data/MonkeyNetwork/games/abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz--0123456789abcdef/.cache-1234567890123");let s=p.to_str().unwrap();let alias=s.replacen("/data/","/user/data/",1);assert!(possibly_mount(p,&[("/x".into(),alias,1)]));assert!(possibly_mount(p,&[("/x".into(),s[..87].into(),1)]));assert!(!possibly_mount(p,&[("/data".into(),"/dev/ssd".into(),1)]));}
}
