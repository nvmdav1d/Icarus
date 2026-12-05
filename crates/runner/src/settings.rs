//! Per-game settings, stored as TOML.
use crate::{app_support, Error, Graphics};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GameSettings {
    /// Runner id ("crossover", "notproton", ...). None = first one found.
    pub runner: Option<String>,
    pub graphics: Graphics,
    pub env: BTreeMap<String, String>,
    /// Extra arguments, added after the ones Steam lists.
    pub args: String,
    /// Phase 4: launch through the Windows Steam client.
    pub via_steam: bool,
    pub retina: bool,
    /// Which build to download. Auto = Windows (our Steamworks bridge only exists for Windows);
    /// Mac = the native build, if the game has one.
    pub build: Build,
    /// Apple's Metal performance HUD (FPS, frame time, GPU) over this game.
    pub hud: Hud,
}

/// Per-game Metal HUD choice: follow the app-wide setting, or force it on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Hud {
    #[default]
    Default,
    On,
    Off,
}

/// Whether the Metal HUD should be on: the per-game choice, else the app-wide default.
pub fn hud_enabled(hud: Hud, global: bool) -> bool {
    match hud {
        Hud::On => true,
        Hud::Off => false,
        Hud::Default => global,
    }
}

/// Sets `MTL_HUD_ENABLED=1` when the HUD is wanted (a value the user already put in `env` wins).
/// Off removes it from `env`.
pub fn apply_hud(env: &mut BTreeMap<String, String>, hud: Hud, global: bool) {
    if hud_enabled(hud, global) {
        env.entry("MTL_HUD_ENABLED".into())
            .or_insert_with(|| "1".into());
    } else if hud == Hud::Off {
        env.remove("MTL_HUD_ENABLED");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Build {
    #[default]
    Auto,
    Mac,
    Windows,
}

pub fn settings_path(appid: u32) -> PathBuf {
    app_support().join(format!("games/{appid}.toml"))
}

/// A missing file means defaults. A broken file is an error, so it is never silently overwritten.
pub fn load(path: &Path) -> Result<GameSettings, Error> {
    match std::fs::read_to_string(path) {
        Ok(s) => toml::from_str(&s).map_err(|e| Error::Settings(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(GameSettings::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn save(path: &Path, s: &GameSettings) -> Result<(), Error> {
    let text = toml::to_string_pretty(s).map_err(|e| Error::Settings(e.to_string()))?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_env() {
        assert!(hud_enabled(Hud::On, false) && hud_enabled(Hud::Default, true));
        assert!(!hud_enabled(Hud::Off, true) && !hud_enabled(Hud::Default, false));
        let mut e = BTreeMap::new();
        apply_hud(&mut e, Hud::Default, false);
        assert!(e.is_empty());
        apply_hud(&mut e, Hud::Default, true);
        assert_eq!(e["MTL_HUD_ENABLED"], "1");
        apply_hud(&mut e, Hud::Off, true);
        assert!(e.is_empty());
        e.insert("MTL_HUD_ENABLED".into(), "0".into());
        apply_hud(&mut e, Hud::On, false);
        assert_eq!(e["MTL_HUD_ENABLED"], "0");
    }

    #[test]
    fn roundtrip_and_defaults() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("games/1.toml");
        assert_eq!(load(&p).unwrap(), GameSettings::default());
        let mut s = GameSettings {
            runner: Some("crossover".into()),
            graphics: Graphics::Dxmt,
            retina: true,
            ..Default::default()
        };
        s.env.insert("DXMT_LOG".into(), "1".into());
        save(&p, &s).unwrap();
        assert_eq!(load(&p).unwrap(), s);
    }

    #[test]
    fn partial_file_fills_defaults_and_bad_file_errors() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.toml");
        std::fs::write(&p, "graphics = \"dxvk\"\n").unwrap();
        assert_eq!(load(&p).unwrap().graphics, Graphics::Dxvk);
        std::fs::write(&p, "graphics = [[[").unwrap();
        assert!(load(&p).is_err());
    }
}
