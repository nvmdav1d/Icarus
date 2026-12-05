//! Files the engine keeps: config, installs, library cache, art cache.
use crate::{Error, Game, Shelves};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn support() -> PathBuf {
    runner::app_support()
}

pub fn cache() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("Library/Caches/steamac")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Games install in a folder per game under here.
    pub library_dir: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        Self {
            library_dir: home.join("Games"),
        }
    }
}

pub fn load_config(dir: &Path) -> Config {
    std::fs::read_to_string(dir.join("config.toml"))
        .ok()
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchRec {
    pub exe: String,
    pub args: String,
    pub workingdir: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstallRec {
    pub dir: PathBuf,
    pub name: String,
    pub launch: Vec<LaunchRec>,
    pub build_id: u64,
    pub size: u64,
    /// False until every depot finished. A record that is not complete can be resumed.
    pub complete: bool,
    /// Which build is in `dir`: `OS_WINDOWS` or `OS_MAC`. Older records are Windows.
    #[serde(default = "windows")]
    pub os: u8,
}

fn windows() -> u8 {
    steam::content::OS_WINDOWS
}

pub type Installs = BTreeMap<u32, InstallRec>;

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

pub fn load_installs(dir: &Path) -> Installs {
    std::fs::read(dir.join("installs.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_installs(dir: &Path, i: &Installs) -> Result<(), Error> {
    let b = serde_json::to_vec_pretty(i).map_err(|e| Error::Other(e.to_string()))?;
    write_atomic(&dir.join("installs.json"), &b)
}

pub fn load_library(dir: &Path) -> Vec<Game> {
    std::fs::read(dir.join("library.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_library(dir: &Path, g: &[Game]) -> Result<(), Error> {
    let b = serde_json::to_vec(g).map_err(|e| Error::Other(e.to_string()))?;
    write_atomic(&dir.join("library.json"), &b)
}

pub fn load_shelves(dir: &Path) -> Shelves {
    std::fs::read(dir.join("shelves.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_shelves(dir: &Path, s: &Shelves) -> Result<(), Error> {
    let b = serde_json::to_vec_pretty(s).map_err(|e| Error::Other(e.to_string()))?;
    write_atomic(&dir.join("shelves.json"), &b)
}

/// Dedupe appids, trim collection names, drop empty ones, cap names at 64 chars.
pub fn clean_shelves(s: Shelves) -> Shelves {
    fn uniq(v: Vec<u32>) -> Vec<u32> {
        let mut seen = std::collections::HashSet::new();
        v.into_iter().filter(|i| seen.insert(*i)).collect()
    }
    Shelves {
        favorites: uniq(s.favorites),
        hidden: uniq(s.hidden),
        collections: s
            .collections
            .into_iter()
            .filter_map(|c| {
                let name: String = c.name.trim().chars().take(64).collect();
                let name = name.trim_end().to_string();
                (!name.is_empty()).then(|| crate::Collection {
                    name,
                    appids: uniq(c.appids),
                })
            })
            .collect(),
    }
}

/// A display name for a game added from disk: trimmed, 1 to 100 characters, no control chars.
pub fn local_name(name: &str) -> Result<String, Error> {
    let n = name.trim();
    let len = n.chars().count();
    if len == 0 {
        return Err(Error::Other("The name cannot be empty.".into()));
    }
    if len > 100 {
        return Err(Error::Other("Keep the name to 100 characters.".into()));
    }
    if n.chars().any(char::is_control) {
        return Err(Error::Other(
            "The name cannot contain line breaks or tabs.".into(),
        ));
    }
    Ok(n.to_string())
}

/// Rename a game added from disk (Steam games keep Steam's name).
pub fn rename_local(installs: &mut Installs, appid: u32, name: &str) -> Result<(), Error> {
    if !crate::is_local(appid) {
        return Err(Error::Other(
            "Only games added from disk can be renamed.".into(),
        ));
    }
    let name = local_name(name)?;
    let rec = installs
        .get_mut(&appid)
        .ok_or_else(|| Error::Other("That game is not in your library.".into()))?;
    rec.name = name;
    Ok(())
}

/// A safe folder name for a game: letters, digits, space, dash, underscore, dot.
pub fn folder_name(name: &str, appid: u32) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_.".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.trim_matches(|c| c == '.' || c == ' ').to_string();
    if s.is_empty() {
        format!("app{appid}")
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names_are_safe() {
        assert_eq!(
            folder_name("Half-Life 2: Deathmatch", 1),
            "Half-Life 2 Deathmatch"
        );
        assert_eq!(folder_name("../../etc", 2), "etc");
        assert_eq!(folder_name("///", 3), "app3");
        assert_eq!(
            folder_name("Batman™: Arkham Knight", 4),
            "Batman Arkham Knight"
        );
    }

    #[test]
    fn shelves_roundtrip_and_missing_is_empty() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(load_shelves(t.path()), Shelves::default());
        let s = Shelves {
            favorites: vec![1, 2],
            hidden: vec![3],
            collections: vec![crate::Collection {
                name: "RPG".into(),
                appids: vec![4, 5],
            }],
        };
        save_shelves(t.path(), &s).unwrap();
        assert_eq!(load_shelves(t.path()), s);
    }

    #[test]
    fn shelves_are_cleaned() {
        let c = |n: &str, a: &[u32]| crate::Collection {
            name: n.into(),
            appids: a.to_vec(),
        };
        let long = "x".repeat(100);
        let s = clean_shelves(Shelves {
            favorites: vec![1, 2, 1],
            hidden: vec![3, 3],
            collections: vec![c("  RPG ", &[4, 4, 5]), c("   ", &[1]), c(&long, &[])],
        });
        assert_eq!(s.favorites, vec![1, 2]);
        assert_eq!(s.hidden, vec![3]);
        assert_eq!(s.collections.len(), 2);
        assert_eq!(s.collections[0], c("RPG", &[4, 5]));
        assert_eq!(s.collections[1].name.len(), 64);
    }

    #[test]
    fn installs_roundtrip_and_missing_is_empty() {
        let t = tempfile::tempdir().unwrap();
        assert!(load_installs(t.path()).is_empty());
        let mut i = Installs::new();
        i.insert(
            480,
            InstallRec {
                dir: "/g/Spacewar".into(),
                name: "Spacewar".into(),
                launch: vec![LaunchRec {
                    exe: "a.exe".into(),
                    args: String::new(),
                    workingdir: String::new(),
                }],
                build_id: 7,
                size: 100,
                complete: true,
                os: steam::content::OS_MAC,
            },
        );
        save_installs(t.path(), &i).unwrap();
        assert_eq!(load_installs(t.path()), i);
    }

    #[test]
    fn local_games_rename_with_checks() {
        let id = crate::LOCAL_BIT | 5;
        let mut i = Installs::new();
        let rec = InstallRec {
            dir: "/g".into(),
            name: "old".into(),
            launch: vec![],
            build_id: 0,
            size: 0,
            complete: true,
            os: steam::content::OS_WINDOWS,
        };
        i.insert(id, rec.clone());
        i.insert(480, rec);
        rename_local(&mut i, id, "  New Name ").unwrap();
        assert_eq!(i[&id].name, "New Name");
        assert!(rename_local(&mut i, id, "   ").is_err());
        assert!(rename_local(&mut i, id, &"x".repeat(101)).is_err());
        assert!(rename_local(&mut i, id, "a\nb").is_err());
        rename_local(&mut i, id, &"é".repeat(100)).unwrap();
        // Steam games and unknown ids are refused
        assert!(rename_local(&mut i, 480, "Mine").is_err());
        assert_eq!(i[&480].name, "old");
        assert!(rename_local(&mut i, crate::LOCAL_BIT | 6, "x").is_err());
    }

    #[test]
    fn old_install_records_are_windows() {
        let t = tempfile::tempdir().unwrap();
        let old = r#"{"480":{"dir":"/g/S","name":"S","launch":[],"build_id":1,"size":2,"complete":true}}"#;
        std::fs::write(t.path().join("installs.json"), old).unwrap();
        assert_eq!(load_installs(t.path())[&480].os, steam::content::OS_WINDOWS);
    }
}
