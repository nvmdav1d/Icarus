//! Find Wine builds the user already has. We never bundle Wine.
use crate::{CrossOverLike, PlainWine, Runner};
use std::path::{Path, PathBuf};

/// `app` = `/Applications/CrossOver.app`.
pub fn crossover_at(app: &Path) -> Option<CrossOverLike> {
    let root = app.join("Contents/SharedSupport/CrossOver");
    root.join("bin/wine")
        .exists()
        .then(|| CrossOverLike::new("crossover", "CrossOver", root))
}

/// NotProton keeps its own CrossOver build under `<support>/notproton/runners/<version>/CrossOver`.
/// `support` = `~/Library/Application Support`. Newest version wins.
pub fn notproton_in(support: &Path) -> Option<CrossOverLike> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(support.join("notproton/runners"))
        .ok()?
        .flatten()
        .map(|e| e.path().join("CrossOver"))
        .filter(|p| p.join("bin/wine").exists())
        .collect();
    found.sort();
    found
        .pop()
        .map(|root| CrossOverLike::new("notproton", "NotProton", root))
}

/// Game Porting Toolkit from Homebrew (Intel prefix runs under Rosetta).
pub fn gptk() -> Option<PlainWine> {
    [
        "/usr/local/opt/game-porting-toolkit",
        "/opt/homebrew/opt/game-porting-toolkit",
    ]
    .iter()
    .map(Path::new)
    .find(|p| p.join("bin/wine64").exists())
    .map(|p| {
        let lib = format!("{}/lib:/usr/local/lib:/usr/lib", p.display());
        PlainWine::new(
            "gptk",
            "Game Porting Toolkit",
            p.join("bin/wine64"),
            Some(lib),
        )
    })
}

/// `wine64` or `wine` on PATH (Homebrew wine-stable and friends).
pub fn wine_in_path() -> Option<PlainWine> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|d| [d.join("wine64"), d.join("wine")])
        .find(|p| p.is_file())
        .map(|p| PlainWine::new("wine", "Wine", p, None))
}

/// User picked a binary by hand.
pub fn custom(wine: PathBuf) -> Option<PlainWine> {
    wine.is_file()
        .then(|| PlainWine::new("custom", format!("Custom ({})", wine.display()), wine, None))
}

pub fn detect_all() -> Vec<Box<dyn Runner>> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut v: Vec<Box<dyn Runner>> = Vec::new();
    if let Some(r) = crossover_at(Path::new("/Applications/CrossOver.app")) {
        v.push(Box::new(r));
    }
    if let Some(r) = notproton_in(&home.join("Library/Application Support")) {
        v.push(Box::new(r));
    }
    if let Some(r) = gptk() {
        v.push(Box::new(r));
    }
    if let Some(r) = wine_in_path() {
        v.push(Box::new(r));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_root(dir: &Path) {
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/wine"), "").unwrap();
    }

    #[test]
    fn finds_crossover_and_notproton() {
        let t = tempfile::tempdir().unwrap();
        assert!(crossover_at(&t.path().join("CrossOver.app")).is_none());
        fake_root(
            &t.path()
                .join("CrossOver.app/Contents/SharedSupport/CrossOver"),
        );
        assert_eq!(
            crossover_at(&t.path().join("CrossOver.app")).unwrap().id(),
            "crossover"
        );

        assert!(notproton_in(t.path()).is_none());
        fake_root(&t.path().join("notproton/runners/crossover-26.1/CrossOver"));
        fake_root(&t.path().join("notproton/runners/crossover-26.3/CrossOver"));
        let np = notproton_in(t.path()).unwrap();
        assert_eq!(np.id(), "notproton");
        assert!(np.wine_binary().to_string_lossy().contains("26.3"));
    }

    #[test]
    fn custom_needs_real_file() {
        assert!(custom(PathBuf::from("/nope/wine")).is_none());
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("wine64");
        std::fs::write(&f, "").unwrap();
        assert_eq!(custom(f).unwrap().id(), "custom");
    }
}
