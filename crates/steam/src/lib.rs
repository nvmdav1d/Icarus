//! Steam login, token storage and library calls.
pub mod assets;
pub mod cloud;
pub mod collections;
pub mod content;
pub mod family;
pub mod meta;
pub mod social;
pub mod stats;
pub use steam_vent;

use keyring::Entry;

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error("keychain: {0}")]
    Keychain(#[from] keyring::Error),
    #[error("dev token file: {0}")]
    File(#[from] std::io::Error),
}

/// Debug builds only: STEAMAC_NO_KEYCHAIN=1 keeps the token in a 0600 file instead of Keychain,
/// because unsigned dev builds make Keychain prompt on every rebuild.
fn dev_file() -> Option<std::path::PathBuf> {
    if !cfg!(debug_assertions) || std::env::var_os("STEAMAC_NO_KEYCHAIN").is_none() {
        return None;
    }
    let dir = std::path::PathBuf::from(std::env::var_os("HOME")?)
        .join("Library/Application Support/steamac");
    Some(dir.join("dev-token"))
}

/// One Keychain item holds "account:token". Steam account names have no ':'.
fn entry() -> Result<Entry, TokenError> {
    Ok(Entry::new("steamac", "refresh-token")?)
}

pub fn save_token(account: &str, token: &str) -> Result<(), TokenError> {
    if let Some(f) = dev_file() {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::create_dir_all(f.parent().unwrap_or(&f))?;
        let mut h = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(f)?;
        return Ok(h.write_all(format!("{account}:{token}").as_bytes())?);
    }
    Ok(entry()?.set_password(&format!("{account}:{token}"))?)
}

/// Returns (account, token), or None if nothing saved.
pub fn load_token() -> Result<Option<(String, String)>, TokenError> {
    if let Some(f) = dev_file() {
        return Ok(std::fs::read_to_string(f)
            .ok()
            .and_then(|s| s.split_once(':').map(|(a, t)| (a.into(), t.into()))));
    }
    match entry()?.get_password() {
        Ok(s) => Ok(s.split_once(':').map(|(a, t)| (a.into(), t.into()))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn clear_token() -> Result<(), TokenError> {
    if let Some(f) = dev_file() {
        return match std::fs::remove_file(f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Small named secrets (API keys). Same storage rules as the token: Keychain, or a 0600 file in
/// dev builds with STEAMAC_NO_KEYCHAIN.
pub fn save_secret(name: &str, value: &str) -> Result<(), TokenError> {
    if value.is_empty() {
        return clear_secret(name);
    }
    if let Some(f) = dev_file() {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let f = f.with_file_name(format!("dev-{name}"));
        let mut h = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(f)?;
        return Ok(h.write_all(value.as_bytes())?);
    }
    Ok(Entry::new("steamac", name)?.set_password(value)?)
}

pub fn load_secret(name: &str) -> Result<Option<String>, TokenError> {
    if let Some(f) = dev_file() {
        return Ok(std::fs::read_to_string(f.with_file_name(format!("dev-{name}"))).ok());
    }
    match Entry::new("steamac", name)?.get_password() {
        Ok(s) => Ok(Some(s)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn clear_secret(name: &str) -> Result<(), TokenError> {
    if let Some(f) = dev_file() {
        return match std::fs::remove_file(f.with_file_name(format!("dev-{name}"))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    match Entry::new("steamac", name)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn token_split_keeps_colons_in_token() {
        let s = "bob:aa:bb";
        assert_eq!(s.split_once(':'), Some(("bob", "aa:bb")));
    }
}
