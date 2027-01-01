// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared, persistent SSD title preferences. CONTROL and loopback management
//! use the same revision-checked store. No access from the DATA read path.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs::File, io::{self, Read}, path::PathBuf, sync::Mutex};

const MAX_TITLES: usize = 4096;
const MAX_FILE: u64 = 4 * 1024 * 1024;
pub const MAX_REQUEST: usize = 2048;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    ssd: u8,
    // Kept in wire/storage for old clients; normalized to zero.
    #[serde(default)]
    ssd_update: u8,
    #[serde(default="default_batch")]
    ssd_batch_mib:u8,
    #[serde(default="default_sorted")]
    ssd_sorted:u8,
    ssd_min_mib: u32,
    ssd_mib: u32,
    ssd_max_mib: u32,
    // Optional for old persisted files and SSD-only clients. A title
    // without a reader override inherits the server default reader policy.
    #[serde(default, skip_serializing_if="Option::is_none")]
    reader: Option<ReaderPolicy>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReaderPolicy {
    #[serde(default="default_lan_batch_mib", skip_serializing_if="is_default_lan_batch_mib")]
    lan_batch_mib: u32,
    #[serde(default="default_lan_batch_windows", skip_serializing_if="is_default_lan_batch_windows")]
    lan_batch_windows: u32,
    #[serde(default="default_usb2_reader", skip_serializing_if="is_default_usb2_reader")]
    usb2_reader: u32,
    #[serde(default="default_usb2_lanes", skip_serializing_if="is_default_usb2_lanes")]
    usb2_lanes: u32,
    #[serde(default="default_usb2_batch_windows", skip_serializing_if="is_default_usb2_batch_windows")]
    usb2_batch_windows: u32,
    #[serde(default="default_usb2_adaptive", skip_serializing_if="is_default_usb2_adaptive")]
    usb2_adaptive: u32,
    #[serde(default="default_usb2_min", skip_serializing_if="is_default_usb2_min")]
    usb2_min: u32,
    #[serde(default="default_usb2_initial", skip_serializing_if="is_default_usb2_initial")]
    usb2_initial: u32,
    #[serde(default="default_usb2_max", skip_serializing_if="is_default_usb2_max")]
    usb2_max: u32,
    #[serde(default="default_usb2_grow_ms", skip_serializing_if="is_default_usb2_grow_ms")]
    usb2_grow_ms: u32,
    #[serde(default="default_usb2_shrink_ms", skip_serializing_if="is_default_usb2_shrink_ms")]
    usb2_shrink_ms: u32,
    #[serde(default="default_usb2_fill", skip_serializing_if="is_default_usb2_fill")]
    usb2_fill: u32,
    #[serde(default="default_usb2_gap_mib", skip_serializing_if="is_default_usb2_gap_mib")]
    usb2_gap_mib: u32,

    lanes: u8,
    ssd_lanes: u8,
    usb_reader: u8,
    usb_lanes: u8,
    adaptive: u8,
    #[serde(default="default_windows", skip_serializing_if="is_default_windows")]
    usb_batch_windows: u32,
    min: u32,
    initial: u32,
    max: u32,
    grow_ms: u32,
    shrink_ms: u32,
    fill: u8,
    gap_mib: u32,
}
fn default_lan_batch_mib()->u32 { 1 }
fn is_default_lan_batch_mib(n:&u32)->bool { *n==1 }
fn default_lan_batch_windows()->u32 { 1 }
fn is_default_lan_batch_windows(n:&u32)->bool { *n==1 }
fn default_usb2_reader()->u32 { 1 }
fn is_default_usb2_reader(n:&u32)->bool { *n==1 }
fn default_usb2_lanes()->u32 { 2 }
fn is_default_usb2_lanes(n:&u32)->bool { *n==2 }
fn default_usb2_batch_windows()->u32 { 8 }
fn is_default_usb2_batch_windows(n:&u32)->bool { *n==8 }
fn default_usb2_adaptive()->u32 { 1 }
fn is_default_usb2_adaptive(n:&u32)->bool { *n==1 }
fn default_usb2_min()->u32 { 1048576 }
fn is_default_usb2_min(n:&u32)->bool { *n==1048576 }
fn default_usb2_initial()->u32 { 2097152 }
fn is_default_usb2_initial(n:&u32)->bool { *n==2097152 }
fn default_usb2_max()->u32 { 8388608 }
fn is_default_usb2_max(n:&u32)->bool { *n==8388608 }
fn default_usb2_grow_ms()->u32 { 18 }
fn is_default_usb2_grow_ms(n:&u32)->bool { *n==18 }
fn default_usb2_shrink_ms()->u32 { 30 }
fn is_default_usb2_shrink_ms(n:&u32)->bool { *n==30 }
fn default_usb2_fill()->u32 { 75 }
fn is_default_usb2_fill(n:&u32)->bool { *n==75 }
fn default_usb2_gap_mib()->u32 { 32 }
fn is_default_usb2_gap_mib(n:&u32)->bool { *n==32 }
impl ReaderPolicy {
    // Existing policies stay readable. Check combinations only on explicit edits.
    fn check_budget(&self) -> io::Result<()> {
        let count = u32::from(self.lanes) + u32::from(self.usb_reader)*u32::from(self.usb_lanes)
            + self.usb2_reader*self.usb2_lanes;
        let err=|s: &'static str|io::Error::new(io::ErrorKind::InvalidInput,s);
        if count>10 {return Err(err("At most 10 enabled LAN and USB readers"));}
        if self.lan_batch_mib>self.lan_batch_windows {return Err(err("Increase LAN batch windows or lower LAN MiB"));}
        let first=if self.adaptive!=0 {self.max} else {self.initial};
        let second=if self.usb2_adaptive!=0 {self.usb2_max} else {self.usb2_initial};
        if self.usb_reader!=0 && first>self.usb_batch_windows<<20 {return Err(err("Increase USB 1 windows or lower USB 1 target"));}
        if self.usb2_reader!=0 && second>self.usb2_batch_windows<<20 {return Err(err("Increase USB 2 windows or lower USB 2 target"));}
        Ok(())
    }

    fn valid(&self) -> bool {
        [self.lanes,self.ssd_lanes,self.usb_lanes].iter().all(|n|(1..=4).contains(n))
            && self.usb_reader<=1 && self.adaptive<=1
            && matches!(self.lan_batch_mib,1|2|4) && matches!(self.lan_batch_windows,1|2|4|8|16|32)
            && self.usb2_reader<=1 && self.usb2_adaptive<=1 && (1..=4).contains(&self.usb2_lanes)
            && matches!(self.usb2_batch_windows,1|2|4|8|12|16|20|24|28|32)
            && [self.usb2_min,self.usb2_initial,self.usb2_max].iter().all(|n|
                matches!(*n,1048576|2097152|4194304|8388608|12582912|16777216|20971520|25165824|29360128|33554432))
            && self.usb2_min<=self.usb2_initial && self.usb2_initial<=self.usb2_max
            && self.usb2_grow_ms>=1 && self.usb2_grow_ms<self.usb2_shrink_ms && self.usb2_shrink_ms<=10000
            && (1..=100).contains(&self.usb2_fill) && self.usb2_gap_mib<=4096
            && [self.min,self.initial,self.max].iter().all(|n|
                matches!(*n,1048576|2097152|4194304|8388608|12582912|16777216|20971520|25165824|29360128|33554432))
            && matches!(self.usb_batch_windows,1|2|4|8|12|16|20|24|28|32)
            && self.min<=self.initial && self.initial<=self.max
            && self.grow_ms>=1 && self.grow_ms<self.shrink_ms && self.shrink_ms<=10000
            && (1..=100).contains(&self.fill) && self.gap_mib<=4096
    }
}
fn default_windows()->u32 {8}
fn is_default_windows(n:&u32)->bool {*n==8}
fn default_batch()->u8 {4}
fn default_sorted()->u8 {1}
impl Policy {
    fn valid(&self) -> bool {
        self.ssd <= 1 && self.ssd_update <= 1
            && matches!(self.ssd_batch_mib,1|2|4|8|16) && self.ssd_sorted<=1
            && 64 <= self.ssd_min_mib
            && self.ssd_min_mib <= self.ssd_mib
            && self.ssd_mib <= self.ssd_max_mib
            && self.ssd_max_mib <= 40960
            && self.reader.as_ref().is_none_or(ReaderPolicy::valid)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    revision: u32,
    settings: Policy,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    title_id: String,
    action: String,
    revision: Option<u32>,
    settings: Option<Policy>,
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Invalid SSD title settings")
}
fn valid_title(title: &str) -> bool {
    title == "default" || {
        let b = title.as_bytes();
        b.len() == 9 && b[..4].iter().all(u8::is_ascii_uppercase)
            && b[4..].iter().all(u8::is_ascii_digit) && !title.starts_with("NPXS")
    }
}
pub struct Store {
    path: PathBuf,
    lock: Mutex<()>,
}
impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self { path, lock: Mutex::new(()) }
    }
    fn read(&self) -> io::Result<BTreeMap<String, Record>> {
        let file = match File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE { return Err(invalid()); }
        let mut data: BTreeMap<String, Record> = serde_json::from_slice(&bytes)
            .map_err(io::Error::other)?;
        if data.len() > MAX_TITLES || data.iter().any(|(title, r)| {
            !valid_title(title) || r.revision == 0 || !r.settings.valid()
        }) { return Err(invalid()); }
        // Old policies are migrated in memory on read; future saves persist
        // the normalized values. Revision/ownership semantics are unchanged.
        for r in data.values_mut() { r.settings.ssd_update=0; }
        Ok(data)
    }
    pub fn exchange(&self, body: &[u8]) -> io::Result<Value> {
        if body.is_empty() || body.len() > MAX_REQUEST { return Err(invalid()); }
        let req: Request = serde_json::from_slice(body).map_err(|_| invalid())?;
        let raw: Value = serde_json::from_slice(body).map_err(|_| invalid())?;
        let reader_present = raw["settings"].as_object()
            .is_some_and(|s| s.contains_key("reader"));
        if !valid_title(&req.title_id) { return Err(invalid()); }
        match req.action.as_str() {
            "get" if req.revision.is_none() && req.settings.is_none() => {}
            "set" if req.revision.is_some() && req.settings.as_ref().is_some_and(Policy::valid) => {}
            _ => return Err(invalid()),
        }
        let _guard = self.lock.lock().map_err(|_| io::Error::other("SSD title settings lock poisoned"))?;
        let mut data = self.read()?;
        let revision = data.get(&req.title_id).map_or(0, |r| r.revision);
        let mut conflict = false;
        if req.action == "set" {
            if req.revision != Some(revision) {
                conflict = true;
            } else {
                if revision == 0 && data.len() >= MAX_TITLES { return Err(invalid()); }
                let revision = revision.checked_add(1).ok_or_else(invalid)?;
                let mut settings=req.settings.ok_or_else(invalid)?;
                if let Some(reader)=settings.reader.as_ref() { reader.check_budget()?; }
                settings.ssd_update=0;
                // Old SSD-only clients cannot erase a reader override.
                // An explicit JSON null from a new client removes it.
                if !reader_present {
                    settings.reader=data.get(&req.title_id)
                        .and_then(|r| r.settings.reader.clone());
                }
                data.insert(req.title_id.clone(), Record {revision,settings});
                let bytes = serde_json::to_vec(&data).map_err(io::Error::other)?;
                crate::persistent_learning::atomic_write(&self.path, &bytes)?;
            }
        }
        let record = data.get(&req.title_id);
        Ok(json!({
            "title_id": req.title_id,
            "revision": record.map_or(0, |r| r.revision),
            "settings": record.map(|r| &r.settings),
            "defaults": data.get("default").map(|r| &r.settings),
            "conflict": conflict,
            "reader_policy_supported": true,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_settings_shared_persistent_and_revision_checked() {
        let dir = std::env::temp_dir().join(format!("monkey-ssd-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        let s = std::sync::Arc::new(Store::new(path.clone()));
        let get = br#"{"action":"get","title_id":"PPSA12345"}"#;
        let mut set = json!({"title_id":"default","action":"set","revision":0,
            "settings":{"ssd":1,"ssd_update":1,"ssd_min_mib":20480,"ssd_mib":32768,"ssd_max_mib":40960}});
        assert_eq!(s.exchange(get).unwrap()["revision"], 0);
        assert_eq!(s.exchange(&serde_json::to_vec(&set).unwrap()).unwrap()["revision"], 1);
        assert_eq!(s.exchange(get).unwrap()["defaults"]["ssd_mib"], 32768);
        assert_eq!(s.exchange(get).unwrap()["defaults"]["ssd_update"],0);
        assert_eq!(s.exchange(get).unwrap()["defaults"]["ssd_batch_mib"],4);
        assert_eq!(s.exchange(get).unwrap()["defaults"]["ssd_sorted"],1);
        let (sender, _receiver) = crate::telemetry_queue::channel(8);
        let dispatcher = crate::control_dispatch::ControlDispatcher::new(sender)
            .with_ssd_settings(s.clone());
        let reply = dispatcher.execute(crate::protocol::Request {
            op: crate::protocol::OP_SSD_SETTINGS, id: 1, offset: 0, length: 0,
            payload: get.to_vec(),
        });
        assert_eq!(reply.status, crate::protocol::STATUS_OK);
        assert_eq!(serde_json::from_slice::<Value>(&reply.body).unwrap()["defaults"]["ssd_mib"], 32768);
        let malformed = dispatcher.execute(crate::protocol::Request {
            op: crate::protocol::OP_SSD_SETTINGS, id: 2, offset: 1, length: 0,
            payload: get.to_vec(),
        });
        assert_eq!(malformed.status, crate::protocol::STATUS_INVALID);
        assert_eq!(s.exchange(&serde_json::to_vec(&set).unwrap()).unwrap()["conflict"], true);
        set["title_id"] = json!("PPSA12345");
        set["settings"]["ssd_mib"] = json!(24576);
        set["settings"]["ssd_batch_mib"]=json!(16);
        set["settings"]["ssd_sorted"]=json!(0);
        assert_eq!(s.exchange(&serde_json::to_vec(&set).unwrap()).unwrap()["revision"], 1);
        let saved=Store::new(path).exchange(get).unwrap();
        assert_eq!(saved["settings"]["ssd_mib"],24576);
        assert_eq!(saved["settings"]["ssd_batch_mib"],16);
        assert_eq!(saved["settings"]["ssd_sorted"],0);
        assert_eq!(saved["settings"]["ssd_update"],0);
        set["settings"]["ssd_batch_mib"]=json!(3);
        assert!(s.exchange(&serde_json::to_vec(&set).unwrap()).is_err());
        set["settings"]["ssd_batch_mib"]=json!(4);
        set["settings"]["ssd_max_mib"] = json!(40961);
        assert!(s.exchange(&serde_json::to_vec(&set).unwrap()).is_err());
        assert!(s.exchange(br#"{"title_id":"../bad","action":"get"}"#).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn expanded_reader_policy_round_trip() {
        let v=json!({"lanes":4,"ssd_lanes":2,"usb_reader":1,"usb_lanes":4,
            "adaptive":1,"min":12582912,"initial":25165824,"max":33554432,
            "usb_batch_windows":32,"grow_ms":18,"shrink_ms":30,"fill":75,"gap_mib":32});
        let p:ReaderPolicy=serde_json::from_value(v.clone()).unwrap();
        assert!(p.valid());
        assert!(p.check_budget().is_ok());
        let mut copy=p.clone();
        copy.usb2_lanes=4;
        assert!(copy.check_budget().is_err());
        copy.usb2_reader=0;
        assert!(copy.check_budget().is_ok());
        copy.usb_batch_windows=24;
        assert!(copy.check_budget().is_err());
        copy.adaptive=0;
        assert!(copy.check_budget().is_ok());
        assert_eq!(serde_json::to_value(p).unwrap(),v);
        let mut bad=v;
        for n in [0,1,2,3,4,6,8,32,33] {
            let mut short=bad.clone();
            short["usb_batch_windows"]=json!(n);
            short["usb2_batch_windows"]=json!(n);
            assert_eq!(serde_json::from_value::<ReaderPolicy>(short).unwrap().valid(),matches!(n,1|2|4|8|32));
        }
        bad["usb_batch_windows"]=json!(30);
        assert!(!serde_json::from_value::<ReaderPolicy>(bad.clone()).unwrap().valid());
        bad["usb_batch_windows"]=json!(32);
        bad["max"]=json!(30<<20);
        assert!(!serde_json::from_value::<ReaderPolicy>(bad).unwrap().valid());
    }
    #[test]
    fn reader_policy_is_optional_validated_and_preserved_by_legacy_edits() {
        let dir = std::env::temp_dir().join(format!("monkey-reader-policy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        let s = Store::new(path.clone());
        let get=br#"{"action":"get","title_id":"PPSA12345"}"#;
        let reader=json!({"lanes":2,"ssd_lanes":2,"usb_reader":1,"usb_lanes":2,
            "adaptive":1,"min":1048576,"initial":2097152,"max":8388608,
            "grow_ms":18,"shrink_ms":30,"fill":75,"gap_mib":32});
        let mut set=json!({"title_id":"default","action":"set","revision":0,
            "settings":{"ssd":1,"ssd_min_mib":20480,"ssd_mib":32768,"ssd_max_mib":40960,
                "reader":reader.clone()}});
        assert_eq!(s.exchange(&serde_json::to_vec(&set).unwrap()).unwrap()["revision"],1);
        assert_eq!(Store::new(path.clone()).exchange(get).unwrap()["defaults"]["reader"],reader);
        set["revision"]=json!(1);
        set["settings"]["reader"]["usb_lanes"]=json!(5);
        assert!(s.exchange(&serde_json::to_vec(&set).unwrap()).is_err());
        set["settings"]["reader"]=reader.clone();
        set["settings"]["reader"]["grow_ms"]=json!(0);
        assert!(s.exchange(&serde_json::to_vec(&set).unwrap()).is_err());
        set["settings"].as_object_mut().unwrap().remove("reader");
        assert_eq!(s.exchange(&serde_json::to_vec(&set).unwrap()).unwrap()["revision"],2);
        assert_eq!(s.exchange(get).unwrap()["defaults"]["reader"],reader);
        set["title_id"]=json!("PPSA12345");
        set["revision"]=json!(0);
        assert_eq!(s.exchange(&serde_json::to_vec(&set).unwrap()).unwrap()["revision"],1);
        let inherited=s.exchange(get).unwrap();
        assert!(inherited["settings"]["reader"].is_null());
        assert_eq!(inherited["defaults"]["reader"],reader);
        set["title_id"]=json!("default");
        set["revision"]=json!(2);
        set["settings"]["reader"]=Value::Null;
        assert_eq!(s.exchange(&serde_json::to_vec(&set).unwrap()).unwrap()["revision"],3);
        assert!(s.exchange(get).unwrap()["defaults"]["reader"].is_null());
        std::fs::remove_dir_all(dir).unwrap();
    }

}
