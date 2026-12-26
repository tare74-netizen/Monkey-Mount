//! Persistent Dual reader settings. The staged file is `key=value` lines, the
//! format the network AMPR runtime parses (banana_network/dual_config.rs).
use serde_json::{json, Map, Value};
use std::{fs, io, path::Path};

const PATH: &str = "/data/MonkeyNetwork/dual-free.conf";
const SIZES: [u64; 4] = [1 << 20, 2 << 20, 4 << 20, 8 << 20];
/// key, default, lowest, highest
const KEYS: [(&str, u64, u64, u64); 16] = [
    ("free", 1, 0, 1),
    ("lanes", 4, 1, 4),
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
    ("ssd_mib", 1024, 64, 16384),
    ("ssd_min_mib", 1024, 64, 16384),
    ("ssd_max_mib", 1024, 64, 16384),
];

/// Every key, validated; a missing key takes its default.
pub(crate) fn render_mode(v: &Value, persistent: bool) -> Result<String, String> {
    let mut all = Map::new();
    for (key, default, low, high) in KEYS {
        let n = match &v[key] {
            Value::Null => match key {
                // Missing bounds in old settings mean fixed capacity.
                "ssd_min_mib" | "ssd_max_mib" => {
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
    get()
}

#[cfg(test)]
mod persistence_tests {
    use super::*;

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
