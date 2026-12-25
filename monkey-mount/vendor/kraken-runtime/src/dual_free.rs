//! Persistent Dual reader settings. The staged file is `key=value` lines, the
//! format the network AMPR runtime parses (banana_network/dual_config.rs).
use serde_json::{json, Map, Value};
use std::{fs, io, path::Path};

const PATH: &str = "/data/MonkeyNetwork/dual-free.conf";
const SIZES: [u64; 4] = [1 << 20, 2 << 20, 4 << 20, 8 << 20];
/// key, default, lowest, highest
const KEYS: [(&str, u64, u64, u64); 14] = [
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
    // SSD assist and its size limit.
    ("ssd", 0, 0, 1),
    ("ssd_mib", 1024, 64, 16384),
];

/// Every key, validated; a missing key takes its default.
pub(crate) fn render(v: &Value) -> Result<String, String> {
    let mut all = Map::new();
    for (key, default, low, high) in KEYS {
        let n = match &v[key] {
            Value::Null => default,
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
    // Older runtimes reject unknown keys, so an unused one is left out.
    Ok(KEYS
        .iter()
        .filter(|(k, ..)| match *k {
            "telemetry" | "ssd" => get(k) != 0,
            "ssd_mib" => get("ssd") != 0,
            _ => true,
        })
        .map(|(k, ..)| format!("{k}={}\n", get(k)))
        .collect())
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
    Ok(values(&saved_text()))
}

pub(crate) fn set(body: &[u8]) -> io::Result<Value> {
    let v: Value = serde_json::from_slice(body).map_err(io::Error::other)?;
    let text = render(&v).map_err(io::Error::other)?;
    if let Some(parent) = Path::new(PATH).parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = format!("{PATH}.tmp");
    fs::write(&tmp, &text)?;
    fs::rename(&tmp, PATH)?;
    get()
}
