use crate::policy::{Settings, Mode};
use serde_json::Value;
use std::{io, fs, path::Path};

const GIB: u64 = 1024 * 1024 * 1024;

fn invalid(key: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Invalid mirror setting: {key}")
    )
}

fn selected<'a>(
    global: &'a Value,
    game: &'a Value,
    key: &str,
) -> Option<&'a Value> {
    game.get(key).or_else(|| global.get(key))
}

fn number(
    value: Option<&Value>,
    default: u64,
    key: &str,
) -> io::Result<u64> {
    match value {
        None => Ok(default),
        Some(v) => v.as_u64()
            .or_else(|| v.as_str()?.parse().ok())
            .ok_or_else(|| invalid(key)),
    }
}

pub fn from_profiles(
    global: &Value,
    game: &Value,
) -> io::Result<Settings> {
    if !global.is_object() || !game.is_object() {
        return Err(invalid("profile object"));
    }

    let enabled = match selected(
        global, game, "mirror_enabled"
    ) {
        Some(v) => v.as_bool()
            .ok_or_else(|| invalid("mirror_enabled"))?,
        None => false,
    };

    let mode = match selected(
        global, game, "mirror_mode"
    ) {
        None => Mode::Auto,
        Some(v) => match v.as_str() {
            Some("auto") => Mode::Auto,
            Some("manual") => Mode::Manual,
            Some("off") => Mode::Off,
            _ => return Err(invalid("mirror_mode")),
        },
    };

    let percent = number(
        selected(global, game, "mirror_max_percent"),
        50,
        "mirror_max_percent",
    )?;

    if percent > 100 {
        return Err(invalid("mirror_max_percent"));
    }

    let manual = number(
        selected(global, game, "mirror_manual_gib"),
        32,
        "mirror_manual_gib",
    )?;

    if manual > 65536 {
        return Err(invalid("mirror_manual_gib"));
    }

    Ok(Settings {
        enabled,
        mode,
        max_percent: percent as u8,
        manual_bytes: manual * GIB,
        ..Settings::default()
    })
}

pub fn load_profiles(
    global: &Path,
    game: Option<&Path>,
) -> io::Result<Settings> {
    fn load(path: &Path) -> io::Result<Value> {
        let data = fs::read(path)?;

        if data.len() > 65536 {
            return Err(invalid("profile size"));
        }

        serde_json::from_slice(&data)
            .map_err(io::Error::other)
    }

    let g = load(global)?;

    let p = match game {
        Some(path) => load(path)?,
        None => serde_json::json!({}),
    };

    from_profiles(&g, &p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn game_profile_overrides_global() {
        let g = json!({
            "mirror_enabled": true,
            "mirror_max_percent": "50",
            "mirror_mode": "auto"
        });

        let p = json!({
            "mirror_mode": "manual",
            "mirror_max_percent": "35",
            "mirror_manual_gib": "24"
        });

        let s = from_profiles(&g, &p).unwrap();

        assert!(s.enabled);
        assert_eq!(s.mode, Mode::Manual);
        assert_eq!(s.max_percent, 35);
        assert_eq!(s.manual_bytes, 24 * GIB);
    }

    #[test]
    fn invalid_profiles_rejected() {
        assert!(from_profiles(
            &json!({}),
            &json!({"mirror_max_percent":"101"})
        ).is_err());

        assert!(from_profiles(
            &json!({}),
            &json!({"mirror_mode":"wrong"})
        ).is_err());
    }

    #[test]
    fn older_profiles_have_safe_defaults() {
        let s = from_profiles(
            &json!({}),
            &json!({})
        ).unwrap();

        assert!(!s.enabled);
        assert_eq!(s.max_percent, 50);
        assert_eq!(s.mode, Mode::Auto);
    }
}
