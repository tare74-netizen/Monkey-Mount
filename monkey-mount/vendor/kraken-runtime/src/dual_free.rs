//! Persistent Dual reader settings. The staged file is `key=value` lines, the
//! format the network AMPR runtime parses (banana_network/dual_config.rs).
use serde_json::{json, Map, Value};
use std::{fs, io, path::Path};

const PATH: &str = "/data/MonkeyNetwork/dual-free.conf";

static GENERATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(crate) fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Acquire)
}
const SIZES: [u64; 10] = [1 << 20, 2 << 20, 4 << 20, 8 << 20, 12 << 20, 16 << 20, 20 << 20, 24 << 20, 28 << 20, 32 << 20];
/// key, default, lowest, highest
const KEYS: [(&str, u64, u64, u64); 40] = [
    ("free", 1, 0, 1),
    ("lan_batch_mib", 1, 1, 4),
    ("lan_batch_windows", 1, 1, 32),
    ("usb2_reader", 1, 0, 1),
    ("usb2_lanes", 2, 1, 4),
    ("usb2_batch_windows", 8, 1, 32),
    ("usb2_adaptive", 1, 0, 1),
    ("usb2_min", 1048576, 1048576, 33554432),
    ("usb2_initial", 2097152, 1048576, 33554432),
    ("usb2_max", 8388608, 1048576, 33554432),
    ("usb2_grow_ms", 18, 1, 10000),
    ("usb2_shrink_ms", 30, 2, 10000),
    ("usb2_fill", 75, 1, 100),
    ("usb2_gap_mib", 32, 0, 4096),

    ("lanes", 4, 1, 4),
    ("ssd_lanes", 4, 1, 4),
    ("usb_reader", 0, 0, 1),
    ("usb_lanes", 1, 1, 4),
    ("usb_batch_windows", 8, 1, 32),
    ("adaptive", 1, 0, 1),
    ("initial", 2 << 20, 1 << 20, 32 << 20),
    ("min", 1 << 20, 1 << 20, 32 << 20),
    ("max", 8 << 20, 1 << 20, 32 << 20),
    ("grow_ms", 18, 1, 10_000),
    ("shrink_ms", 30, 2, 10_000),
    ("fill", 75, 1, 100),
    ("gap_mib", 32, 0, 4096),
    ("free_windows", 12, 0, 32),
    ("decoded_cache_mib", 0, 0, 44),
    ("cpu_affinity", 0, 0, 2),
    ("thread_priority", 0, 0, 2),
    ("meter", 0, 0, 1),
    // Read metadata to Network Server 5: 0 off, 1 LEARN, 2 DEEP LEARN.
    ("telemetry", 0, 0, 2),
    // SSD assist and its configured capacity range.
    ("ssd", 0, 0, 1),
    // Legacy persisted value accepts 0/1 but is normalized to zero.
    ("ssd_update", 0, 0, 1),
    // Manager-only offline preparation settings; never staged into a runtime.
    ("ssd_batch_mib", 4, 1, 16),
    ("ssd_sorted", 1, 0, 1),
    ("ssd_mib", 32768, 64, 40960),
    ("ssd_min_mib", 20480, 64, 40960),
    ("ssd_max_mib", 40960, 64, 40960),
];

/// Every key, validated; a missing key takes its default.
pub(crate) fn render_mode(v: &Value, persistent: bool) -> Result<String, String> {
    let mut all = Map::new();
    for (key, default, low, high) in KEYS {
        let n = match &v[key] {
            Value::Null => match key {
                // Missing bounds in old settings mean fixed capacity.
                "ssd_min_mib" | "ssd_max_mib" if !v["ssd_mib"].is_null() => {
                    all.get("ssd_mib")
                        .and_then(Value::as_u64)
                        .unwrap_or(default)
                }
                _ => default,
            },
            x => x.as_u64().ok_or_else(|| format!("{key}: whole number required"))?,
        };
        if n < low || n > high {
            return Err(format!("{key}: allowed {low}-{high}"));
        }
        all.insert(key.to_owned(), json!(if key=="ssd_update" {0} else {n}));
    }
    let get = |k: &str| all[k].as_u64().unwrap_or(0);
    if !matches!(get("decoded_cache_mib"),0|24|32|36|40|44) { return Err("Invalid decoded cache target".into()); }
    if !matches!(get("free_windows"),0|12|16|24|32) { return Err("Invalid FREE window profile".into()); }
    if !matches!(get("ssd_batch_mib"),1|2|4|8|16) { return Err("Offline SSD batch: 1, 2, 4, 8 or 16 MiB".into()); }
    if !["initial", "min", "max"].iter().all(|k| SIZES.contains(&get(k))) {
        return Err("USB sizes: 1, 2, and 4–32 MiB in steps of 4".into());
    }
    if !matches!(get("usb_batch_windows"),1|2|4|8|12|16|20|24|28|32) { return Err("USB batch windows: 1, 2 or multiples of 4 up to 32".into()); }
    if !matches!(get("lan_batch_mib"),1|2|4) || !matches!(get("lan_batch_windows"),1|2|4|8|16|32) {
        return Err("Invalid LAN batch".into());
    }
    if !["usb2_min","usb2_initial","usb2_max"].iter().all(|k| SIZES.contains(&get(k)))
        || get("usb2_min")>get("usb2_initial") || get("usb2_initial")>get("usb2_max")
        || get("usb2_grow_ms")>=get("usb2_shrink_ms") || !matches!(get("usb2_batch_windows"),1|2|4|8|12|16|20|24|28|32) {
        return Err("Invalid USB 2 batch settings".into());
    }
    if get("min") > get("initial") || get("initial") > get("max") {
        return Err("USB sizes must satisfy min <= initial <= max".into());
    }
    if get("grow_ms") >= get("shrink_ms") {
        return Err("Grow limit must be below shrink limit".into());
    }
    if get("ssd_min_mib") > get("ssd_mib")
        || get("ssd_mib") > get("ssd_max_mib")
    {
        return Err("SSD capacity must satisfy minimum <= initial <= maximum".into());
    }

    // Older runtimes reject unknown keys. Fixed-capacity configurations
    // retain the legacy staged form, and disabled SSD sends no SSD keys.
    Ok(KEYS
        .iter()
        .filter(|(k, ..)| persistent || match *k {
            "free_windows" => get(k) != 12,
            "decoded_cache_mib" | "cpu_affinity" | "thread_priority" => get(k) != 0,
            "telemetry" | "ssd" => get(k) != 0,
            "ssd_mib" => get("ssd") != 0,
            "ssd_lanes" => get("ssd") != 0 && get(k) != 4,
            "usb_reader" => get(k) != 0,
            "usb_lanes" => get("usb_reader") != 0 && get(k) != 1,
            "usb_batch_windows" => get(k) != 8,
            "ssd_update" | "ssd_batch_mib" | "ssd_sorted" => false,
            "ssd_min_mib" | "ssd_max_mib" => {
                get("ssd") != 0
                    && get("ssd_min_mib") != get("ssd_max_mib")
            }
            _ => true,
        })
        .map(|(k, ..)| format!("{k}={}\n", get(k)))
        .collect())
}

fn render(v: &Value) -> Result<String, String> {
    render_mode(v, false)
}

fn persistent_text() -> String {
    fs::read_to_string(PATH)
        .ok()
        .and_then(|t| render_mode(&values(&t), true).ok())
        .unwrap_or_else(|| {
            render_mode(&json!({}), true).unwrap_or_default()
        })
}

fn values(text: &str) -> Value {
    Value::Object(
        text.lines()
            .filter_map(|l| l.split_once('='))
            .filter_map(|(k, v)| Some((k.to_owned(), json!(v.parse::<u64>().ok()?))))
            .collect(),
    )
}

/// The saved file, or the defaults when it is missing or invalid.
pub(crate) fn saved_text() -> String {
    fs::read_to_string(PATH)
        .ok()
        .and_then(|t| render(&values(&t)).ok())
        .unwrap_or_else(|| render(&json!({})).unwrap_or_default())
}

pub(crate) fn get() -> io::Result<Value> {
    Ok(values(&persistent_text()))
}

const SSD_FIELDS: [&str; 7] = [
    "ssd", "ssd_update", "ssd_min_mib", "ssd_mib", "ssd_max_mib",
    "ssd_batch_mib", "ssd_sorted"
];

const READER_FIELDS: [&str; 26] = [
    "lanes","ssd_lanes","usb_reader","usb_lanes","usb_batch_windows","adaptive","min","initial","max",
    "grow_ms","shrink_ms","fill","gap_mib",
    "lan_batch_mib","lan_batch_windows","usb2_reader","usb2_lanes","usb2_batch_windows","usb2_adaptive","usb2_min","usb2_initial","usb2_max","usb2_grow_ms","usb2_shrink_ms","usb2_fill","usb2_gap_mib"
];

fn effective_settings(response: &Value) -> io::Result<Value> {
    merge_server_policy(get()?, response)
}

fn merge_server_policy(mut local: Value, response: &Value) -> io::Result<Value> {
    let selected = if response["settings"].is_null() { &response["defaults"] }
        else { &response["settings"] };
    if !selected.is_null() {
        for key in SSD_FIELDS {
            // Older servers omit the new offline-only tunables.
            if matches!(key,"ssd_batch_mib"|"ssd_sorted") && selected[key].is_null() { continue; }
            if !selected[key].is_u64() {
                return Err(io::Error::other("Incomplete SSD title policy"));
            }
            local[key] = selected[key].clone();
        }
    }
    // A title-level SSD-only policy does not mask the server's default
    // reader policy. If neither exists, retain the saved local defaults.
    let reader = if response["settings"]["reader"].is_null() {
        &response["defaults"]["reader"]
    } else {
        &response["settings"]["reader"]
    };
    if !reader.is_null() {
        for key in READER_FIELDS {
            if key=="usb_batch_windows" && reader[key].is_null() { local[key]=json!(8); continue; }
            if reader[key].is_null() && matches!(key,"lan_batch_mib"|"lan_batch_windows"|"usb2_reader"|"usb2_lanes"|"usb2_batch_windows"|"usb2_adaptive"|"usb2_min"|"usb2_initial"|"usb2_max"|"usb2_grow_ms"|"usb2_shrink_ms"|"usb2_fill"|"usb2_gap_mib") {
                let default=KEYS.iter().find(|(k, ..)|*k==key).unwrap().1; local[key]=json!(default); continue;
            }
            if !reader[key].is_u64() {
                return Err(io::Error::other("Incomplete server reader policy"));
            }
            local[key] = reader[key].clone();
        }
    }
    Ok(values(&render_mode(&local,true).map_err(io::Error::other)?))
}

/// Idle Manager snapshots the server's title policy at the start of each
/// preparation slice. Local values are fallback only; no Home restage is
/// needed to change these two Manager-only settings.
pub(crate) fn offline_options_for_title(endpoint:std::net::SocketAddrV4,title:&str)
    ->io::Result<crate::ssd_control::OfflineOptions> {
    let v=match crate::ssd_control::settings_exchange(endpoint,&json!({"title_id":title,"action":"get"})) {
        Ok(response)=>effective_settings(&response)?,
        Err(_)=>get()?,
    };
    let batch_mib=v["ssd_batch_mib"].as_u64().and_then(|n|u32::try_from(n).ok())
        .filter(|n|matches!(*n,1|2|4|8|16)).ok_or_else(||io::Error::other("Invalid saved offline batch"))?;
    let sorted=v["ssd_sorted"].as_u64().filter(|n|*n<=1)
        .ok_or_else(||io::Error::other("Invalid saved offline read order"))?==1;
    Ok(crate::ssd_control::OfflineOptions{batch_mib,sorted})
}

pub(crate) fn saved_text_for_title(endpoint: std::net::SocketAddrV4, title: &str) -> String {
    let request = json!({"title_id":title,"action":"get"});
    crate::ssd_control::settings_exchange(endpoint, &request)
        .and_then(|v| effective_settings(&v))
        .and_then(|v| render(&v).map_err(io::Error::other))
        .unwrap_or_else(|_| saved_text())
}

/// For a refresh explicitly requested for a saved server policy, failure
/// must not silently stage a different local fallback policy.
pub(crate) fn strict_saved_text_for_title(endpoint: std::net::SocketAddrV4, title: &str) -> io::Result<String> {
    let response = crate::ssd_control::settings_exchange(endpoint, &json!({"title_id":title,"action":"get"}))?;
    if response["title_id"].as_str() != Some(title)
        || (response["settings"].is_null() && response["defaults"].is_null()) {
        return Err(io::Error::other("Saved server SSD policy unavailable; refresh not applied"));
    }
    render(&effective_settings(&response)?).map_err(io::Error::other)
}

/// Two-way editing via the configured private CONTROL endpoint. The server
/// owns revisions and persistence; existing local preferences are fallback only.
pub(crate) fn title_settings(body: &[u8]) -> io::Result<Value> {
    if body.len() > 2048 { return Err(io::Error::other("SSD settings too large")); }
    let request: Value = serde_json::from_slice(body).map_err(io::Error::other)?;
    let cfg = crate::network::load()?;
    if cfg["enabled"] != true { return Err(io::Error::other("Network is disabled")); }
    let endpoint = crate::network::runtime_endpoint(&json!({
        "host": cfg["host"], "port": cfg["port"],
        "options": {"timeout_sec": cfg["timeout_sec"]}
    }))?;
    let mut response = crate::ssd_control::settings_exchange(endpoint, &request)?;
    let effective = effective_settings(&response)?;
    let mut values = Map::new();
    for key in SSD_FIELDS { values.insert(key.to_owned(), effective[key].clone()); }
    let mut reader = Map::new();
    for key in READER_FIELDS { reader.insert(key.to_owned(), effective[key].clone()); }
    values.insert("reader".to_owned(), Value::Object(reader));
    response["effective"] = Value::Object(values);
    Ok(response)
}

/// Runtime tuning uses the existing peer-scoped CONTROL connection.
/// HTTP management remains loopback-only on the server.
pub(crate) fn engine_settings(body:Option<&[u8]>) -> io::Result<Value> {
    let request=match body {
        Some(data) if data.len() <= 4096 => Some(serde_json::from_slice::<Value>(data).map_err(io::Error::other)?),
        Some(_) => return Err(io::Error::other("Engine settings too large")),
        None => None,
    };
    let cfg=crate::network::load()?;
    if cfg["enabled"] != true { return Err(io::Error::other("Network is disabled")); }
    let endpoint=crate::network::runtime_endpoint(&json!({
        "host":cfg["host"], "port":cfg["port"], "options":{"timeout_sec":cfg["timeout_sec"]}
    }))?;
    crate::ssd_control::engine_exchange(endpoint,request.as_ref())
}

fn merge_settings(
    mut merged: Value,
    fields: &Map<String, Value>,
) -> Value {
    // A legacy caller changing only a fixed SSD capacity retains
    // fixed-capacity behavior at the new value.
    if fields.contains_key("ssd_mib")
        && !fields.contains_key("ssd_min_mib")
        && !fields.contains_key("ssd_max_mib")
        && merged["ssd_min_mib"] == merged["ssd_mib"]
        && merged["ssd_max_mib"] == merged["ssd_mib"]
    {
        merged["ssd_min_mib"] = Value::Null;
        merged["ssd_max_mib"] = Value::Null;
    }

    for (key, value) in fields {
        merged[key.as_str()] = value.clone();
    }

    merged
}

pub(crate) fn set(body: &[u8]) -> io::Result<Value> {
    let incoming: Value =
        serde_json::from_slice(body).map_err(io::Error::other)?;

    let fields = incoming.as_object().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput,
                       "Settings must be an object")
    })?;

    let merged = merge_settings(values(&persistent_text()), fields);

    let text =
        render_mode(&merged, true).map_err(io::Error::other)?;
    if fields.keys().any(|key| READER_FIELDS.contains(&key.as_str())) {
        let v=values(&text);
        let n=|key:&str|v[key].as_u64().unwrap_or(0);
        if n("lanes")+n("usb_reader")*n("usb_lanes")+n("usb2_reader")*n("usb2_lanes")>10 {
            return Err(io::Error::other("At most 10 enabled readers"));
        }
        if n("lan_batch_mib")>n("lan_batch_windows"){return Err(io::Error::other("Increase LAN windows"));}
        for (on,a,i,m,w) in [("usb_reader","adaptive","initial","max","usb_batch_windows"),
                             ("usb2_reader","usb2_adaptive","usb2_initial","usb2_max","usb2_batch_windows")] {
            if n(on)!=0 && n(if n(a)!=0 {m}else{i})>n(w)<<20 {
                return Err(io::Error::other(format!("Increase {w} or lower the target")));
            }
        }
    }
    if let Some(parent) = Path::new(PATH).parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = format!("{PATH}.tmp");
    fs::write(&tmp, &text)?;
    fs::rename(&tmp, PATH)?;

    // Cancel ongoing idle preparation if the user saves new
    // storage settings. Never alter its negotiated bounds in place.
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);

    get()
}

#[cfg(test)]
mod persistence_tests {
    use super::*;

    #[test]
    fn server_reader_policy_overrides_local_and_inherits_independently_of_ssd() {
        let local=values(&render_mode(&json!({"usb_reader":0,"lanes":4}),true).unwrap());
        let mut response=json!({
            "settings":{"ssd":1,"ssd_update":0,"ssd_min_mib":20480,"ssd_mib":32768,"ssd_max_mib":40960},
            "defaults":{"reader":{"lanes":2,"ssd_lanes":2,"usb_reader":1,"usb_lanes":2,
                "adaptive":1,"min":1048576,"initial":2097152,"max":8388608,
                "grow_ms":18,"shrink_ms":30,"fill":75,"gap_mib":32}}
        });
        let effective=merge_server_policy(local.clone(),&response).unwrap();
        assert_eq!(effective["usb_reader"],1);
        assert_eq!(effective["usb_lanes"],2);
        assert_eq!(effective["lanes"],2);
        assert!(render(&effective).unwrap().contains("usb_reader=1\n"));
        assert_eq!(effective["ssd_update"],0);
        response["settings"]["reader"]=response["defaults"]["reader"].clone();
        response["settings"]["reader"]["usb_reader"]=json!(0);
        assert_eq!(merge_server_policy(local.clone(),&response).unwrap()["usb_reader"],0);
        response["settings"]["reader"]["grow_ms"]=json!(0);
        assert!(merge_server_policy(local.clone(),&response).is_err());
        response["settings"]["reader"]=Value::Null;
        response["defaults"]["reader"]=Value::Null;
        assert_eq!(merge_server_policy(local,&response).unwrap()["usb_reader"],0);
    }

    #[test]
    fn reader_limits_default_and_validation() {
        let defaults = values(
            &render_mode(&json!({}), true).unwrap()
        );

        assert_eq!(defaults["lanes"], json!(4));
        assert_eq!(defaults["ssd_lanes"], json!(4));
        assert_eq!(defaults["usb_reader"], json!(0));
        assert_eq!(defaults["usb_lanes"],json!(1));
        assert!(render(&json!({"usb_reader":1,"usb_lanes":4})).unwrap().contains("usb_lanes=4\n"));
        assert!(render(&json!({"usb_lanes":5})).is_err());
        assert!(!render(&json!({})).unwrap().contains("usb_reader="));
        assert!(render(&json!({"usb_reader":1})).unwrap().contains("usb_reader=1\n"));
        assert!(render(&json!({"usb_reader":2})).is_err());

        for lan in 1..=4 {
            for ssd in 1..=4 {
                let v = json!({
                    "ssd": 1,
                    "lanes": lan,
                    "ssd_lanes": ssd
                });

                let stored = render_mode(&v, true).unwrap();
                let parsed = values(&stored);

                assert_eq!(parsed["lanes"], json!(lan));
                assert_eq!(parsed["ssd_lanes"], json!(ssd));

                let staged = render(&v).unwrap();
                assert!(staged.len() < 2048);

                if ssd != 4 {
                    assert!(staged.contains(
                        &format!("ssd_lanes={ssd}\n")
                    ));
                }
            }
        }

        for key in ["lanes", "ssd_lanes"] {
            for bad in [json!(0), json!(5), json!(-1),
                        json!(1.5), json!("2")] {
                let mut v = json!({});
                v[key] = bad;
                assert!(render_mode(&v, true).is_err());
            }
        }
    }


    #[test]
    fn new_capacity_defaults_and_legacy_fixed_capacity() {
        let v = values(&render_mode(&json!({}), true).unwrap());
        assert_eq!(v["ssd_min_mib"], json!(20480));
        assert_eq!(v["ssd_mib"], json!(32768));
        assert_eq!(v["ssd_max_mib"], json!(40960));
        let old = values(&render_mode(&json!({"ssd_mib":1024}), true).unwrap());
        assert_eq!(old["ssd_min_mib"], json!(1024));
        assert_eq!(old["ssd_max_mib"], json!(1024));
    }

    #[test]
    fn disabled_ssd_preserves_capacity() {
        let v = json!({
            "ssd": 0,
            "ssd_mib": 8192,
            "telemetry": 0
        });

        let stored = render_mode(&v, true).unwrap();
        assert!(stored.contains("ssd=0\n"));
        assert!(stored.contains("ssd_mib=8192\n"));
        assert!(stored.contains("telemetry=0\n"));

        let staged = render(&values(&stored)).unwrap();
        assert!(!staged.contains("ssd_mib="));
        assert!(!staged.contains("ssd="));
        assert!(!staged.contains("telemetry="));
    }

    #[test]
    fn legacy_fixed_capacity_migrates_without_new_staged_keys() {
        let v = json!({"ssd": 1, "ssd_mib": 4096});

        let stored = render_mode(&v, true).unwrap();
        assert!(stored.contains("ssd_min_mib=4096\n"));
        assert!(stored.contains("ssd_max_mib=4096\n"));

        let staged = render(&values(&stored)).unwrap();
        assert!(!staged.contains("ssd_min_mib="));
        assert!(!staged.contains("ssd_max_mib="));
        assert!(staged.contains("ssd_mib=4096\n"));
    }

    #[test]
    fn dynamic_bounds_are_persisted_and_staged() {
        let v = json!({
            "ssd": 1,
            "ssd_min_mib": 512,
            "ssd_mib": 2048,
            "ssd_max_mib": 8192
        });

        let stored = render_mode(&v, true).unwrap();
        let staged = render(&values(&stored)).unwrap();

        assert!(staged.contains("ssd_min_mib=512\n"));
        assert!(staged.contains("ssd_mib=2048\n"));
        assert!(staged.contains("ssd_max_mib=8192\n"));

        // The runtime reads the staged settings into a 2048 byte buffer.
        assert!(staged.len() < 2048);

        let mut disabled = v.clone();
        disabled["ssd"] = json!(0);
        let stored = render_mode(&disabled, true).unwrap();
        let staged = render(&values(&stored)).unwrap();

        assert!(stored.contains("ssd_max_mib=8192\n"));
        assert!(!staged.contains("ssd_min_mib="));
        assert!(!staged.contains("ssd_max_mib="));
    }

    #[test]
    fn invalid_capacity_order_is_rejected() {
        assert!(render_mode(&json!({
            "ssd_mib": 1024,
            "ssd_min_mib": 2048,
            "ssd_max_mib": 4096
        }), true).is_err());

        assert!(render_mode(&json!({
            "ssd_mib": 4096,
            "ssd_max_mib": 2048
        }), true).is_err());
    }

    #[test]
    fn legacy_updates_preserve_fixed_capacity() {
        let previous = values(&render_mode(&json!({
            "ssd": 1,
            "ssd_mib": 1024
        }), true).unwrap());

        let update = json!({"ssd_mib": 4096});
        let merged = merge_settings(previous, update.as_object().unwrap());
        let next = values(&render_mode(&merged, true).unwrap());

        assert_eq!(next["ssd_min_mib"], json!(4096));
        assert_eq!(next["ssd_mib"], json!(4096));
        assert_eq!(next["ssd_max_mib"], json!(4096));
    }

    #[test]
    fn legacy_updates_keep_existing_dynamic_bounds() {
        let previous = values(&render_mode(&json!({
            "ssd": 1,
            "ssd_min_mib": 512,
            "ssd_mib": 2048,
            "ssd_max_mib": 8192
        }), true).unwrap());

        let update = json!({"ssd_mib": 4096});
        let merged = merge_settings(previous, update.as_object().unwrap());
        let next = values(&render_mode(&merged, true).unwrap());

        assert_eq!(next["ssd_min_mib"], json!(512));
        assert_eq!(next["ssd_mib"], json!(4096));
        assert_eq!(next["ssd_max_mib"], json!(8192));
    }


    #[test]
    fn offline_tunables_are_persistent_but_not_staged() {
        let v=json!({"ssd":1,"ssd_batch_mib":16,"ssd_sorted":0,"ssd_update":1});
        let saved=values(&render_mode(&v,true).unwrap());
        assert_eq!(saved["ssd_batch_mib"],16);
        assert_eq!(saved["ssd_sorted"],0);
        assert_eq!(saved["ssd_update"],0);
        let staged=render(&saved).unwrap();
        assert!(!staged.contains("ssd_batch_mib="));
        assert!(!staged.contains("ssd_sorted="));
        assert!(!staged.contains("ssd_update="));
        assert!(render_mode(&json!({"ssd_batch_mib":3}),true).is_err());
        assert!(render_mode(&json!({"ssd_sorted":2}),true).is_err());
    }

    #[test]
    fn legacy_settings_default_to_outside_game() {
        let v = json!({"ssd": 1, "ssd_mib": 1024});

        let persistent = render_mode(&v, true).unwrap();
        assert_eq!(values(&persistent)["ssd_update"], json!(0));

        let staged = render(&v).unwrap();
        assert!(!staged.contains("ssd_update="));
    }

    #[test]
    fn old_live_update_preference_is_normalized_to_offline() {
        let outside = json!({"ssd": 1, "ssd_update": 0});
        let during = json!({"ssd": 1, "ssd_update": 1});

        assert!(!render(&outside).unwrap().contains("ssd_update="));

        assert!(!render(&during).unwrap().contains("ssd_update="));
        assert_eq!(values(&render_mode(&during,true).unwrap())["ssd_update"],json!(0));

        for bad in [json!(2), json!(-1), json!(1.5), json!(true), json!("1")] {
            assert!(render_mode(&json!({
                "ssd": 1,
                "ssd_update": bad
            }), true).is_err());
        }
    }

    #[test]
    fn disabled_ssd_cannot_reenable_live_update() {
        let disabled = json!({"ssd": 0, "ssd_update": 1});

        let stored = render_mode(&disabled, true).unwrap();
        assert!(stored.contains("ssd_update=0\n"));

        let staged = render(&values(&stored)).unwrap();
        assert!(!staged.contains("ssd_update="));
        assert!(!staged.contains("ssd="));

        let enable = json!({"ssd": 1});
        let merged = merge_settings(
            values(&stored),
            enable.as_object().unwrap(),
        );

        assert!(!render(&merged).unwrap().contains("ssd_update="));
    }

    #[test]
    fn changing_learning_cannot_enable_live_map_update() {
        let stored = render_mode(&json!({
            "ssd": 1,
            "ssd_update": 1,
            "telemetry": 2
        }), true).unwrap();

        let update = json!({"telemetry": 0});

        let merged = merge_settings(
            values(&stored),
            update.as_object().unwrap(),
        );

        let staged = render(&merged).unwrap();

        assert!(!staged.contains("ssd_update="));
        assert!(!staged.contains("telemetry="));
    }

    #[test]
    fn switching_back_to_outside_game_clears_live_permission() {
        let stored = render_mode(&json!({
            "ssd": 1,
            "ssd_update": 1
        }), true).unwrap();

        let update = json!({"ssd_update": 0});

        let merged = merge_settings(
            values(&stored),
            update.as_object().unwrap(),
        );

        assert!(!render(&merged).unwrap().contains("ssd_update="));

        assert!(render_mode(&merged, true).unwrap()
            .contains("ssd_update=0\n"));
    }

    #[test]
    fn free_window_profiles_stage() {
        for n in [0,24,32,36,40,44] {
            let v=values(&render_mode(&json!({"decoded_cache_mib":n}),true).unwrap());
            assert_eq!(v["decoded_cache_mib"],n);
        }
        assert!(render(&json!({"decoded_cache_mib":28})).is_err());
        assert!(!render(&json!({})).unwrap().contains("free_windows="));
        for n in [0,16,24,32] {
            let v=values(&render(&json!({"free_windows":n})).unwrap());
            assert_eq!(v["free_windows"],n);
        }
        assert!(render(&json!({"free_windows":20})).is_err());
    }
    #[test]
    fn largest_staged_configuration_fits_runtime_buffer() {
        let v = json!({
            "free": 1,
            "lanes": 4,
            "adaptive": 1,
            "initial": 33554432,
            "min": 33554432,
            "max": 33554432,
            "usb_batch_windows":32,
            "ssd_lanes": 3,
            "usb_reader": 1,
            "usb_lanes": 4,
            "grow_ms": 9999,
            "shrink_ms": 10000,
            "fill": 100,
            "gap_mib": 4096,
            "meter": 1,
            "telemetry": 2,
            "ssd": 1,
            "ssd_update": 1,
            "ssd_min_mib": 40958,
            "ssd_mib": 40959,
            "ssd_max_mib": 40960
        });

        let staged = render(&v).unwrap();

        assert!(staged.len() < 2048, "length={}", staged.len());
        assert!(!staged.contains("ssd_update="));
    }

    #[test]
    fn enabled_settings_reach_runtime() {
        let v = json!({
            "ssd": 1,
            "ssd_mib": 8192,
            "telemetry": 2
        });

        let staged = render(&v).unwrap();
        assert!(staged.contains("ssd=1\n"));
        assert!(staged.contains("ssd_mib=8192\n"));
        assert!(staged.contains("telemetry=2\n"));
    }
}
