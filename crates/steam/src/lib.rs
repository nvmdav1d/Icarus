//! Steam login, token storage and library calls.
pub mod assets;
pub mod cloud;
pub mod collections;
pub mod content;
pub mod family;
pub mod meta;
pub mod social;
pub mod stats;
pub mod ticket;
pub use steam_vent;

use keyring::Entry;

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("keychain: {0}")]
    Keychain(#[from] keyring::Error),
    #[error("dev token file: {0}")]
    File(#[from] std::io::Error),
}

/// Where a secret lives: the Keychain, plus (debug builds only) a 0600 file.
///
/// Unsigned dev builds change identity on every rebuild, so macOS asks again for Keychain access
/// each time, and a declined or cancelled prompt makes every read fail. So a debug build keeps
/// secrets in the file by default and never prompts. `STEAMAC_KEYCHAIN=1` makes a debug build use
/// the Keychain (the file is then only the fallback when the Keychain refuses). Release builds
/// use only the Keychain and never touch the file.
struct Policy {
    file: std::path::PathBuf,
    /// STEAMAC_NO_KEYCHAIN: skip the Keychain entirely.
    only_file: bool,
}

fn policy(file_name: &str) -> Option<Policy> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let dir = std::path::PathBuf::from(std::env::var_os("HOME")?)
        .join("Library/Application Support/steamac");
    Some(Policy {
        file: dir.join(file_name),
        // STEAMAC_NO_KEYCHAIN (the old switch) still forces the file.
        only_file: std::env::var_os("STEAMAC_KEYCHAIN").is_none()
            || std::env::var_os("STEAMAC_NO_KEYCHAIN").is_some(),
    })
}

/// A place the Keychain code reads and writes one value (a trait so tests can fake a refusing one).
trait Vault {
    fn get(&self) -> Result<Option<String>, TokenError>;
    fn set(&self, value: &str) -> Result<(), TokenError>;
    fn delete(&self) -> Result<(), TokenError>;
}

struct Keychain(String);

impl Keychain {
    fn entry(&self) -> Result<Entry, TokenError> {
        Ok(Entry::new("steamac", &self.0)?)
    }
}

impl Vault for Keychain {
    fn get(&self) -> Result<Option<String>, TokenError> {
        match self.entry()?.get_password() {
            Ok(s) => Ok(Some(s)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set(&self, value: &str) -> Result<(), TokenError> {
        Ok(self.entry()?.set_password(value)?)
    }
    fn delete(&self) -> Result<(), TokenError> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

fn read_file(f: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(f).ok().filter(|s| !s.is_empty())
}

fn write_file(f: &std::path::Path, value: &str) -> Result<(), TokenError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::create_dir_all(f.parent().unwrap_or(f))?;
    let mut h = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(f)?;
    Ok(h.write_all(value.as_bytes())?)
}

fn load_from(vault: &dyn Vault, p: Option<&Policy>) -> Result<Option<String>, TokenError> {
    if let Some(p) = p.filter(|p| p.only_file) {
        return Ok(read_file(&p.file));
    }
    match vault.get() {
        Ok(Some(v)) => Ok(Some(v)),
        Ok(None) => Ok(p.and_then(|p| read_file(&p.file))),
        Err(e) => match p.and_then(|p| read_file(&p.file)) {
            Some(v) => {
                tracing::warn!(error = %e, "Keychain refused; using the dev file");
                Ok(Some(v))
            }
            None => Err(e),
        },
    }
}

fn save_to(vault: &dyn Vault, p: Option<&Policy>, value: &str) -> Result<(), TokenError> {
    if let Some(p) = p.filter(|p| p.only_file) {
        return write_file(&p.file, value);
    }
    match (vault.set(value), p) {
        (Ok(()), _) => Ok(()),
        (Err(e), Some(p)) => {
            tracing::warn!(error = %e, "Keychain refused; saving to the dev file");
            write_file(&p.file, value)
        }
        (Err(e), None) => Err(e),
    }
}

fn delete_from(vault: &dyn Vault, p: Option<&Policy>) -> Result<(), TokenError> {
    if let Some(p) = p {
        match std::fs::remove_file(&p.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        if p.only_file {
            return Ok(());
        }
    }
    vault.delete()
}

/// "account:token" -> (account, token). Steam account names have no ':'.
fn split_pair(s: String) -> Option<(String, String)> {
    s.split_once(':').map(|(a, t)| (a.into(), t.into()))
}

const TOKEN_ITEM: &str = "refresh-token";
const TOKEN_FILE: &str = "dev-token";

pub fn save_token(account: &str, token: &str) -> Result<(), TokenError> {
    save_to(
        &Keychain(TOKEN_ITEM.into()),
        policy(TOKEN_FILE).as_ref(),
        &format!("{account}:{token}"),
    )
}

/// Returns (account, token), or None if nothing saved. An Err means the Keychain refused (for
/// example a declined access prompt): the caller should ask the user to sign in again.
pub fn load_token() -> Result<Option<(String, String)>, TokenError> {
    Ok(load_from(&Keychain(TOKEN_ITEM.into()), policy(TOKEN_FILE).as_ref())?.and_then(split_pair))
}

pub fn clear_token() -> Result<(), TokenError> {
    delete_from(&Keychain(TOKEN_ITEM.into()), policy(TOKEN_FILE).as_ref())
}

/// Small named secrets (API keys). Same storage rules as the token.
pub fn save_secret(name: &str, value: &str) -> Result<(), TokenError> {
    if value.is_empty() {
        return clear_secret(name);
    }
    save_to(
        &Keychain(name.into()),
        policy(&format!("dev-{name}")).as_ref(),
        value,
    )
}

pub fn load_secret(name: &str) -> Result<Option<String>, TokenError> {
    load_from(
        &Keychain(name.into()),
        policy(&format!("dev-{name}")).as_ref(),
    )
}

pub fn clear_secret(name: &str) -> Result<(), TokenError> {
    delete_from(
        &Keychain(name.into()),
        policy(&format!("dev-{name}")).as_ref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A Keychain stand-in: holds a value, or refuses everything like a declined prompt.
    struct Fake {
        value: RefCell<Option<String>>,
        refuse: bool,
    }

    fn refused() -> TokenError {
        TokenError::Keychain(keyring::Error::NoStorageAccess("User canceled".into()))
    }

    impl Vault for Fake {
        fn get(&self) -> Result<Option<String>, TokenError> {
            if self.refuse {
                return Err(refused());
            }
            Ok(self.value.borrow().clone())
        }
        fn set(&self, v: &str) -> Result<(), TokenError> {
            if self.refuse {
                return Err(refused());
            }
            *self.value.borrow_mut() = Some(v.into());
            Ok(())
        }
        fn delete(&self) -> Result<(), TokenError> {
            if self.refuse {
                return Err(refused());
            }
            *self.value.borrow_mut() = None;
            Ok(())
        }
    }

    fn fake(value: Option<&str>, refuse: bool) -> Fake {
        Fake {
            value: RefCell::new(value.map(String::from)),
            refuse,
        }
    }

    fn policy_in(dir: &std::path::Path, only_file: bool) -> Policy {
        Policy {
            file: dir.join("dev-token"),
            only_file,
        }
    }

    #[test]
    fn token_split_keeps_colons_in_token() {
        assert_eq!(
            split_pair("bob:aa:bb".into()),
            Some(("bob".into(), "aa:bb".into()))
        );
        assert_eq!(split_pair("nocolon".into()), None);
    }

    #[test]
    fn keychain_value_wins_and_release_never_uses_a_file() {
        let t = tempfile::tempdir().unwrap();
        let p = policy_in(t.path(), false);
        write_file(&p.file, "old:file").unwrap();
        let kc = fake(Some("me:keychain"), false);
        assert_eq!(
            load_from(&kc, Some(&p)).unwrap().as_deref(),
            Some("me:keychain")
        );
        // Release builds have no policy: only the Keychain counts, and a refusal is an error.
        assert!(load_from(&fake(None, true), None).is_err());
        assert_eq!(load_from(&fake(None, false), None).unwrap(), None);
    }

    #[test]
    fn a_refusing_keychain_falls_back_to_the_dev_file() {
        let t = tempfile::tempdir().unwrap();
        let p = policy_in(t.path(), false);
        let kc = fake(None, true);
        // Nothing in the file yet: the refusal is reported, so the app shows the sign-in screen.
        assert!(load_from(&kc, Some(&p)).is_err());
        // Saving falls back to the file instead of failing...
        save_to(&kc, Some(&p), "me:tok").unwrap();
        // ...and the next read finds it, even though the Keychain still refuses.
        assert_eq!(load_from(&kc, Some(&p)).unwrap().as_deref(), Some("me:tok"));
        // The file is private.
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&p.file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn only_file_mode_skips_the_keychain() {
        let t = tempfile::tempdir().unwrap();
        let p = policy_in(t.path(), true);
        let kc = fake(Some("me:keychain"), true);
        save_to(&kc, Some(&p), "me:file").unwrap();
        assert_eq!(
            load_from(&kc, Some(&p)).unwrap().as_deref(),
            Some("me:file")
        );
    }

    #[test]
    fn clearing_removes_both_and_reports_a_refusing_keychain() {
        let t = tempfile::tempdir().unwrap();
        let p = policy_in(t.path(), false);
        write_file(&p.file, "me:tok").unwrap();
        let kc = fake(Some("me:tok"), false);
        delete_from(&kc, Some(&p)).unwrap();
        assert!(!p.file.exists());
        assert_eq!(kc.get().unwrap(), None);
        // A refusing Keychain: the file is still removed, and the caller hears about it.
        write_file(&p.file, "me:tok").unwrap();
        assert!(delete_from(&fake(Some("x"), true), Some(&p)).is_err());
        assert!(!p.file.exists());
    }
}
