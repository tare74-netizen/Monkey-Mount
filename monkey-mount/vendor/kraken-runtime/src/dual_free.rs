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
const SIZES: [u64; 4] = [1 << 20, 2 << 20, 4 << 20, 8 << 20];
/// key, default, lowest, highest
const KEYS: [(&str, u64, u64, u64); 18] = [
    ("free", 1, 0, 1),
    ("lanes", 4, 1, 4),
    ("ssd_lanes", 4, 1, 4),
    ("adaptive", 1, 0, 1),
    ("initial", 2 << 20, 1 << 20, 8 << 20),
    ("min", 1 << 20, 1 << 20, 8 << 20),
    ("max", 8 << 20, 1 << 20, 8 << 20),
    ("grow_ms", 18, 1, 10_000),
    ("shrink_ms", 30, 2, 10_000),
    ("fill", 75, 1, 100),
    ("gap_mib", 32, 0, 4096),
    ("meter", 0, 0, 1),
    // Read metadata to Network Server 5: 0 off, 1 LEARN, 2 DEEP LEARN.
    ("telemetry", 0, 0, 2),
    // SSD assist and its configured capacity range.
    ("ssd", 0, 0, 1),
    // 0: outside game only; 1: also permit game-time map updates.
    ("ssd_update", 0, 0, 1),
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
        all.insert(key.to_owned(), json!(n));
    }
    let get = |k: &str| all[k].as_u64().unwrap_or(0);
    if !["initial", "min", "max"].iter().all(|k| SIZES.contains(&get(k))) {
        return Err("USB sizes: 1, 2, 4 or 8 MiB".into());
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
            "telemetry" | "ssd" => get(k) != 0,
            "ssd_mib" => get("ssd") != 0,
            "ssd_lanes" => get("ssd") != 0 && get(k) != 4,
            // Persistent settings retain the preference when SSD is off.
            // Legacy/default staged configurations omit the new key.
            "ssd_update" => {
                get("ssd") != 0 && get(k) == 1
            }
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

const SSD_FIELDS: [&str; 5] = [
    "ssd", "ssd_update", "ssd_min_mib", "ssd_mib", "ssd_max_mib"
];

fn effective_settings(response: &Value) -> io::Result<Value> {
    let mut local = get()?;
    let selected = if response["settings"].is_null() { &response["defaults"] }
        else { &response["settings"] };
    if !selected.is_null() {
        for key in SSD_FIELDS {
            if !selected[key].is_u64() {
                return Err(io::Error::other("Incomplete SSD title policy"));
            }
            local[key] = selected[key].clone();
        }
    }
    render_mode(&local, true).map_err(io::Error::other)?;
    Ok(local)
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
    if body.len() > 1024 { return Err(io::Error::other("SSD settings too large")); }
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
    response["effective"] = Value::Object(values);
    Ok(response)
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
    fn reader_limits_default_and_validation() {
        let defaults = values(
            &render_mode(&json!({}), true).unwrap()
        );

        assert_eq!(defaults["lanes"], json!(4));
        assert_eq!(defaults["ssd_lanes"], json!(4));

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
                assert!(staged.len() < 256);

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

        // The runtime reads the staged settings into a 256 byte buffer.
        assert!(staged.len() < 256);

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
    fn legacy_settings_default_to_outside_game() {
        let v = json!({"ssd": 1, "ssd_mib": 1024});

        let persistent = render_mode(&v, true).unwrap();
        assert_eq!(values(&persistent)["ssd_update"], json!(0));

        let staged = render(&v).unwrap();
        assert!(!staged.contains("ssd_update="));
    }

    #[test]
    fn game_time_update_requires_explicit_opt_in() {
        let outside = json!({"ssd": 1, "ssd_update": 0});
        let during = json!({"ssd": 1, "ssd_update": 1});

        assert!(!render(&outside).unwrap().contains("ssd_update="));

        assert!(render(&during).unwrap().contains("ssd_update=1\n"));

        for bad in [json!(2), json!(-1), json!(1.5), json!(true), json!("1")] {
            assert!(render_mode(&json!({
                "ssd": 1,
                "ssd_update": bad
            }), true).is_err());
        }
    }

    #[test]
    fn disabled_ssd_preserves_update_preference() {
        let disabled = json!({"ssd": 0, "ssd_update": 1});

        let stored = render_mode(&disabled, true).unwrap();
        assert!(stored.contains("ssd_update=1\n"));

        let staged = render(&values(&stored)).unwrap();
        assert!(!staged.contains("ssd_update="));
        assert!(!staged.contains("ssd="));

        let enable = json!({"ssd": 1});
        let merged = merge_settings(
            values(&stored),
            enable.as_object().unwrap(),
        );

        assert!(render(&merged).unwrap().contains("ssd_update=1\n"));
    }

    #[test]
    fn changing_learning_does_not_change_map_update_mode() {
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

        assert!(staged.contains("ssd_update=1\n"));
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
    fn largest_staged_configuration_fits_runtime_buffer() {
        let v = json!({
            "free": 1,
            "lanes": 4,
            "adaptive": 1,
            "initial": 8388608,
            "min": 8388608,
            "max": 8388608,
            "ssd_lanes": 3,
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

        assert!(staged.len() < 256, "length={}", staged.len());
        assert!(staged.contains("ssd_update=1\n"));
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
