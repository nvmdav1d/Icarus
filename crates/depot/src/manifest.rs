//! Parse a depot manifest (already unzipped) into plain structs.
use crate::crypto::{symmetric_decrypt, DepotKey};
use crate::Error;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use steam_vent_proto::content_manifest::{ContentManifestMetadata, ContentManifestPayload};
use steam_vent_proto::protobuf::Message;

const PAYLOAD: u32 = 0x71F6_17D0;
const METADATA: u32 = 0x1F48_12BE;
const SIGNATURE: u32 = 0x1B81_B817;
const END: u32 = 0x32C4_15AB;
// SteamKit2 EDepotFileFlag.
const FLAG_EXECUTABLE: u32 = 0x20;
const FLAG_DIR: u32 = 0x40;
const FLAG_SYMLINK: u32 = 0x200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chunk {
    pub sha: Vec<u8>,
    pub offset: u64,
    pub size_plain: u32,
    pub size_stored: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct File {
    /// Relative path with '/' separators. Checked: no '..', no absolute path.
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    pub chunks: Vec<Chunk>,
    /// Flagged executable (Mac/Linux depots): installed with mode 0o755.
    #[serde(default)]
    pub executable: bool,
    /// A symbolic link to this path, relative to the link's folder ('/' separators).
    /// Mac depots use them inside .app bundles and frameworks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub depot_id: u32,
    pub manifest_id: u64,
    pub files: Vec<File>,
}

pub fn safe_path(name: &str) -> Result<String, Error> {
    let p = name.trim_end_matches('\0').replace('\\', "/");
    let bad =
        p.starts_with('/') || p.split('/').any(|c| c == ".." || c.contains(':')) || p.is_empty();
    if bad {
        return Err(Error::Manifest(format!("unsafe path {p:?}")));
    }
    Ok(p)
}

fn decrypt_name(key: &DepotKey, name: &str) -> Result<String, Error> {
    // Steam wraps long base64 names across lines, so drop all whitespace, not just the ends.
    let clean: String = name.chars().filter(|c| !c.is_whitespace()).collect();
    let raw = STANDARD
        .decode(clean)
        .map_err(|e| Error::Manifest(e.to_string()))?;
    let plain = symmetric_decrypt(key, &raw)?;
    String::from_utf8(plain).map_err(|e| Error::Manifest(e.to_string()))
}

/// `key` is needed when the manifest has encrypted file names.
pub fn parse(mut data: &[u8], key: Option<&DepotKey>) -> Result<Manifest, Error> {
    let bad = |m: &str| Error::Manifest(m.to_string());
    let (mut payload, mut meta) = (None, None);
    loop {
        let u32_at = |i: usize| {
            data.get(i..i + 4)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_le_bytes)
                .ok_or_else(|| bad("truncated"))
        };
        let magic = u32_at(0)?;
        if magic == END {
            break; // END is 4 bytes, no length field
        }
        let len = u32_at(4)? as usize;
        let body = data
            .get(8..8 + len)
            .ok_or_else(|| bad("truncated section"))?;
        data = &data[8 + len..];
        match magic {
            PAYLOAD => payload = Some(ContentManifestPayload::parse_from_bytes(body)),
            METADATA => meta = Some(ContentManifestMetadata::parse_from_bytes(body)),
            SIGNATURE => {}
            _ => return Err(bad("unknown section")),
        }
    }
    let payload = payload
        .ok_or_else(|| bad("no payload"))?
        .map_err(|e| Error::Manifest(e.to_string()))?;
    let meta = meta
        .ok_or_else(|| bad("no metadata"))?
        .map_err(|e| Error::Manifest(e.to_string()))?;

    let encrypted = meta.filenames_encrypted();
    let mut files = Vec::with_capacity(payload.mappings.len());
    for m in payload.mappings {
        let name = if encrypted {
            decrypt_name(key.ok_or_else(|| bad("need depot key"))?, m.filename())?
        } else {
            m.filename().to_string()
        };
        let link_target = match m.linktarget() {
            _ if m.flags() & FLAG_SYMLINK == 0 => None,
            "" => None,
            // SteamKit2 decrypts link targets along with names; fall back to the text as is.
            t if encrypted => Some(
                key.and_then(|k| decrypt_name(k, t).ok())
                    .unwrap_or_else(|| t.to_string()),
            ),
            t => Some(t.to_string()),
        }
        .map(|t| t.trim_end_matches('\0').replace('\\', "/"));
        files.push(File {
            path: safe_path(&name)?,
            size: m.size(),
            is_dir: m.flags() & FLAG_DIR != 0,
            executable: m.flags() & FLAG_EXECUTABLE != 0,
            link_target,
            chunks: m
                .chunks
                .iter()
                .map(|c| Chunk {
                    sha: c.sha().to_vec(),
                    offset: c.offset(),
                    size_plain: c.cb_original(),
                    size_stored: c.cb_compressed(),
                })
                .collect(),
        });
    }
    Ok(Manifest {
        depot_id: meta.depot_id(),
        manifest_id: meta.gid_manifest(),
        files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::test_util::encrypt;
    use steam_vent_proto::content_manifest::content_manifest_payload::{
        file_mapping::ChunkData, FileMapping,
    };

    fn section(out: &mut Vec<u8>, magic: u32, body: &[u8]) {
        out.extend(magic.to_le_bytes());
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
    }

    fn build(names: &[&str], key: Option<&DepotKey>) -> Vec<u8> {
        let mut p = ContentManifestPayload::new();
        for n in names {
            let mut f = FileMapping::new();
            let stored = match key {
                // Real Steam data has a trailing newline after the base64.
                Some(k) => format!("{}\n", STANDARD.encode(encrypt(k, n.as_bytes()))),
                None => n.to_string(),
            };
            f.filename = Some(stored);
            f.size = Some(10);
            let mut c = ChunkData::new();
            c.sha = Some(vec![1; 20]);
            c.offset = Some(0);
            c.cb_original = Some(10);
            c.cb_compressed = Some(8);
            f.chunks.push(c);
            p.mappings.push(f);
        }
        let mut m = ContentManifestMetadata::new();
        m.depot_id = Some(7);
        m.gid_manifest = Some(99);
        m.filenames_encrypted = Some(key.is_some());
        let mut out = Vec::new();
        section(&mut out, PAYLOAD, &p.write_to_bytes().unwrap());
        section(&mut out, METADATA, &m.write_to_bytes().unwrap());
        section(&mut out, SIGNATURE, &[]);
        out.extend(END.to_le_bytes()); // no length field
        out
    }

    #[test]
    fn parses_encrypted_names() {
        let key = [9u8; 32];
        let m = parse(
            &build(&["bin\\game.exe", "data.pak"], Some(&key)),
            Some(&key),
        )
        .unwrap();
        assert_eq!((m.depot_id, m.manifest_id), (7, 99));
        assert_eq!(m.files[0].path, "bin/game.exe");
        assert_eq!(m.files[1].chunks[0].size_plain, 10);
    }

    #[test]
    fn parses_wrapped_base64_names() {
        let key = [9u8; 32];
        let long =
            "very/long/folder/name/that/makes/the/base64/wrap/onto/more/than/one/line/file.bin";
        let raw = build(&[long], Some(&key));
        let m = parse(&raw, Some(&key)).unwrap();
        assert_eq!(m.files[0].path, long);
        let wrapped = STANDARD
            .encode(encrypt(&key, long.as_bytes()))
            .as_bytes()
            .chunks(40)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(decrypt_name(&key, &wrapped).unwrap(), long);
    }

    #[test]
    fn parses_plain_names() {
        let m = parse(&build(&["a.txt"], None), None).unwrap();
        assert_eq!(m.files[0].path, "a.txt");
    }

    #[test]
    fn reads_executable_and_symlink_flags() {
        let mut p = ContentManifestPayload::new();
        for (name, flags, link) in [
            ("Game.app/Contents/MacOS/Game", FLAG_EXECUTABLE, None),
            (
                "Lib.framework/Lib",
                FLAG_SYMLINK,
                Some("Versions/Current/Lib"),
            ),
            ("data.pak", 0, None),
        ] {
            let mut f = FileMapping::new();
            f.filename = Some(name.into());
            f.flags = Some(flags);
            f.linktarget = link.map(String::from);
            p.mappings.push(f);
        }
        let mut m = ContentManifestMetadata::new();
        m.depot_id = Some(7);
        let mut out = Vec::new();
        section(&mut out, PAYLOAD, &p.write_to_bytes().unwrap());
        section(&mut out, METADATA, &m.write_to_bytes().unwrap());
        out.extend(END.to_le_bytes());
        let m = parse(&out, None).unwrap();
        assert!(m.files[0].executable && m.files[0].link_target.is_none());
        assert_eq!(
            m.files[1].link_target.as_deref(),
            Some("Versions/Current/Lib")
        );
        assert!(!m.files[2].executable);
    }

    #[test]
    fn rejects_path_escape() {
        for bad in ["..\\evil", "/etc/passwd", "a/../../b", "C:\\x"] {
            assert!(parse(&build(&[bad], None), None).is_err(), "{bad}");
        }
    }

    #[test]
    fn encrypted_without_key_fails() {
        let key = [9u8; 32];
        assert!(parse(&build(&["a"], Some(&key)), None).is_err());
    }

    #[test]
    fn truncated_fails() {
        let b = build(&["a"], None);
        assert!(parse(&b[..b.len() / 2], None).is_err());
    }
}
