// Modified by Monkey Incorporate, 2026-12-08 — SourceGuard RC1 management and compatibility integration.
//! Per-title settings and explicit Home activation; no ownership authorization.
//! Independent per-title profiles, never written to game folders or savedata.
use crate::config::Settings;
use crate::scan::{Kind, Packing, Source};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path,PathBuf};

const ROOT: &str = "/data/MonkeyVirtualDisc/kraken";

// Serialize only profile writers, not lengthy scan/cache work.
static PROFILE_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[derive(Clone, PartialEq, Eq)]
pub struct Policy {
    pub mode: String,       // preserve | manual | managed
    pub enabled: bool,      // automatic by default; false only after explicit opt-out
    pub ampr: String,       // auto | on | off | 0.5.0 | 0.5.1 | 0.5.2 | 0.5.3 | 0.5.4
    pub fakelib: String,    // auto | on | off
    pub playgo: String,     // auto | on | off
    pub emulators_only: bool,
    pub force_playgo: bool,
}
impl Default for Policy {
    fn default() -> Self { Self { mode: "managed".into(), enabled: true,
        ampr: "auto".into(), fakelib: "auto".into(), playgo: "auto".into(),
        emulators_only: false, force_playgo: false } }
}
fn legacy_flag(name:&str,tid:&str)->bool {
    fs::read_to_string(Path::new(ROOT).join(name)).ok().is_some_and(|raw|
        raw.lines().map(str::trim).filter(|l| !l.starts_with('#')).any(|l| l==tid))
}
fn profile_path(tid: &str) -> PathBuf { Path::new(ROOT).join("profiles").join(format!("{tid}.json")) }
fn owner_path(tid: &str) -> PathBuf { Path::new(ROOT).join("ownership").join(format!("{tid}.json")) }
fn atomic_json(path: &Path, v: &Value) -> Result<(), String> {
    if let Some(d)=path.parent() { fs::create_dir_all(d).map_err(|e|e.to_string())?; }
    let tmp=path.with_extension("monkey-tmp");
    fs::write(&tmp,v.to_string()).map_err(|e|e.to_string())?;
    fs::rename(&tmp,path).map_err(|e|e.to_string())
}
fn str_val(v:&Value,key:&str,default:&str)->String {
    v.get(key).and_then(Value::as_str).unwrap_or(default).to_string()
}
pub fn read(tid: &str) -> Policy {
    let mut p=Policy::default();
    // v0.4.9 compatibility: carry forward hand-edited flags on first use.
    // Explicit JSON profiles take precedence, so old defaults stay overridable.
    p.emulators_only=tid=="PPSA36458" || legacy_flag("emulators-only.txt",tid);
    p.force_playgo=legacy_flag("force-playgo.txt",tid);
    let Ok(raw)=fs::read(profile_path(tid)) else { return p; };
    let Ok(v)=serde_json::from_slice::<Value>(&raw) else { return p; };
    if v["home_policy_v2"].as_bool() == Some(true) {
        p.mode=str_val(&v,"mode","managed");
        p.enabled=v["enabled"].as_bool().unwrap_or(true);
    }
    p.ampr=str_val(&v,"ampr","auto");
    if !["auto","on","off","0.5.0","0.5.1","0.5.2","0.5.3","0.5.4"].contains(&p.ampr.as_str()) { p.ampr="auto".into(); }
    p.fakelib=str_val(&v,"fakelib","auto");
    p.playgo=str_val(&v,"playgo","auto");
    p.emulators_only=v["emulators_only"].as_bool().unwrap_or(p.emulators_only);
    p.force_playgo=v["force_playgo"].as_bool().unwrap_or(p.force_playgo);
    if !["preserve","manual","managed"].contains(&p.mode.as_str()) { p.mode="managed".into(); }
    if p.mode=="preserve" { p.enabled=false; }
    p
}
fn data(p:&Policy)->Value {
    json!({"home_policy_v2":true,"mode":p.mode,"enabled":p.enabled,"ampr":p.ampr,"fakelib":p.fakelib,
        "playgo":p.playgo,"emulators_only":p.emulators_only,"force_playgo":p.force_playgo})
}
// A stable path hash is only a filename; the full identity is checked before use.
fn new_source_defaults(tid:&str)->bool {
    let path=profile_path(tid);
    match fs::read(&path){Ok(raw)=>serde_json::from_slice::<Value>(&raw).ok().is_some_and(|v|v["source_defaults_v44"]==true),Err(e)=>e.kind()==std::io::ErrorKind::NotFound}
}
fn save_common(tid:&str,p:&Policy)->Result<(),String>{
    let mut v=data(p);v["source_defaults_v44"]=json!(new_source_defaults(tid));atomic_json(&profile_path(tid),&v)
}
fn source_profile_path(src:&Source)->PathBuf {
    let mut h=0xcbf29ce484222325u64;
    for b in src.path.to_string_lossy().as_bytes(){h=(h ^ u64::from(*b)).wrapping_mul(0x100000001b3);}
    Path::new(ROOT).join("source-profiles").join(&src.title_id).join(format!("{h:016x}.json"))
}
fn read_source_checked(src:&Source)->Result<Policy,String>{
    if src.path.to_str().is_none()||!crate::scan::valid_tid(&src.title_id){return Err("Source profile identity is not representable".into())}
    let mut p=read(&src.title_id);
    let v=match crate::network::read_json_file(&source_profile_path(src),65536){
        Ok(v)=>v,Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{
            if new_source_defaults(&src.title_id) && !matches!(src.kind,Kind::Folder(Packing::Plain)) {p.force_playgo=true;}
            return Ok(p)
        },Err(e)=>return Err(e.to_string())};
    if v["source"].as_str()!=src.path.to_str()||v["title_id"].as_str()!=Some(src.title_id.as_str()) {return Err("Source profile identity mismatch".into())}
    p.ampr=str_val(&v,"ampr",&p.ampr);p.fakelib=str_val(&v,"fakelib",&p.fakelib);p.playgo=str_val(&v,"playgo",&p.playgo);
    p.emulators_only=v["emulators_only"].as_bool().unwrap_or(p.emulators_only);p.force_playgo=v["force_playgo"].as_bool().unwrap_or(p.force_playgo);
    if !["auto","on","off","0.5.0","0.5.1","0.5.2","0.5.3","0.5.4"].contains(&p.ampr.as_str())||!["auto","on","off"].contains(&p.playgo.as_str())||!["auto","on","off"].contains(&p.fakelib.as_str()){return Err("Invalid source profile".into())}
    Ok(p)
}
pub fn read_source(src:&Source)->Policy {read_source_checked(src).unwrap_or_else(|_|read(&src.title_id))}
pub fn validate_source_profile(src:&Source)->Result<(),String>{read_source_checked(src).map(|_|())}
fn save_source(src:&Source,p:&Policy)->Result<(),String>{
    let mut v=data(p);v["source"]=json!(src.path);v["title_id"]=json!(src.title_id);
    crate::network::atomic_json(&source_profile_path(src),&v).map_err(|e|e.to_string())
}
pub fn profile_json(src:&Source)->Value {
    let p=read_source(src);
    let mut v=data(&p);
    v["ownership"]=json!(classification(src));
    v["title_id"]=json!(src.title_id);
    v["source"]=json!(src.path.to_string_lossy().to_string());
    v
}
pub fn save_profile(src:&Source,v:&Value)->Result<Value,String> {
    let _guard=PROFILE_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut p=read_source_checked(src)?;
    let obj=v.as_object().ok_or("profile must be a JSON object")?;
    for name in obj.keys() {
        if !["mode","ampr","fakelib","playgo","emulators_only","force_playgo"].contains(&name.as_str()) {
            return Err(format!("unknown or read-only option {name}"));
        }
    }
    for key in ["mode","ampr","fakelib","playgo"] {
        if let Some(value)=v.get(key) {
            let val=value.as_str().ok_or_else(||format!("{key}: string expected"))?;
            let allowed=if key=="mode" { &["preserve","manual","managed"][..] }
                else if key=="ampr" { &["auto","on","off","0.5.0","0.5.1","0.5.2","0.5.3","0.5.4"][..] }
                else { &["auto","on","off"][..] };
            if !allowed.contains(&val) { return Err(format!("{key}: invalid choice")); }
            match key { "mode"=>{p.mode=val.into();p.enabled=val=="managed";}, "ampr"=>p.ampr=val.into(),
                "fakelib"=>p.fakelib=val.into(), "playgo"=>p.playgo=val.into(), _=>{} }
        }
    }
    for key in ["emulators_only","force_playgo"] {
        if let Some(value)=v.get(key) {
            let flag=value.as_bool().ok_or_else(||format!("{key}: boolean expected"))?;
            if key=="emulators_only" {p.emulators_only=flag;} else {p.force_playgo=flag;}
        }
    }
    // PKG mode reads the package through ampr-emu-ng; disallow impossible override.
    if src.kind==Kind::Pkg && p.ampr=="off" {
        return Err("Kraken PKG mode requires AMPR; choose Auto or On".into());
    }
    if v["playgo"]=="off" && v.get("force_playgo").is_none(){p.force_playgo=false;}
    if p.mode=="preserve" { p.enabled=false; }
    // Persist after the current scan, without forcing a cache rebuild.
    save_source(src,&p)?;
    // Registration intent remains title-wide; do not copy source-specific compatibility fields into legacy defaults.
    if v.get("mode").is_some(){let mut common=read(&src.title_id);common.mode=p.mode;common.enabled=p.enabled;
        save_common(&src.title_id,&common)?;}
    Ok(profile_json(src))
}
fn present_or_uncertain(path:&Path)->bool {
    match fs::symlink_metadata(path) {
        Ok(_)=>true,
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>false,
        Err(_)=>true,
    }
}
fn home_present(tid:&str)->bool {
    [Path::new("/user/app").join(tid),
     Path::new("/user/appmeta").join(tid),
     Path::new("/mnt/ext0/user/app").join(tid),
     Path::new("/mnt/ext1/user/app").join(tid),
     Path::new("/mnt/ext0/ps5/user/app").join(tid),
     Path::new("/mnt/ext1/ps5/user/app").join(tid)]
        .iter().any(|p|present_or_uncertain(p))
}
// Home presence is informational, not a permission check.
pub fn classification(src:&Source)->&'static str {
    if home_present(&src.title_id) {"home_present"} else {"available"}
}
pub fn permitted(src:&Source)->bool {
    let p=read_source(src);
    p.enabled && p.mode!="preserve"
}
pub fn arm_home(src:&Source)->Result<Value,String> {
    let _guard=PROFILE_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut p=read_source_checked(src)?;
    if p.mode=="preserve" {p.mode="managed".into();}
    if src.kind==Kind::Pkg && p.ampr=="off" {return Err("PKG requires AMPR; choose Auto or On".into());}
    p.enabled=true;
    save_source(src,&p)?;
    let mut common=read(&src.title_id);common.mode=p.mode;common.enabled=true;
    save_common(&src.title_id,&common)?;
    Ok(profile_json(src))
}
// AUTO is format-aware. Explicit per-title choices are retained for folders.
// The cache engine independently enforces AMPR for PKG.
fn folder_ampr(kind: Kind, choice: &str) -> bool {
    match (kind, choice) {
        (Kind::Pkg, _) => true,
        (Kind::Folder(_), "on") => true,
        (Kind::Folder(_), "0.5.0" | "0.5.1" | "0.5.2" | "0.5.3" | "0.5.4") => true,
        (Kind::Folder(_), "off") => false,
        (Kind::Folder(Packing::Plain), _) => false,
        (Kind::Folder(Packing::Zstd | Packing::Lz4), _) => false,
    }
}
/// Folder enhancements are explicit opt-in; inherited/global settings never select cache mode.
pub fn folder_enhanced(src: &Source) -> bool {
    let p = read_source(src);
    p.ampr == "on" || p.fakelib == "on" || p.playgo == "on" || p.force_playgo || p.emulators_only
        || matches!(p.ampr.as_str(), "0.5.0" | "0.5.1" | "0.5.2" | "0.5.3" | "0.5.4")
}
// Explicit per-game pin wins; Auto/On follow the global version. Off remains off.
fn runtime_version<'a>(choice: &'a str, global: &'a str) -> &'a str {
    match choice { "0.5.0" | "0.5.1" | "0.5.2" | "0.5.3" | "0.5.4" => choice, _ => global }
}
pub fn effective(base:&Settings,src:&Source)->Settings {
    let p=read_source(src);
    let mut out=base.clone();
    out.inject_ampr = folder_ampr(src.kind, &p.ampr);
    out.ampr_version = runtime_version(&p.ampr, &base.ampr_version).into();
    if matches!(src.kind, Kind::Folder(_)) { out.add_emulators = p.fakelib == "on" || p.playgo == "on" || p.force_playgo || p.emulators_only; }
    if p.fakelib!="auto" {out.add_emulators=p.fakelib=="on";}
    if p.playgo=="off" || (p.playgo=="auto" && base.playgo_off.iter().any(|t|t==&src.title_id)) {
        if !out.playgo_off.contains(&src.title_id) {out.playgo_off.push(src.title_id.clone());}
    } else if p.playgo=="on" {out.playgo_off.retain(|t|t!=&src.title_id);}
    out
}


// Preserve emulator overrides, but stop automatic re-registration after explicit removal.
pub fn disarm_home(tid: &str) -> Result<(), String> {
    let _guard=PROFILE_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut p = read(tid);
    p.mode = "preserve".into();
    p.enabled = false;
    save_common(tid,&p)
}

// Only commit the ownership removal after the native result is verified.
pub fn finish_home_uninstall(tid: &str) -> Result<(), String> {
    match fs::remove_file(owner_path(tid)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod v33_folder_ampr_tests {
    use super::*;
    #[test]
    fn defaults_and_explicit_overrides() {
        for packing in [Packing::Plain, Packing::Zstd, Packing::Lz4] {
            assert_eq!(folder_ampr(Kind::Folder(packing), "auto"), false);
            assert!(folder_ampr(Kind::Folder(packing), "on"));
            assert!(folder_ampr(Kind::Folder(packing), "0.5.0"));
            assert!(folder_ampr(Kind::Folder(packing), "0.5.1"));
            assert!(!folder_ampr(Kind::Folder(packing), "off"));
        }
        for choice in ["auto", "on", "off", "0.5.0", "0.5.1", "0.5.2", "0.5.3", "0.5.4"] { assert!(folder_ampr(Kind::Pkg, choice)); }
        for packing in [Packing::Loose, Packing::Zstd, Packing::Lz4] {
            assert!(folder_ampr(Kind::Folder(packing), "0.5.2"));
            assert!(folder_ampr(Kind::Folder(packing), "0.5.3"));
            assert!(folder_ampr(Kind::Folder(packing), "0.5.4"));
        }
        assert_eq!(runtime_version("0.5.0", "0.5.1"), "0.5.0");
        assert_eq!(runtime_version("0.5.1", "0.5.0"), "0.5.1");
        assert_eq!(runtime_version("auto", "0.5.1"), "0.5.1");
        assert_eq!(runtime_version("0.5.2", "0.5.1"), "0.5.2");
        assert_eq!(runtime_version("0.5.3", "0.5.1"), "0.5.3");
        assert_eq!(runtime_version("0.5.4", "0.5.1"), "0.5.4");
        assert_eq!(runtime_version("on", "auto"), "auto");
    }
}
