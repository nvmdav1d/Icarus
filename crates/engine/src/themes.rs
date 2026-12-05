//! Custom colour themes: one JSON file per theme in `<support>/themes/`.
use crate::{store, CustomTheme, Error};
use std::path::{Path, PathBuf};

const MAX_IMPORT: u64 = 64 * 1024;

fn dir(support: &Path) -> PathBuf {
    support.join("themes")
}

fn valid_id(id: &str) -> bool {
    (1..=40).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Check and normalise a theme: trims the name, masks colours to 24 bits.
pub fn validate(mut t: CustomTheme) -> Result<CustomTheme, Error> {
    if !valid_id(&t.id) {
        return Err(Error::Other(
            "Theme id must be 1-40 characters: a-z, 0-9, dashes.".into(),
        ));
    }
    t.name = t.name.trim().to_string();
    let n = t.name.chars().count();
    if !(1..=40).contains(&n) {
        return Err(Error::Other("Theme name must be 1-40 characters.".into()));
    }
    for c in [
        &mut t.bg,
        &mut t.sidebar,
        &mut t.card,
        &mut t.poster,
        &mut t.accent,
        &mut t.text,
    ] {
        *c &= 0xff_ffff;
    }
    Ok(t)
}

/// An id derived from the name that is not in `taken`.
fn fresh_id(name: &str, taken: &[CustomTheme]) -> String {
    let mut base: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    base.truncate(32);
    let base = base.trim_matches('-');
    let base = if base.is_empty() { "theme" } else { base };
    let mut id = base.to_string();
    let mut n = 2;
    while taken.iter().any(|t| t.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// Every readable, valid theme, sorted by name.
pub fn load_all(support: &Path) -> Vec<CustomTheme> {
    let mut out: Vec<CustomTheme> = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir(support)) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Ok(b) = std::fs::read(&p) else { continue };
        let Ok(t) = serde_json::from_slice::<CustomTheme>(&b) else {
            continue;
        };
        // The file name is the id; a mismatch means a hand-edited or copied file.
        if p.file_stem().and_then(|s| s.to_str()) != Some(t.id.as_str()) {
            continue;
        }
        if let Ok(t) = validate(t) {
            if !out.iter().any(|o| o.id == t.id) {
                out.push(t);
            }
        }
    }
    out.sort_by_key(|t| t.name.to_lowercase());
    out
}

pub fn save(support: &Path, t: CustomTheme) -> Result<(), Error> {
    let t = validate(t)?;
    let b = serde_json::to_vec_pretty(&t).map_err(|e| Error::Other(e.to_string()))?;
    store::write_atomic(&dir(support).join(format!("{}.json", t.id)), &b)
}

pub fn delete(support: &Path, id: &str) -> Result<(), Error> {
    if !valid_id(id) {
        return Err(Error::Other("Unknown theme.".into()));
    }
    match std::fs::remove_file(dir(support).join(format!("{id}.json"))) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Read a theme file and store it under a free id.
pub fn import(support: &Path, file: &Path) -> Result<(), Error> {
    if std::fs::metadata(file)?.len() > MAX_IMPORT {
        return Err(Error::Other("That theme file is too large.".into()));
    }
    let b = std::fs::read(file)?;
    let mut t: CustomTheme =
        serde_json::from_slice(&b).map_err(|_| Error::Other("Not a theme file.".into()))?;
    let existing = load_all(support);
    if !valid_id(&t.id) || existing.iter().any(|e| e.id == t.id) {
        t.id = fresh_id(&t.name, &existing);
    }
    save(support, t)
}

pub fn export(support: &Path, id: &str, to: &Path) -> Result<(), Error> {
    let t = load_all(support)
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| Error::Other("Unknown theme.".into()))?;
    let b = serde_json::to_vec_pretty(&t).map_err(|e| Error::Other(e.to_string()))?;
    store::write_atomic(to, &b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str, name: &str) -> CustomTheme {
        CustomTheme {
            id: id.into(),
            name: name.into(),
            dark: true,
            bg: 0x112233,
            sidebar: 0x223344,
            card: 0x334455,
            poster: 0x445566,
            accent: 0xff0000,
            text: 0xffffff,
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("icarus-themes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn validation() {
        assert!(validate(t("ok-1", " Name ")).is_ok_and(|x| x.name == "Name"));
        assert!(validate(t("", "n")).is_err());
        assert!(validate(t("Bad", "n")).is_err());
        assert!(validate(t("a_b", "n")).is_err());
        assert!(validate(t(&"a".repeat(41), "n")).is_err());
        assert!(validate(t("a", "   ")).is_err());
        assert!(validate(t("a", &"n".repeat(41))).is_err());
    }

    #[test]
    fn roundtrip_import_export_delete() {
        let d = tmp("rt");
        save(&d, t("mine", "Mine")).unwrap();
        save(&d, t("mine", "Mine v2")).unwrap();
        let all = load_all(&d);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "Mine v2");
        let out = d.join("out.json");
        export(&d, "mine", &out).unwrap();
        import(&d, &out).unwrap();
        let all = load_all(&d);
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|x| x.id == "mine-v2"));
        delete(&d, "mine").unwrap();
        delete(&d, "mine").unwrap();
        assert_eq!(load_all(&d).len(), 1);
        std::fs::write(d.join("big.json"), vec![b' '; 70_000]).unwrap();
        assert!(import(&d, &d.join("big.json")).is_err());
        std::fs::write(d.join("bad.json"), b"{").unwrap();
        assert!(import(&d, &d.join("bad.json")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
