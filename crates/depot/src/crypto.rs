//! Steam "symmetric" crypto and chunk decompression.
use crate::Error;
use aes::Aes256;
use cbc::cipher::{block_padding::Pkcs7, BlockModeDecrypt, KeyInit, KeyIvInit};
use sha1::{Digest, Sha1};
use std::io::Read;

pub type DepotKey = [u8; 32];

pub fn depot_key(bytes: &[u8]) -> Result<DepotKey, Error> {
    bytes.try_into().map_err(|_| Error::KeyLength(bytes.len()))
}

/// First 16 bytes: IV encrypted with AES-ECB. Rest: AES-CBC (PKCS7) with that IV.
pub fn symmetric_decrypt(key: &DepotKey, data: &[u8]) -> Result<Vec<u8>, Error> {
    if data.len() < 32 || !data.len().is_multiple_of(16) {
        return Err(Error::Decrypt);
    }
    let (iv_enc, body) = data.split_at(16);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(iv_enc);
    ecb::Decryptor::<Aes256>::new(key.into())
        .decrypt_padded::<cbc::cipher::block_padding::NoPadding>(&mut iv)
        .map_err(|_| Error::Decrypt)?;
    let mut buf = body.to_vec();
    let n = cbc::Decryptor::<Aes256>::new(key.into(), &iv.into())
        .decrypt_padded::<Pkcs7>(&mut buf)
        .map_err(|_| Error::Decrypt)?
        .len();
    buf.truncate(n);
    Ok(buf)
}

/// Decompress by header: VZip (LZMA), VSZip (zstd) or plain zip. Not verified against live CDN data yet.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>, Error> {
    let err = |e: &dyn std::fmt::Display| Error::Decompress(e.to_string());
    match data {
        [b'V', b'S', b'Z', b'a', ..] => {
            // header 8 bytes (magic + crc), footer 15 (crc 4, size 8, "zsv"): checked against live data
            let body = data
                .get(8..data.len().saturating_sub(15))
                .ok_or(Error::Format)?;
            zstd::stream::decode_all(body).map_err(|e| {
                let head: Vec<String> = data.iter().take(24).map(|b| format!("{b:02x}")).collect();
                let tail: Vec<String> = data
                    .iter()
                    .rev()
                    .take(16)
                    .rev()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                Error::Decompress(format!(
                    "{e}; len {} head {} tail {}",
                    data.len(),
                    head.join(" "),
                    tail.join(" ")
                ))
            })
        }
        [b'V', b'Z', b'a', ..] => {
            // header 7 (magic + crc), props 5, data, footer 10 (crc, size, "zv")
            if data.len() < 7 + 5 + 10 {
                return Err(Error::Format);
            }
            let props = &data[7..12];
            let body = &data[12..data.len() - 10];
            let size = u32::from_le_bytes(data[data.len() - 6..data.len() - 2].try_into().unwrap());
            let mut lzma = Vec::with_capacity(13 + body.len());
            lzma.extend_from_slice(props);
            lzma.extend_from_slice(&(size as u64).to_le_bytes());
            lzma.extend_from_slice(body);
            let mut out = Vec::with_capacity(size as usize);
            lzma_rs::lzma_decompress(&mut lzma.as_slice(), &mut out).map_err(|e| err(&e))?;
            Ok(out)
        }
        [b'P', b'K', 3, 4, ..] => {
            let mut z = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| err(&e))?;
            let mut out = Vec::new();
            z.by_index(0)
                .map_err(|e| err(&e))?
                .read_to_end(&mut out)
                .map_err(|e| err(&e))?;
            Ok(out)
        }
        _ => Err(Error::Format),
    }
}

pub fn sha1_matches(data: &[u8], want: &[u8]) -> Result<(), Error> {
    if Sha1::digest(data).as_slice() == want {
        Ok(())
    } else {
        Err(Error::Sha1)
    }
}

/// Full chunk pipeline: decrypt, decompress, verify SHA-1 of the plain data.
pub fn open_chunk(key: &DepotKey, raw: &[u8], sha: &[u8]) -> Result<Vec<u8>, Error> {
    let plain = decompress(&symmetric_decrypt(key, raw)?)?;
    sha1_matches(&plain, sha)?;
    Ok(plain)
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;
    use cbc::cipher::BlockModeEncrypt;

    /// Inverse of symmetric_decrypt, fixed IV. Tests only.
    pub fn encrypt(key: &DepotKey, msg: &[u8]) -> Vec<u8> {
        let iv = [3u8; 16];
        let mut iv_enc = iv;
        ecb::Encryptor::<Aes256>::new(key.into())
            .encrypt_padded::<cbc::cipher::block_padding::NoPadding>(&mut iv_enc, 16)
            .unwrap();
        let mut buf = msg.to_vec();
        buf.resize(msg.len() + 16, 0);
        let n = cbc::Encryptor::<Aes256>::new(key.into(), &iv.into())
            .encrypt_padded::<Pkcs7>(&mut buf, msg.len())
            .unwrap()
            .len();
        buf.truncate(n);
        [iv_enc.to_vec(), buf].concat()
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::encrypt;
    use super::*;

    const KEY: DepotKey = [7u8; 32];

    #[test]
    fn decrypt_roundtrip() {
        let msg = b"hello depot, more than one block of data";
        assert_eq!(symmetric_decrypt(&KEY, &encrypt(&KEY, msg)).unwrap(), msg);
    }

    #[test]
    fn decrypt_rejects_garbage() {
        assert!(symmetric_decrypt(&KEY, &[0u8; 10]).is_err());
        assert!(symmetric_decrypt(&KEY, &[0u8; 48]).is_err());
    }

    #[test]
    fn key_length_checked() {
        assert!(depot_key(&[0; 31]).is_err());
        assert!(depot_key(&[0; 32]).is_ok());
    }

    #[test]
    fn vzip_lzma_roundtrip() {
        let plain = b"abcabcabcabc plain chunk data".repeat(20);
        let mut lz = Vec::new();
        lzma_rs::lzma_compress(&mut plain.as_slice(), &mut lz).unwrap();
        // lzma-rs output: props(5) + size(8) + data; VZip wants props + data without the size.
        let mut vz = b"VZa\0\0\0\0".to_vec();
        vz.extend(&lz[..5]);
        vz.extend(&lz[13..]);
        vz.extend([0u8; 4]);
        vz.extend((plain.len() as u32).to_le_bytes());
        vz.extend(b"zv");
        assert_eq!(decompress(&vz).unwrap(), plain);
    }

    #[test]
    fn zstd_roundtrip() {
        let plain = b"zstd chunk".repeat(50);
        let mut v = b"VSZa\0\0\0\0".to_vec();
        v.extend(zstd::stream::encode_all(plain.as_slice(), 3).unwrap());
        v.extend([0u8; 12]);
        v.extend(b"zsv");
        assert_eq!(decompress(&v).unwrap(), plain);
    }

    #[test]
    fn unknown_format_fails() {
        assert!(decompress(b"nope nope nope").is_err());
    }

    #[test]
    fn chunk_sha_checked() {
        let plain = b"x".repeat(16);
        let sha = Sha1::digest(&plain).to_vec();
        let mut lz = Vec::new();
        lzma_rs::lzma_compress(&mut plain.as_slice(), &mut lz).unwrap();
        let mut vz = b"VZa\0\0\0\0".to_vec();
        vz.extend(&lz[..5]);
        vz.extend(&lz[13..]);
        vz.extend([0u8; 4]);
        vz.extend((plain.len() as u32).to_le_bytes());
        vz.extend(b"zv");
        let raw = encrypt(&KEY, &vz);
        assert_eq!(open_chunk(&KEY, &raw, &sha).unwrap(), plain);
        assert!(open_chunk(&KEY, &raw, &[0; 20]).is_err());
    }
}

#[cfg(test)]
pub(crate) mod test_pack {
    use super::*;

    /// Plain chunk -> what the CDN serves: zstd frame, then encrypted. Tests only.
    pub fn pack(key: &DepotKey, plain: &[u8]) -> Vec<u8> {
        let mut v = b"VSZa\0\0\0\0".to_vec();
        v.extend(zstd::stream::encode_all(plain, 3).unwrap());
        v.extend([0u8; 12]);
        v.extend(b"zsv");
        super::test_util::encrypt(key, &v)
    }
}
