use crate::{Error, Graphics, Runner};
use std::path::{Path, PathBuf};
use std::process::Command;

fn prefix_name(prefix: &Path) -> String {
    prefix
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// CrossOver, and anything that ships a CrossOver Wine (NotProton). Needs a "bottle"; we keep
/// ours in our own folder through CX_BOTTLE_PATH, so they never show up in CrossOver's list.
pub struct CrossOverLike {
    id: &'static str,
    name: &'static str,
    /// Folder holding `bin/wine` and `bin/cxbottle`.
    root: PathBuf,
}

impl CrossOverLike {
    pub fn new(id: &'static str, name: &'static str, root: PathBuf) -> Self {
        Self { id, name, root }
    }
}

impl Runner for CrossOverLike {
    fn id(&self) -> &str {
        self.id
    }
    fn name(&self) -> &str {
        self.name
    }
    fn wine_binary(&self) -> PathBuf {
        self.root.join("bin/wine")
    }

    fn wineserver(&self) -> PathBuf {
        self.root.join("bin/wineserver")
    }

    fn command(&self, prefix: &Path, graphics: Graphics) -> Command {
        let mut c = Command::new(self.wine_binary());
        c.arg("--bottle").arg(prefix_name(prefix));
        c.env("CX_BOTTLE_PATH", prefix.parent().unwrap_or(prefix));
        c.env("WINEDEBUG", "-all");
        if let Some(v) = graphics.cx_value() {
            c.env("CX_GRAPHICS_BACKEND", v);
        }
        c
    }

    /// CrossOver's `wine` picks the bottle from CX_BOTTLE when no `--bottle` is given.
    fn tool_env_extra(&self, prefix: &Path) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        vec![("CX_BOTTLE".into(), prefix_name(prefix).into())]
    }

    fn create_prefix(&self, prefix: &Path) -> Result<(), Error> {
        if prefix.join("cxbottle.conf").exists() {
            return Ok(());
        }
        let parent = prefix.parent().unwrap_or(prefix);
        std::fs::create_dir_all(parent)?;
        let out = Command::new(self.root.join("bin/cxbottle"))
            .args([
                "--bottle",
                &prefix_name(prefix),
                "--create",
                "--template",
                "win10_64",
            ])
            .env("CX_BOTTLE_PATH", parent)
            .output()?;
        if out.status.success() && prefix.join("cxbottle.conf").exists() {
            Ok(())
        } else {
            Err(Error::Wine(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ))
        }
    }

    /// The bottle template reads CX_GRAPHICS_BACKEND from the bottle's own settings, so write it there.
    fn prepare(&self, prefix: &Path, graphics: Graphics) -> Result<(), Error> {
        let path = prefix.join("cxbottle.conf");
        let text = std::fs::read_to_string(&path)?;
        let new = set_bottle_env(&text, "CX_GRAPHICS_BACKEND", graphics.cx_value());
        if new != text {
            std::fs::write(path, new)?;
        }
        Ok(())
    }
}

/// Set or remove one `"KEY" = "value"` line under `[EnvironmentVariables]`.
fn set_bottle_env(conf: &str, key: &str, value: Option<&str>) -> String {
    let prefix = format!("\"{key}\"");
    let mut out = Vec::new();
    let mut inserted = false;
    let mut in_env = false;
    for line in conf.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_env = t == "[EnvironmentVariables]";
        }
        if in_env && t.starts_with(&prefix) {
            continue; // drop the old value
        }
        out.push(line.to_string());
        if t == "[EnvironmentVariables]" && !inserted {
            if let Some(v) = value {
                out.push(format!("\"{key}\" = \"{v}\""));
            }
            inserted = true;
        }
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// Plain Wine with a WINEPREFIX folder: Homebrew Wine, Game Porting Toolkit, any custom build.
pub struct PlainWine {
    id: &'static str,
    name: String,
    wine: PathBuf,
    /// Extra library path (GPTK needs its own libs).
    dyld: Option<String>,
}

impl PlainWine {
    pub fn new(
        id: &'static str,
        name: impl Into<String>,
        wine: PathBuf,
        dyld: Option<String>,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            wine,
            dyld,
        }
    }
}

impl Runner for PlainWine {
    fn id(&self) -> &str {
        self.id
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn wine_binary(&self) -> PathBuf {
        self.wine.clone()
    }

    fn wineserver(&self) -> PathBuf {
        self.wine.with_file_name("wineserver")
    }

    /// shortcut: graphics choice is ignored here; D3DMetal comes with GPTK itself, DXVK/DXMT need DLL overrides.
    fn command(&self, prefix: &Path, _graphics: Graphics) -> Command {
        let mut c = Command::new(&self.wine);
        c.env("WINEPREFIX", prefix)
            .env("WINEDEBUG", "-all")
            .env("WINEESYNC", "1")
            .env("WINEMSYNC", "1");
        if let Some(d) = &self.dyld {
            c.env("DYLD_FALLBACK_LIBRARY_PATH", d);
        }
        c
    }

    fn create_prefix(&self, prefix: &Path) -> Result<(), Error> {
        if prefix.join("system.reg").exists() {
            return Ok(());
        }
        std::fs::create_dir_all(prefix)?;
        self.run_wine(prefix, &["wineboot", "--init"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(c: &Command) -> std::collections::HashMap<String, String> {
        c.get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
            .collect()
    }

    const CONF: &str = "[Bottle]\n\"A\" = \"1\"\n[EnvironmentVariables]\n;;\"PROMPT\" = \"x\"\n";

    #[test]
    fn bottle_env_set_replace_remove() {
        let a = set_bottle_env(CONF, "CX_GRAPHICS_BACKEND", Some("d3dmetal"));
        assert!(a.contains("[EnvironmentVariables]\n\"CX_GRAPHICS_BACKEND\" = \"d3dmetal\"\n"));
        let b = set_bottle_env(&a, "CX_GRAPHICS_BACKEND", Some("dxmt"));
        assert!(b.contains("\"dxmt\"") && !b.contains("d3dmetal"));
        assert_eq!(b.matches("CX_GRAPHICS_BACKEND").count(), 1);
        assert_eq!(set_bottle_env(&b, "CX_GRAPHICS_BACKEND", None), CONF);
    }

    #[test]
    fn crossover_command_uses_own_bottle_folder() {
        let r = CrossOverLike::new("crossover", "CrossOver", "/x/CrossOver".into());
        let c = r.command(Path::new("/data/prefixes/app480"), Graphics::D3dMetal);
        let args: Vec<_> = c.get_args().collect();
        assert_eq!(args, ["--bottle", "app480"]);
        let env = env_of(&c);
        assert_eq!(env["CX_BOTTLE_PATH"], "/data/prefixes");
        assert_eq!(env["CX_GRAPHICS_BACKEND"], "d3dmetal");
    }

    #[test]
    fn plain_wine_command_sets_prefix_and_sync() {
        let r = PlainWine::new("wine", "Wine", "/w/wine64".into(), Some("/w/lib".into()));
        let c = r.command(Path::new("/p/app1"), Graphics::Auto);
        let env = env_of(&c);
        assert_eq!(env["WINEPREFIX"], "/p/app1");
        assert_eq!(env["WINEMSYNC"], "1");
        assert_eq!(env["DYLD_FALLBACK_LIBRARY_PATH"], "/w/lib");
    }
}
