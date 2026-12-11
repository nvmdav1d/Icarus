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

/// Game Porting Toolkit from Homebrew, Whisky, or `/Applications/Game Porting Toolkit.app`.
pub fn gptk() -> Option<PlainWine> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let candidates = [
        PathBuf::from("/opt/homebrew/opt/game-porting-toolkit"),
        PathBuf::from("/usr/local/opt/game-porting-toolkit"),
        PathBuf::from("/Applications/Game Porting Toolkit.app/Contents/Resources/wine"),
        home.join("Library/Application Support/com.isaacmarovitz.Whisky/Libraries/Wine"),
    ];
    for p in candidates {
        let bin = ["bin/wine64", "bin/wine"]
            .into_iter()
            .map(|b| p.join(b))
            .find(|b| b.is_file());
        if let Some(wine) = bin {
            let lib = format!(
                "{}/lib:/opt/homebrew/lib:/usr/local/lib:/usr/lib",
                p.display()
            );
            let name = if p.to_string_lossy().contains("Whisky") {
                "Whisky (GPTK)"
            } else {
                "Game Porting Toolkit"
            };
            return Some(PlainWine::new("gptk", name, wine, Some(lib)));
        }
    }
    None
}

/// `wine64` or `wine` on PATH, in Homebrew/usr-local, or in WineHQ `.app` bundles.
pub fn wine_in_path() -> Option<PlainWine> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for extra in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/Applications/Wine Stable.app/Contents/Resources/wine/bin",
        "/Applications/Wine Devel.app/Contents/Resources/wine/bin",
        "/Applications/Wine Staging.app/Contents/Resources/wine/bin",
    ] {
        let p = PathBuf::from(extra);
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    dirs.into_iter()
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
    detect_with_custom(None)
}

pub fn detect_with_custom(custom_wine: Option<&Path>) -> Vec<Box<dyn Runner>> {
    let mut v: Vec<Box<dyn Runner>> = Vec::new();
    if let Some(r) = crossover_at(Path::new("/Applications/CrossOver.app")) {
        v.push(Box::new(r));
    }
    if let Some(r) = gptk() {
        v.push(Box::new(r));
    }
    if let Some(r) = wine_in_path() {
        v.push(Box::new(r));
    }
    if let Some(p) = custom_wine.filter(|p| !p.as_os_str().is_empty()) {
        if let Some(r) = custom(p.to_path_buf()) {
            v.push(Box::new(r));
        }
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
    fn finds_crossover() {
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
