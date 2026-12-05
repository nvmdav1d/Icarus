//! Steam CDN client: manifests and chunks over HTTP, with retry and server rotation.
use crate::crypto::decompress;
use crate::Error;
use std::future::Future;
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
    balancer: Mutex<Balancer>,
}

const TRIES: usize = 8;
/// Steam lists servers best first; the tail is far away or busy and not worth probing.
const MAX_SERVERS: usize = 10;
/// How long a server that just failed is left alone.
const COOLDOWN: Duration = Duration::from_secs(20);

#[derive(Clone, Default)]
struct Stat {
    inflight: usize,
    /// Smoothed bytes per second of one request; 0 = not measured yet.
    bps: f64,
    bad_until: Option<Instant>,
}

/// Chooses which CDN server gets the next chunk: the one with the least work queued per unit of
/// measured speed. Unmeasured servers are assumed as fast as the best one, so each gets tried;
/// servers that fail sit out a cooldown.
#[derive(Default)]
struct Balancer {
    s: Vec<Stat>,
}

impl Balancer {
    fn new(n: usize) -> Self {
        Self {
            s: vec![Stat::default(); n],
        }
    }

    /// Index of the server to use, never one in `tried` unless every server was tried.
    fn pick(&mut self, tried: &[usize], now: Instant) -> usize {
        let best = self.s.iter().map(|s| s.bps).fold(0.0, f64::max);
        let assumed = if best > 0.0 { best } else { 1e7 };
        let score = |s: &Stat| {
            let speed = if s.bps > 0.0 { s.bps } else { assumed };
            (s.inflight as f64 + 1.0) / speed
        };
        let ok = |i: usize, s: &Stat| !tried.contains(&i) && s.bad_until.is_none_or(|t| t <= now);
        let pool = |strict: bool| {
            self.s
                .iter()
                .enumerate()
                .filter(|(i, s)| {
                    if strict {
                        ok(*i, s)
                    } else {
                        !tried.contains(i)
                    }
                })
                .min_by(|(_, a), (_, b)| score(a).total_cmp(&score(b)))
                .map(|(i, _)| i)
        };
        // Healthy untried first, then anything untried, then whatever is least loaded.
        let i = pool(true).or_else(|| pool(false)).unwrap_or_else(|| {
            (0..self.s.len())
                .min_by(|&a, &b| score(&self.s[a]).total_cmp(&score(&self.s[b])))
                .unwrap_or(0)
        });
        self.s[i].inflight += 1;
        i
    }

    fn finish(&mut self, i: usize, bytes: usize, took: Duration, ok: bool, now: Instant) {
        let s = &mut self.s[i];
        s.inflight = s.inflight.saturating_sub(1);
        if ok {
            s.bad_until = None;
            let bps = bytes as f64 / took.as_secs_f64().max(0.001);
            s.bps = if s.bps > 0.0 {
                s.bps * 0.7 + bps * 0.3
            } else {
                bps
            };
        } else {
            s.bad_until = Some(now + COOLDOWN);
        }
    }
}

impl Cdn {
    pub fn new(bases: Vec<String>) -> Result<Self, Error> {
        if bases.is_empty() {
            return Err(Error::Http("no CDN servers".into()));
        }
        let mut bases = bases;
        bases.truncate(MAX_SERVERS);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(8))
            // Many chunks in flight: keep their connections warm instead of redoing TLS.
            .pool_max_idle_per_host(64)
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .map_err(|e| Error::Http(e.to_string()))?;
        let balancer = Mutex::new(Balancer::new(bases.len()));
        Ok(Self {
            http,
            bases,
            balancer,
        })
    }

    /// Retry with backoff; each try goes to the best server not yet tried for this request.
    /// 429 and 503 mean "slow down": honour Retry-After when given, otherwise wait longer.
    async fn get(&self, path: &str) -> Result<Vec<u8>, Error> {
        let balancer = || self.balancer.lock().unwrap_or_else(|e| e.into_inner());
        let mut last = String::new();
        let mut tried: Vec<usize> = Vec::new();
        for attempt in 0..TRIES {
            if tried.len() >= self.bases.len() {
                tried.clear();
            }
            let i = balancer().pick(&tried, Instant::now());
            tried.push(i);
            let base = &self.bases[i];
            let began = Instant::now();
            let mut wait = Duration::from_millis(250 << attempt.min(5));
            let mut body = None;
            match self.http.get(format!("{base}/{path}")).send().await {
                Ok(r) if r.status().is_success() => match r.bytes().await {
                    Ok(b) => body = Some(b),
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
            let got = body.as_ref().map_or(0, |b| b.len());
            balancer().finish(i, got, began.elapsed(), body.is_some(), Instant::now());
            if let Some(b) = body {
                return Ok(b.to_vec());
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

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn prefers_fast_servers_and_probes_unknown_ones() {
        let (now, mut b) = (Instant::now(), Balancer::new(3));
        // Nothing measured: spread over all three before repeating one.
        let first: Vec<usize> = (0..3).map(|_| b.pick(&[], now)).collect();
        let mut sorted = first.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, vec![0, 1, 2]);
        // Server 1 is ten times faster than the others.
        b.finish(0, 1_000_000, secs(1), true, now);
        b.finish(1, 10_000_000, secs(1), true, now);
        b.finish(2, 1_000_000, secs(1), true, now);
        assert_eq!(b.pick(&[], now), 1);
    }

    #[test]
    fn failed_servers_sit_out_and_tried_ones_are_skipped() {
        let (now, mut b) = (Instant::now(), Balancer::new(2));
        let i = b.pick(&[], now);
        b.finish(i, 0, secs(1), false, now);
        // The failed one is skipped while the other is healthy...
        assert_ne!(b.pick(&[], now), i);
        // ...and comes back once its cooldown is over.
        let later = now + COOLDOWN + secs(1);
        b.finish(1 - i, 1_000_000, secs(1), true, later);
        let mut seen = [false; 2];
        for _ in 0..4 {
            seen[b.pick(&[], later)] = true;
        }
        assert!(seen[i], "recovered server is used again");
        // A request that already tried server 0 moves to server 1.
        assert_eq!(b.pick(&[0], later), 1);
        // Everything tried: still returns a valid server.
        assert!(b.pick(&[0, 1], later) < 2);
    }
}
