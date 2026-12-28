// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared, persistent SSD title preferences. CONTROL and loopback management
//! use the same revision-checked store. No access from the DATA read path.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs::File, io::{self, Read}, path::PathBuf, sync::Mutex};

const MAX_TITLES: usize = 4096;
const MAX_FILE: u64 = 2 * 1024 * 1024;
pub const MAX_REQUEST: usize = 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    ssd: u8,
    ssd_update: u8,
    ssd_min_mib: u32,
    ssd_mib: u32,
    ssd_max_mib: u32,
}
impl Policy {
    fn valid(&self) -> bool {
        self.ssd <= 1 && self.ssd_update <= 1
            && 64 <= self.ssd_min_mib
            && self.ssd_min_mib <= self.ssd_mib
            && self.ssd_mib <= self.ssd_max_mib
            && self.ssd_max_mib <= 40960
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
        let data: BTreeMap<String, Record> = serde_json::from_slice(&bytes)
            .map_err(io::Error::other)?;
        if data.len() > MAX_TITLES || data.iter().any(|(title, r)| {
            !valid_title(title) || r.revision == 0 || !r.settings.valid()
        }) { return Err(invalid()); }
        Ok(data)
    }
    pub fn exchange(&self, body: &[u8]) -> io::Result<Value> {
        if body.is_empty() || body.len() > MAX_REQUEST { return Err(invalid()); }
        let req: Request = serde_json::from_slice(body).map_err(|_| invalid())?;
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
                data.insert(req.title_id.clone(), Record {
                    revision,
                    settings: req.settings.ok_or_else(invalid)?,
                });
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
        assert_eq!(s.exchange(&serde_json::to_vec(&set).unwrap()).unwrap()["revision"], 1);
        assert_eq!(Store::new(path).exchange(get).unwrap()["settings"]["ssd_mib"], 24576);
        set["settings"]["ssd_max_mib"] = json!(40961);
        assert!(s.exchange(&serde_json::to_vec(&set).unwrap()).is_err());
        assert!(s.exchange(br#"{"title_id":"../bad","action":"get"}"#).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
