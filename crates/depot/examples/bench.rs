//! Offline micro benchmark of the chunk pipeline with synthetic data (no network, no login).
//!   cargo run --release -p depot --example bench
//! Prints MB/s of plain data per stage (single thread), then a whole install() from memory
//! (the slow part of that is disk + the pool), then verify().
use aes::Aes256;
use cbc::cipher::{block_padding::Pkcs7, BlockModeEncrypt, KeyInit, KeyIvInit};
use depot::cdn::ChunkSource;
use depot::crypto::{decompress, open_chunk, sha1_matches, symmetric_decrypt, DepotKey};
use depot::install::{install, verify, Job, Progress};
use depot::manifest::{Chunk, File, Manifest};
use depot::Error;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

const KEY: DepotKey = [9u8; 32];
const CHUNK: usize = 1 << 20;

fn encrypt(msg: &[u8]) -> Vec<u8> {
    let iv = [3u8; 16];
    let mut iv_enc = iv;
    ecb::Encryptor::<Aes256>::new((&KEY).into())
        .encrypt_padded::<cbc::cipher::block_padding::NoPadding>(&mut iv_enc, 16)
        .unwrap();
    let mut buf = msg.to_vec();
    buf.resize(msg.len() + 16, 0);
    let n = cbc::Encryptor::<Aes256>::new((&KEY).into(), &iv.into())
        .encrypt_padded::<Pkcs7>(&mut buf, msg.len())
        .unwrap()
        .len();
    buf.truncate(n);
    [iv_enc.to_vec(), buf].concat()
}

/// Half noise, half repeats: compresses roughly 2:1 like game assets.
fn plain(seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let mut v = Vec::with_capacity(CHUNK);
    while v.len() < CHUNK {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        if v.len() % 4096 < 2048 {
            v.extend_from_slice(&x.to_le_bytes());
        } else {
            v.extend_from_slice(&[(x & 0x7) as u8; 8]);
        }
    }
    v.truncate(CHUNK);
    v
}

fn pack(p: &[u8]) -> Vec<u8> {
    let mut v = b"VSZa\0\0\0\0".to_vec();
    v.extend(zstd::stream::encode_all(p, 3).unwrap());
    v.extend([0u8; 12]);
    v.extend(b"zsv");
    encrypt(&v)
}

fn rate(label: &str, bytes: usize, iters: usize, f: impl Fn()) {
    f();
    let t = Instant::now();
    for _ in 0..iters {
        f();
    }
    let s = t.elapsed().as_secs_f64();
    println!("{label:<22} {:>8.0} MB/s", (bytes * iters) as f64 / s / 1e6);
}

struct Mem(HashMap<Vec<u8>, Vec<u8>>);
impl ChunkSource for Mem {
    async fn chunk(&self, _: u32, sha: &[u8]) -> Result<Vec<u8>, Error> {
        self.0.get(sha).cloned().ok_or(Error::Format)
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let p = plain(1);
    let raw = pack(&p);
    let sha = Sha1::digest(&p).to_vec();
    let dec = symmetric_decrypt(&KEY, &raw).unwrap();
    println!("chunk {} B plain, {} B on the wire", p.len(), raw.len());
    rate("aes decrypt", p.len(), 20, || {
        std::hint::black_box(symmetric_decrypt(&KEY, &raw).unwrap());
    });
    rate("zstd decompress", p.len(), 20, || {
        std::hint::black_box(decompress(&dec).unwrap());
    });
    rate("sha1", p.len(), 20, || sha1_matches(&p, &sha).unwrap());
    rate("whole open_chunk", p.len(), 20, || {
        std::hint::black_box(open_chunk(&KEY, &raw, &sha).unwrap());
    });

    // End to end: 8 files x 16 chunks = 128 MiB from memory into a temp dir.
    let (nf, nc) = (8usize, 16usize);
    let mut served = HashMap::new();
    let mut files = Vec::new();
    for f in 0..nf {
        let chunks = (0..nc)
            .map(|c| {
                let p = plain((f * nc + c) as u64 + 100);
                let sha = Sha1::digest(&p).to_vec();
                let raw = pack(&p);
                let ch = Chunk {
                    sha: sha.clone(),
                    offset: (c * CHUNK) as u64,
                    size_plain: CHUNK as u32,
                    size_stored: raw.len() as u32,
                };
                served.insert(sha, raw);
                ch
            })
            .collect();
        files.push(File {
            path: format!("f{f}.bin"),
            size: (nc * CHUNK) as u64,
            is_dir: false,
            chunks,
            executable: false,
            link_target: None,
        });
    }
    let m = Arc::new(Manifest {
        depot_id: 1,
        manifest_id: 1,
        files,
    });
    let total = (nf * nc * CHUNK) as f64;
    let dir = std::env::temp_dir().join(format!("steamac-bench-{}", std::process::id()));
    let progress = Arc::new(Progress::default());
    let t = Instant::now();
    install(Job {
        source: Arc::new(Mem(served)),
        manifest: m.clone(),
        old: None,
        key: KEY,
        dir: dir.clone(),
        concurrency: 8,
        progress: progress.clone(),
    })
    .await
    .unwrap();
    println!(
        "install (memory src)   {:>8.0} MB/s",
        total / t.elapsed().as_secs_f64() / 1e6
    );
    let t = Instant::now();
    let m2 = m.clone();
    let (d2, p2) = (dir.clone(), progress.clone());
    let bad = tokio::task::spawn_blocking(move || verify(&d2, &m2, &p2))
        .await
        .unwrap()
        .unwrap();
    assert!(bad.is_empty());
    println!(
        "verify                 {:>8.0} MB/s",
        total / t.elapsed().as_secs_f64() / 1e6
    );
    let _ = std::fs::remove_dir_all(dir);
}
