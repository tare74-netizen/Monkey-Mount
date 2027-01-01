// SPDX-License-Identifier: GPL-3.0-or-later
//! Native management client. All writes use the existing loopback management
//! endpoints; no direct access to the config or learning files.
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

pub const SERVER_FIELDS: &[(&str, &str, &str)] = &[
    ("bind", "Bind IPv4", "restart"), ("port", "DATA port", "restart"),
    ("allowed", "Allowed IPv4 addresses", "restart"),
    ("connections", "DATA connections", "live"), ("cache_mib", "RAM cache (MiB)", "live"),
    ("prefetch_mib", "Prefetch (MiB)", "live"), ("adaptive", "Adaptive prefetch", "live"),
    ("memory_guard", "Memory guard", "live"), ("reserve_mib", "RAM reserve (MiB)", "live"),
    ("depth", "Library scan depth", "scan"), ("control_enabled", "CONTROL enabled", "restart"),
    ("control_connections", "CONTROL connections", "live when available"),
    ("telemetry_queue_capacity", "Telemetry queue capacity", "restart"),
    ("telemetry_mode", "Legacy learning preference (inactive)", "restart"),
];
pub const SSD_FIELDS: &[(&str, &str)] = &[
    ("usb_reader","USB 1 enabled"),("usb2_reader","USB 2 enabled"),
    ("adaptive","USB 1 adaptive"),("usb2_adaptive","USB 2 adaptive"),
    ("lanes","LAN readers"),("lan_batch_mib","LAN batch (MiB)"),
    ("lan_batch_windows","LAN batch windows"),
    ("usb_lanes","USB 1 readers"),("usb2_lanes","USB 2 readers"),
    ("usb_batch_windows","USB 1 batch windows"),("usb2_batch_windows","USB 2 batch windows"),
    ("usb1_min_mib","USB 1 min (MiB)"),("usb1_initial_mib","USB 1 fixed / initial"),("usb1_max_mib","USB 1 max (MiB)"),
    ("usb2_min_mib","USB 2 min (MiB)"),("usb2_initial_mib","USB 2 fixed / initial"),("usb2_max_mib","USB 2 max (MiB)"),
];

pub const BANANA_SECTIONS:[&str;3]=["Connection & library","Runtime defaults","Local fallback & readers"];
pub const BANANA_FIELDS:[&[(&str,&str,bool)];3]=[
    &[
        ("enabled","Enable network",true),("host","Server IPv4 / hostname",false),("port","BNP2 port",false),
        ("root","Source filter (blank = all)",false),("scan_depth","Scan depth",false),
        ("timeout_sec","Socket timeout (seconds)",false),("cache_limit_mib","Max staging per game (MiB)",false),
        ("debug","Debug details",true),("logging","Persistent log",true),("notifications","PS5 notifications",true),
    ],
    &[
        ("playgo","PlayGo Fix",true),("workers","Workers",false),("ram_mib","RAM cache preference (MiB)",false),
        ("prefetch","Prefetch preference (not applied yet)",true),("reconnect","Reconnect",true),
    ],
    &[
        ("meter","I/O meter",true),("lanes","LAN readers",false),
        ("lan_batch_mib","LAN batch (MiB)",false),("lan_batch_windows","LAN batch windows",false),
        ("usb_reader","USB 1 enabled",true),("usb_lanes","USB 1 readers",false),
        ("usb2_reader","USB 2 enabled",true),("usb2_lanes","USB 2 readers",false),
    ],
];

pub fn banana_route(section:usize)->io::Result<&'static str>{
    match section{0|1=>Ok("/api/banana-network/settings"),2=>Ok("/api/banana-network/dual-free"),_=>Err(invalid("Invalid Banana Drive section"))}
}
pub fn banana_value(snapshot:&Value,section:usize)->&Value{
    if section==2{&snapshot["storage"]}else{&snapshot["network"]}
}
/// Merge only edited, exposed fields, not unknown/hidden settings or other sections.
fn banana_validate(section:usize,v:&Value)->io::Result<()>{
    let fields=BANANA_FIELDS.get(section).ok_or_else(||invalid("Invalid Banana Drive section"))?;
    for (key,_,boolean) in *fields{
        let value=&v[*key];
        let valid=if section==2{value.is_u64()}
            else if *boolean{value.is_boolean()}
            else if matches!(*key,"host"|"root"){value.is_string()}
            else{value.is_u64()};
        if !valid{return Err(invalid(format!("Console settings missing or invalid: {key}")));}
    }
    Ok(())
}
pub fn banana_patch(section:usize,latest:&Value,baseline:&Value,draft:&Value)->io::Result<Value>{
    let fields=BANANA_FIELDS.get(section).ok_or_else(||invalid("Invalid Banana Drive section"))?;
    let mut out=json!({});
    for (key,_,_) in *fields{
        let old=baseline.get(*key).ok_or_else(||invalid(format!("Missing {key} baseline")))?;
        let new=draft.get(*key).ok_or_else(||invalid(format!("Missing {key} draft")))?;
        let current=latest.get(*key).ok_or_else(||invalid(format!("Missing {key} on console")))?;
        if new!=old{
            if current!=old&&current!=new{return Err(invalid(format!("{key} changed on PS5; reload settings first")));}
            if current!=new{out[*key]=new.clone();}
        }
    }
    Ok(out)
}

const MAX_RESPONSE: u64 = 8 * 1024 * 1024;
fn invalid(s: impl Into<String>) -> io::Error { io::Error::other(s.into()) }

pub fn api(path: &str, post: bool, value: Option<&Value>) -> io::Result<Value> {
    // All callers select from this fixed set. No proxy, redirects or remote URLs.
    if !matches!(path, "/api/state" | "/api/settings" | "/api/ssd-settings" |
        "/api/runtime-settings" | "/api/scan" | "/api/clear-cache" | "/api/folders" | "/api/browse-folders") {
        return Err(invalid("Invalid management endpoint"));
    }
    let addr = SocketAddr::from(([127,0,0,1], crate::management_state::MANAGEMENT_PORT));
    http_json(addr,path,post,value,true)
}

/// Existing PS5 Manager preparation route. No new protocol or block-selection
/// authority. Only the server's currently allowed, non-loopback private peers.
pub const MANAGER_PORT:u16=18765;
#[derive(Clone,Debug)]
pub enum ManagerAction { Titles, Status, Apply(String), RefreshHome(String,bool), Launch(String), StopGame(String), GameStatus, BananaRead(bool), BananaSave(usize,Value,Value), BananaBrowse, BananaTest }
pub fn manager_peers(settings:&Value)->Vec<String>{
    settings["allowed"].as_array().into_iter().flatten().filter_map(Value::as_str)
        .filter_map(|s|s.parse::<Ipv4Addr>().ok())
        .filter(|a| !a.is_loopback()&&(a.is_private()||a.is_link_local()))
        .map(|a|a.to_string()).collect()
}
pub fn valid_preparation_title(s:&str)->bool{
    s.len()==9&&s.starts_with("PPSA")&&s.as_bytes()[4..].iter().all(u8::is_ascii_digit)
}
pub fn manager_api(peer:&str,running:&Value,action:&ManagerAction)->io::Result<Value>{
    let addr:Ipv4Addr=peer.parse().map_err(|_|invalid("Invalid PS5 IPv4 address"))?;
    if !manager_peers(running).iter().any(|a|a==&addr.to_string()){
        return Err(invalid("Select a PS5 from the running allowed addresses"));
    }
    let endpoint=SocketAddr::from((addr,MANAGER_PORT));
    match action{
        ManagerAction::Titles=>http_json(endpoint,"/api/banana-network/installed",false,None,false),
        ManagerAction::GameStatus=>http_json(endpoint,"/api/game-control",false,None,false),
        ManagerAction::BananaRead(_)=>{
            let network=http_json(endpoint,banana_route(0)?,false,None,false)?;
            let storage=http_json(endpoint,banana_route(2)?,false,None,false)?;
            banana_validate(0,&network)?;banana_validate(1,&network)?;banana_validate(2,&storage)?;
            Ok(json!({"network":network,"storage":storage}))
        },
        ManagerAction::BananaSave(section,baseline,draft)=>{
            let route=banana_route(*section)?;
            let latest=http_json(endpoint,route,false,None,false)?;
            banana_validate(*section,&latest)?;banana_validate(*section,draft)?;
            let patch=banana_patch(*section,&latest,baseline,draft)?;
            let saved=if patch.as_object().is_some_and(|o|o.is_empty()){latest}
                else{http_json(endpoint,route,true,Some(&patch),false)?};
            banana_validate(*section,&saved)?;
            if BANANA_FIELDS[*section].iter().any(|(key,_,_)|
                draft[*key]!=baseline[*key]&&saved[*key]!=draft[*key]){
                return Err(invalid("Console did not acknowledge the edited settings"));
            }
            Ok(json!({"section":section,"saved":saved}))
        },
        ManagerAction::BananaBrowse=>http_json(endpoint,"/api/banana-network/browse",true,Some(&json!({})),false),
        ManagerAction::BananaTest=>http_json(endpoint,"/api/banana-network/test",true,Some(&json!({})),false),
        ManagerAction::Status=>{
            let mut status=http_json(endpoint,"/api/banana-network/ssd-preparation",false,None,false)?;
            status["home_refresh"]=match http_json(endpoint,"/api/banana-network/home-refresh",false,None,false){
                Ok(v)=>v,Err(e)=>json!({"error":e.to_string()})};
            status["game_control"]=match http_json(endpoint,"/api/game-control",false,None,false){
                Ok(v)=>v,Err(e)=>json!({"error":e.to_string()})};
            Ok(status)
        },
        ManagerAction::Launch(title)|ManagerAction::StopGame(title)=>{
            if !valid_preparation_title(title){return Err(invalid("Select an installed PPSA title"));}
            let operation=if matches!(action,ManagerAction::Launch(_)){"launch"}else{"stop"};
            let body=json!({"title_id":title,"operation":operation,"confirm":title});
            let result=http_json(endpoint,"/api/game-control",true,Some(&body),false)?;
            if result["ok"]!=true||result["accepted"]!=true||result["title_id"]!=title.as_str()||result["operation"]!=operation{
                return Err(invalid("PS5 did not acknowledge the requested game operation"));
            }
            Ok(result)
        },
        ManagerAction::Apply(title)|ManagerAction::RefreshHome(title,_)=>{
            if !valid_preparation_title(title){return Err(invalid("Select an installed PPSA title"));}
            let (path,body)=match action{
                ManagerAction::RefreshHome(_,strict)=>("/api/banana-network/home-refresh",json!({"title_id":title,"require_server_policy":strict})),
                _=>("/api/banana-network/ssd-preparation",json!({"title_id":title})),
            };
            let result=http_json(endpoint,path,true,Some(&body),false)?;
            if result["ok"]!=true||result["queued"]!=true||result["title_id"]!=title.as_str(){
                return Err(invalid("PS5 did not confirm the requested title was queued"));
            }
            Ok(result)
        }
    }
}

fn http_json(addr:SocketAddr,path:&str,post:bool,value:Option<&Value>,management:bool)->io::Result<Value>{
    let body = value.map(serde_json::to_vec).transpose().map_err(io::Error::other)?
        .unwrap_or_default();
    if body.len() > 256 * 1024 || (!post && value.is_some()) {
        return Err(invalid("Invalid management body"));
    }
    let timeout = Duration::from_secs(5);
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(stream, "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        if post {"POST"} else {"GET"}, path, addr)?;
    if post && management { stream.write_all(b"X-Monkey-Management: 1\r\n")?; }
    if value.is_some() { stream.write_all(b"Content-Type: application/json\r\n")?; }
    write!(stream, "Content-Length: {}\r\n\r\n", body.len())?;
    stream.write_all(&body)?;
    let mut bytes=Vec::new();
    stream.take(MAX_RESPONSE+1).read_to_end(&mut bytes)?;
    parse_response(&bytes)
}

fn parse_response(bytes: &[u8]) -> io::Result<Value> {
    if bytes.len() as u64 > MAX_RESPONSE {return Err(invalid("Management response too large"));}
    let end=bytes.windows(4).position(|w| w==b"\r\n\r\n")
        .ok_or_else(||invalid("Invalid HTTP response"))?;
    let head=std::str::from_utf8(&bytes[..end]).map_err(io::Error::other)?;
    let status=head.lines().next().and_then(|l|l.split_ascii_whitespace().nth(1))
        .and_then(|n|n.parse::<u16>().ok()).ok_or_else(||invalid("Invalid HTTP status"))?;
    let length=head.lines().skip(1).filter_map(|line|line.split_once(':'))
        .find(|(k,_)|k.eq_ignore_ascii_case("Content-Length"))
        .and_then(|(_,v)|v.trim().parse::<usize>().ok())
        .ok_or_else(||invalid("Missing response length"))?;
    let body=&bytes[end+4..];
    if length != body.len() {return Err(invalid("Incomplete management response"));}
    let v:Value=serde_json::from_slice(body).map_err(io::Error::other)?;
    if status != 200 {return Err(invalid(format!("HTTP {status}: {}",v["error"].as_str().unwrap_or("management request failed"))));}
    Ok(v)
}

/// Preserve unrelated settings; reject an edited field changed since reload.
pub fn merge_config(latest: &Value, baseline: &Value, draft: &Value, keys: &[&str]) -> io::Result<Value> {
    let mut candidate=latest.clone();
    if !candidate.is_object() || !baseline.is_object() || !draft.is_object() {
        return Err(invalid("No configuration loaded"));
    }
    for &key in keys {
        if draft.get(key).is_none() || baseline.get(key).is_none() || latest.get(key).is_none() {
            return Err(invalid(format!("Missing {key}")));
        }
        if draft[key] != baseline[key] {
            if latest[key] != baseline[key] {
                return Err(invalid(format!("{key} changed elsewhere; reload first")));
            }
            candidate[key]=draft[key].clone();
        }
    }
    let typed:crate::config::Config=serde_json::from_value(candidate.clone()).map_err(io::Error::other)?;
    typed.validate()?;
    if typed.port == crate::management_state::MANAGEMENT_PORT {
        return Err(invalid("DATA conflicts with Management port"));
    }
    Ok(candidate)
}

pub fn save_config(baseline:&Value,draft:&Value,keys:&[&str])->io::Result<Value>{
    let latest=api("/api/settings",false,None)?;
    let next=merge_config(&latest,baseline,draft,keys)?;
    let result=api("/api/settings",true,Some(&next))?;
    if result["saved"] != true { return Err(invalid("Settings were not saved")); }
    Ok(next)
}

/// Title revision alone is insufficient for an inherited/default policy.
pub fn policy_signature(v:&Value)->Value {
    let (source,policy)=if v["settings"].is_object(){("title",&v["settings"])}
        else if v["defaults"].is_object(){("default",&v["defaults"])}
        else {("draft",&Value::Null)};
    json!([v["title_id"],v["revision"],source,policy,saved_reader_values(v)])
}
pub fn policy_values(v:&Value)->Value {
    if v["settings"].is_object(){v["settings"].clone()}
    else if v["defaults"].is_object(){v["defaults"].clone()}
    else {json!({"ssd":0,"ssd_update":0,"ssd_min_mib":20480,"ssd_mib":32768,"ssd_max_mib":40960})}
}

pub fn saved_reader_values(v:&Value)->Value{
    let mut defaults=json!({"lanes":4,"ssd_lanes":4,"usb_reader":0,"usb_lanes":1,"adaptive":1,"usb_batch_windows":8,"min":1048576,"initial":2097152,"max":8388608,"grow_ms":18,"shrink_ms":30,"fill":75,"gap_mib":32,"lan_batch_mib":1,"lan_batch_windows":1,"usb2_reader":1,"usb2_lanes":2,"usb2_batch_windows":8,"usb2_adaptive":1,"usb2_min":1048576,"usb2_initial":2097152,"usb2_max":8388608,"usb2_grow_ms":18,"usb2_shrink_ms":30,"usb2_fill":75,"usb2_gap_mib":32});
    if let Some(reader)=v["settings"]["reader"].as_object().or_else(||v["defaults"]["reader"].as_object()){
        for (k,val) in reader { defaults[k]=val.clone(); }
    }
    for (field,key) in BATCH_FIELDS { defaults[field]=json!(defaults[key].as_u64().unwrap_or(0)>>20); }
    defaults
}
const BATCH_FIELDS:[(&str,&str);6]=[
    ("usb1_min_mib","min"),("usb1_initial_mib","initial"),("usb1_max_mib","max"),
    ("usb2_min_mib","usb2_min"),("usb2_initial_mib","usb2_initial"),("usb2_max_mib","usb2_max")
];
pub fn with_saved_readers(v:&Value,mut reader:Value)->Value{
    for (field,key) in BATCH_FIELDS {
        let n=reader[field].as_u64().unwrap_or(0);
        reader[key]=json!(n.checked_mul(1048576).unwrap_or(0));
        if let Some(obj)=reader.as_object_mut(){obj.remove(field);}
    }
    let mut policy=policy_values(v);
    policy["reader"]=reader;
    policy["ssd_update"]=json!(0);
    policy["ssd"]=json!(0);
    policy
}

pub fn live_report(state:&Value)->Option<&Value>{
    let s=&state["control_sync"]["latest"];
    (s["active"]==true && s["wire_version"]=="MCS6" && s["session"].is_string() &&
        s["archive"].is_string() && s["root"].is_string() && s["engine"].is_object()).then_some(s)
}
pub fn same_live(a:&Value,b:&Value)->bool{
    ["session","archive","root"].iter().all(|k|a[*k]==b[*k])
}
pub fn live_reader_values(report:&Value)->Value{
    let e=&report["engine"];
    json!({"lanes":e["lan_readers"],"lan_batch_mib":e["lan_batch_mib"],"lan_batch_windows":e["lan_batch_windows"],
        "usb_reader":u8::from(e["usb_reader"]==true),"usb2_reader":u8::from(e["usb2_reader"]==true),
        "adaptive":u8::from(e["adaptive"]==true),"usb2_adaptive":u8::from(e["usb2_adaptive"]==true),
        "usb_lanes":e["usb_readers"],"usb2_lanes":e["usb2_readers"],
        "usb_batch_windows":e["batch_windows"],"usb2_batch_windows":e["usb2_batch_windows"],
        "usb1_min_mib":e["min_mib"],"usb1_initial_mib":e["initial_mib"],"usb1_max_mib":e["max_mib"],
        "usb2_min_mib":e["usb2_min_mib"],"usb2_initial_mib":e["usb2_initial_mib"],"usb2_max_mib":e["usb2_max_mib"]})
}
pub fn live_request(target:&Value,draft:&Value)->Value{
    json!({"session":target["session"],"archive":target["archive"],"root":target["root"],"kind":"multi_tuning",
        "lan_readers":draft["lanes"],"lan_batch_mib":draft["lan_batch_mib"],"lan_batch_windows":draft["lan_batch_windows"],
        "usb_reader":draft["usb_reader"]==1,"usb2_reader":draft["usb2_reader"]==1,
        "adaptive":draft["adaptive"]==1,"usb2_adaptive":draft["usb2_adaptive"]==1,
        "usb_readers":draft["usb_lanes"],"usb2_readers":draft["usb2_lanes"],
        "batch_windows":draft["usb_batch_windows"],"usb2_batch_windows":draft["usb2_batch_windows"],
        "min_mib":draft["usb1_min_mib"],"initial_mib":draft["usb1_initial_mib"],"max_mib":draft["usb1_max_mib"],
        "usb2_min_mib":draft["usb2_min_mib"],"usb2_initial_mib":draft["usb2_initial_mib"],"usb2_max_mib":draft["usb2_max_mib"]})
}

#[derive(Clone,Debug)]
pub struct Sample {
    pub at:Instant,
    pub source:[Option<f64>;3], // decimal MB/s, console interval clock only
    pub latency:[Option<f64>;3], // ms
    pub server:[Option<f64>;3], // decimal MB/s, host poll elapsed time
    pub server_latency:Option<f64>, // measured server request delta, ms
}
#[derive(Default)]
pub struct History {
    pub samples:VecDeque<Sample>,
    previous:Option<(Instant,Value)>,
}
impl History {
    pub fn push(&mut self, state:Option<&Value>, now:Instant) {
        let mut sample=Sample{at:now,source:[None;3],latency:[None;3],server:[None;3],server_latency:None};
        if let Some(s)=state{
            let m=&s["client_io"];
            if m["available"]==true && m["age_ms"].as_u64().is_some_and(|age|age<=3000) {
                if let Some(span)=m["span_us"].as_u64().filter(|n|*n>0) {
                    for (i,key) in ["lan","usb","usb2"].iter().enumerate() {
                        sample.source[i]=m[*key]["interval_bytes"].as_u64().map(|n|n as f64 / span as f64);
                        sample.latency[i]=m[*key]["interval_reads"].as_u64().filter(|n|*n>0)
                            .and_then(|n|m[*key]["interval_latency_us"].as_u64().map(|t|t as f64/n as f64/1000.0));
                    }
                }
            }
            let stats=&s["stats"];
            if let Some((then,old))=&self.previous {
                let elapsed=now.saturating_duration_since(*then).as_secs_f64();
                if elapsed>0.0 && elapsed<=60.0 && stats["uptime_seconds"].as_u64().zip(old["uptime_seconds"].as_u64()).is_some_and(|(a,b)|a>=b) {
                    for(i,key) in ["network_bytes","disk_bytes","prefetch_disk_bytes"].iter().enumerate(){
                        sample.server[i]=stats[*key].as_u64().zip(old[*key].as_u64())
                            .and_then(|(a,b)|a.checked_sub(b)).map(|d|d as f64/elapsed/1e6);
                    }
                    let delta=|key:&str|stats[key].as_u64().zip(old[key].as_u64()).and_then(|(a,b)|a.checked_sub(b));
                    sample.server_latency=delta("requests").filter(|n|*n>0)
                        .zip(delta("read_ns")).map(|(n,ns)|ns as f64/n as f64/1e6);
                }
            }
            self.previous=Some((now,stats.clone()));
        } else {self.previous=None;}
        self.samples.push_back(sample);
        while self.samples.len()>120 || self.samples.front().is_some_and(|s|now.saturating_duration_since(s.at)>Duration::from_secs(60)){
            self.samples.pop_front();
        }
    }
}

pub fn value_text(v:&Value)->String {
    match v {Value::Null=>"Unavailable".into(),Value::String(s)=>s.clone(),_=>v.to_string()}
}
pub fn rows(label:&str,v:&Value,out:&mut String) {
    match v {
        Value::Object(o)=>{for(k,v)in o{let path=if label.is_empty(){k.clone()}else{format!("{label} / {k}")};rows(&path,v,out);}},
        Value::Array(a)=>{if a.is_empty(){out.push_str(&format!("{label}: —\r\n"));}else{
            for(i,v)in a.iter().enumerate(){rows(&format!("{label} / {}",i+1),v,out);}
        }},
        _=>out.push_str(&format!("{label}: {}\r\n",value_text(v))),
    }
}

#[cfg(test)]
mod tests{
    #[test]
    fn native_reader_policy_and_live_payload_keep_sources_separate(){
        let base=json!({"settings":null,"defaults":null});
        let mut v=saved_reader_values(&base);
        v["usb1_initial_mib"]=json!(24);v["usb1_max_mib"]=json!(32);
        v["usb2_initial_mib"]=json!(12);v["usb2_max_mib"]=json!(16);
        let saved=with_saved_readers(&base,v.clone());
        assert_eq!(saved["reader"]["initial"],24*1048576);
        assert_eq!(saved["reader"]["usb2_initial"],12*1048576);
        assert!(saved["reader"].get("usb1_initial_mib").is_none());
        let target=json!({"session":"42","archive":"07".repeat(16),"root":"fixture"});
        let req=live_request(&target,&v);
        assert_eq!(req["kind"],"multi_tuning");
        assert_eq!(req["initial_mib"],24);
        assert_eq!(req["usb2_initial_mib"],12);
        assert_eq!(req["session"],"42");
    }
    #[test]
    fn banana_edits_only_visible_fields_and_rejects_conflict(){
        let mut baseline=json!({});
        for (k,_,_) in BANANA_FIELDS[2]{baseline[*k]=json!(0);}
        let mut draft=baseline.clone();draft["lanes"]=json!(4);
        let mut latest=baseline.clone();latest["adaptive"]=json!(1);latest["meter"]=json!(1);
        assert_eq!(banana_patch(2,&latest,&baseline,&draft).unwrap(),json!({"lanes":4}));
        latest["lanes"]=json!(2);
        assert!(banana_patch(2,&latest,&baseline,&draft).is_err());
        latest["lanes"]=json!(4);
        assert_eq!(banana_patch(2,&latest,&baseline,&draft).unwrap(),json!({}));
        assert_eq!(banana_route(0).unwrap(),banana_route(1).unwrap());
        assert_ne!(banana_route(1).unwrap(),banana_route(2).unwrap());
    }
    use super::*;
    #[test]fn http_validates_length_and_status(){
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap(),json!({}));
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{}").is_err());
    }
    #[test]fn config_merges_only_edited_fields(){
        let base=serde_json::to_value(crate::config::Config::default()).unwrap();
        let mut draft=base.clone();draft["connections"]=json!(7);
        let mut latest=base.clone();latest["cache_mib"]=json!(200);
        let result=merge_config(&latest,&base,&draft,&["connections","cache_mib"]).unwrap();
        assert_eq!(result["cache_mib"],200);assert_eq!(result["connections"],7);
        latest["connections"]=json!(6);
        assert!(merge_config(&latest,&base,&draft,&["connections"]).is_err());
    }
    #[test]fn manual_preparation_selects_only_allowed_lan_peers_and_exact_titles(){
        let running=json!({"allowed":["127.0.0.1","192.168.100.18","169.254.1.1","8.8.8.8","garbage"]});
        assert_eq!(manager_peers(&running),vec!["192.168.100.18","169.254.1.1"]);
        assert!(valid_preparation_title("PPSA38500"));
        for bad in ["default","PPSA3850","NPXS12345","PPSA3x500","PPSA38500/"]{
            assert!(!valid_preparation_title(bad));
        }
        assert!(manager_api("8.8.8.8",&running,&ManagerAction::Status).is_err());
        assert!(manager_api("192.168.100.18",&running,&ManagerAction::Apply("default".into())).is_err());
        assert!(manager_api("192.168.100.18",&running,&ManagerAction::Launch("default".into())).is_err());
        assert!(manager_api("192.168.100.18",&running,&ManagerAction::StopGame("default".into())).is_err());
    }
    #[test]fn server_latency_is_measured_from_counter_deltas(){
        let now=Instant::now();let mut h=History::default();
        let first=json!({"stats":{"uptime_seconds":100,"requests":50,"read_ns":100000000}});
        let second=json!({"stats":{"uptime_seconds":101,"requests":60,"read_ns":130000000}});
        h.push(Some(&first),now);
        assert_eq!(h.samples.back().unwrap().server_latency,None);
        h.push(Some(&second),now+Duration::from_secs(1));
        assert_eq!(h.samples.back().unwrap().server_latency,Some(3.0));
        h.push(Some(&second),now+Duration::from_secs(2));
        assert_eq!(h.samples.back().unwrap().server_latency,None);
    }
    #[test]fn inherited_change_is_detected_without_title_revision(){
        let a=json!({"title_id":"PPSA12345","revision":0,"settings":null,"defaults":null});
        let mut b=a.clone();b["defaults"]=json!({"ssd":1,"ssd_update":0,"ssd_min_mib":20480,"ssd_mib":32768,"ssd_max_mib":40960});
        assert_ne!(policy_signature(&a),policy_signature(&b));
        assert_eq!(a["revision"],b["revision"]);
    }
    #[test]fn console_rates_are_fresh_measured_not_poll_deltas(){
        let now=Instant::now();let mut h=History::default();
        let mut state=json!({"client_io":{"available":true,"age_ms":1,"span_us":1000000,"lan":{"interval_bytes":100000000,"interval_reads":100,"interval_latency_us":200000}}});
        h.push(Some(&state),now);
        assert_eq!(h.samples.back().unwrap().source,[Some(100.0),None,None]);
        assert_eq!(h.samples.back().unwrap().latency[0],Some(2.0));
        state["client_io"]["age_ms"]=json!(4000);
        h.push(Some(&state),now+Duration::from_secs(1));
        assert_eq!(h.samples.back().unwrap().source,[None;3]);
    }
}
