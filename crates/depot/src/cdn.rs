//! Steam CDN client: manifests and chunks over HTTP, with retry and server rotation.
use crate::crypto::decompress;
use crate::Error;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Anything that can hand out raw (still encrypted) chunks. Real CDN or a test fake.
pub trait ChunkSource: Send + Sync + 'static {
    fn chunk(&self, depot: u32, sha: &[u8]) -> impl Future<Output = Result<Vec<u8>, Error>> + Send;
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub struct Cdn {
    http: reqwest::Client,
    /// e.g. "https://cache1.steamcontent.com"
    bases: Vec<String>,
    next: AtomicUsize,
}

const TRIES: usize = 8;

impl Cdn {
    pub fn new(bases: Vec<String>) -> Result<Self, Error> {
        if bases.is_empty() {
            return Err(Error::Http("no CDN servers".into()));
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| Error::Http(e.to_string()))?;
        Ok(Self {
            http,
            bases,
            next: AtomicUsize::new(0),
        })
    }

    /// Retry with backoff; each retry moves to the next server. 429 and 503 mean "slow down":
    /// honour Retry-After when given, otherwise wait longer.
    async fn get(&self, path: &str) -> Result<Vec<u8>, Error> {
        let start = self.next.fetch_add(1, Ordering::Relaxed);
        let mut last = String::new();
        for attempt in 0..TRIES {
            let base = &self.bases[(start + attempt) % self.bases.len()];
            let mut wait = Duration::from_millis(250 << attempt.min(5));
            match self.http.get(format!("{base}/{path}")).send().await {
                Ok(r) if r.status().is_success() => match r.bytes().await {
                    Ok(b) => return Ok(b.to_vec()),
                    Err(e) => last = e.to_string(),
                },
                Ok(r) => {
                    last = format!("{base}: HTTP {}", r.status());
                    if matches!(r.status().as_u16(), 429 | 503) {
                        let retry_after = r
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|v| v.parse::<u64>().ok())
                            .map(|s| Duration::from_secs(s.min(30)));
                        wait = retry_after
                            .unwrap_or(wait.max(Duration::from_secs(2 + attempt as u64)));
                    }
                }
                Err(e) => last = format!("{base}: {e}"),
            }
            tracing::warn!(%last, attempt, "cdn retry");
            tokio::time::sleep(wait).await;
        }
        Err(Error::Http(last))
    }

    /// Returns the manifest bytes with the zip wrapper removed.
    /// shortcut: no CDN auth token; fine for public depots, add GetCDNAuthToken if a depot needs it.
    pub async fn manifest(
        &self,
        depot: u32,
        manifest_id: u64,
        code: u64,
    ) -> Result<Vec<u8>, Error> {
        let raw = self
            .get(&format!("depot/{depot}/manifest/{manifest_id}/5/{code}"))
            .await?;
        decompress(&raw)
    }
}

impl ChunkSource for Cdn {
    async fn chunk(&self, depot: u32, sha: &[u8]) -> Result<Vec<u8>, Error> {
        self.get(&format!("depot/{depot}/chunk/{}", hex(sha))).await
    }
}
