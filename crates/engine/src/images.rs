//! Remote images for the UI: gpui cannot load https, so the engine downloads them to disk.
use crate::{store, Error, Event};
use std::path::PathBuf;
use std::sync::Arc;

const MAX_BYTES: usize = 15 * 1024 * 1024;
const MAX_WIDTH: u32 = 1280;
/// Banners fill the window, so they keep more resolution than covers and previews.
pub const BANNER_WIDTH: u32 = 2400;
const CONCURRENT: usize = 8;

/// https only, and only hosts Steam / SteamGridDB serve images from.
pub fn allowed(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = u.host_str() else {
        return false;
    };
    u.scheme() == "https"
        && u.port().is_none()
        && ["steamstatic.com", "steamgriddb.com"]
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

fn dir() -> PathBuf {
    store::cache().join("img")
}

/// FNV-1a: a stable file name for a URL.
fn name_of(url: &str, ext: &str) -> String {
    let h = url.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    });
    format!("{h:016x}.{ext}")
}

/// `jpg` / `png` / `webp` by magic bytes; None for anything else. WebP is only ever decoded and
/// re-encoded as JPEG (the UI loads jpg and png).
fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xFF, 0xD8]) {
        Some("jpg")
    } else if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("png")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Shrink to at most MAX_WIDTH, re-encoded as JPEG. Blocking.
fn shrink(bytes: Vec<u8>, max_w: u32) -> (Vec<u8>, &'static str) {
    let ext = sniff(&bytes).unwrap_or("jpg");
    let wide = image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .is_some_and(|(w, _)| w > max_w);
    let webp = ext == "webp";
    if !wide && !webp {
        return (bytes, ext);
    }
    let small = image::load_from_memory(&bytes)
        .map(|i| i.thumbnail(max_w, u32::MAX).to_rgb8())
        .ok()
        .and_then(|rgb| {
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
                .encode(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .ok()
                .map(|_| out)
        });
    match small {
        Some(o) => (o, "jpg"),
        // An undecodable WebP cannot be shown: keep the "webp" tag so the caller rejects it.
        None => (bytes, ext),
    }
}

/// Download `url` into the image cache (reused when already there).
pub async fn download(http: &reqwest::Client, url: &str) -> Result<PathBuf, Error> {
    download_to(http, url, MAX_WIDTH).await
}

/// [`download`], shrinking anything wider than `max_w`.
pub async fn download_to(http: &reqwest::Client, url: &str, max_w: u32) -> Result<PathBuf, Error> {
    if !allowed(url) {
        return Err(Error::Other("Image host not allowed".into()));
    }
    for ext in ["jpg", "png"] {
        let p = dir().join(name_of(url, ext));
        if p.exists() {
            return Ok(p);
        }
    }
    let mut r = http
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| Error::Other(format!("image download failed: {e}")))?;
    // A redirect must not leave the allowlist.
    if !allowed(r.url().as_str()) || r.content_length().is_some_and(|n| n > MAX_BYTES as u64) {
        return Err(Error::Other("Image not allowed".into()));
    }
    let mut buf = Vec::new();
    while let Some(c) = r.chunk().await.map_err(|e| Error::Other(e.to_string()))? {
        buf.extend_from_slice(&c);
        if buf.len() > MAX_BYTES {
            return Err(Error::Other("Image too large".into()));
        }
    }
    if sniff(&buf).is_none() {
        return Err(Error::Other("Unsupported image type".into()));
    }
    let url = url.to_string();
    tokio::task::spawn_blocking(move || {
        let (bytes, ext) = shrink(buf, max_w);
        if ext == "webp" {
            return Err(Error::Other("WebP image could not be decoded".into()));
        }
        let p = dir().join(name_of(&url, ext));
        store::write_atomic(&p, &bytes)?;
        Ok(p)
    })
    .await
    .map_err(|e| Error::Other(e.to_string()))?
}

/// Download many; each batch of finished ones is sent as Event::Images. Failures are skipped.
pub fn fetch(http: reqwest::Client, ev: async_channel::Sender<Event>, urls: Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    let urls: Vec<String> = urls
        .into_iter()
        .filter(|u| seen.insert(u.clone()))
        .collect();
    if urls.is_empty() {
        return;
    }
    tokio::spawn(async move {
        let sem = Arc::new(tokio::sync::Semaphore::new(CONCURRENT));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        for u in urls {
            let (http, sem, tx) = (http.clone(), sem.clone(), tx.clone());
            tokio::spawn(async move {
                let _p = sem.acquire().await;
                if let Ok(p) = download(&http, &u).await {
                    let _ = tx.send((u, p));
                }
            });
        }
        drop(tx);
        while let Some(first) = rx.recv().await {
            let mut batch = vec![first];
            while let Ok(x) = rx.try_recv() {
                batch.push(x);
            }
            let _ = ev.send(Event::Images(batch)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist() {
        for ok in [
            "https://cdn2.steamgriddb.com/grid/a.png",
            "https://www.steamgriddb.com/x",
            "https://avatars.steamstatic.com/a_full.jpg",
            "https://cdn.cloudflare.steamstatic.com/steam/apps/1/x.jpg",
        ] {
            assert!(allowed(ok), "{ok}");
        }
        for bad in [
            "http://cdn2.steamgriddb.com/a.png",
            "https://evilsteamgriddb.com/a.png",
            "https://steamgriddb.com.evil.io/a.png",
            "https://example.com/a.png",
            "https://cdn2.steamgriddb.com:8443/a.png",
            "file:///etc/passwd",
            "nonsense",
        ] {
            assert!(!allowed(bad), "{bad}");
        }
    }

    #[test]
    fn names_and_sniff() {
        assert_eq!(name_of("a", "jpg"), name_of("a", "jpg"));
        assert_ne!(name_of("a", "jpg"), name_of("b", "jpg"));
        assert!(name_of("a", "png").ends_with(".png"));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF]), Some("jpg"));
        assert_eq!(sniff(b"\x89PNG\r\n"), Some("png"));
        assert_eq!(sniff(b"RIFF1234WEBP"), Some("webp"));
        assert_eq!(sniff(b"RIFF1234WAVE"), None);
    }
}
