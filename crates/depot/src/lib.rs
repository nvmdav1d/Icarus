//! Depot downloading: manifests, chunk crypto, decompression.
pub mod cdn;
pub mod crypto;
pub mod install;
pub mod manifest;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("bad depot key length {0}, want 32")]
    KeyLength(usize),
    #[error("decrypt failed")]
    Decrypt,
    #[error("unknown or corrupt chunk format")]
    Format,
    #[error("decompress: {0}")]
    Decompress(String),
    #[error("sha1 mismatch")]
    Sha1,
    #[error("manifest: {0}")]
    Manifest(String),
    #[error("http: {0}")]
    Http(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("cancelled")]
    Cancelled,
}
