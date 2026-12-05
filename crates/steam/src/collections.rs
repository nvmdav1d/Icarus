//! The user's library collections as the Steam client stores them: the `CloudConfigStore` service,
//! namespace 1. Each collection is one key, `user-collections.<id>`, whose value is JSON:
//! `{"id":"uc-…","name":"…","added":[appids],"removed":[appids]}`. Favourites and Hidden are the
//! fixed ids `favorite` and `hidden`. A collection with a `filterSpec` is dynamic (its members come
//! from filters, plus `added`, minus `removed`); a static one is exactly its `added` list.
//!
//! steam-vent-proto has no CloudConfigStore messages, so the few we need are encoded here by hand
//! (field numbers from SteamDatabase/Protobufs `webui/service_cloudconfigstore.proto`). Write rules
//! follow the Steam client's own sync code: an upload carries the namespace version it is based on
//! and each changed entry's key, timestamp and value (or `is_deleted`); Steam answers with the new
//! namespace version, or eresult 60 when someone else wrote first.
use crate::content::Error;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use steam_vent::{Connection, ConnectionTrait};
use steam_vent_proto::protobuf::{
    self, CodedInputStream, CodedOutputStream, Message, SpecialFields,
};
use steam_vent_proto::{RpcMessage, RpcMethod};

/// `ECloudConfigStoreNamespace` for library collections.
pub const NS_USER_COLLECTIONS: u32 = 1;
pub const KEY_PREFIX: &str = "user-collections.";
pub const FAVORITE_KEY: &str = "user-collections.favorite";
pub const HIDDEN_KEY: &str = "user-collections.hidden";

/// One key of a namespace.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    pub key: String,
    /// None for a deleted key.
    pub value: Option<String>,
    pub deleted: bool,
    /// Unix seconds (Steam's server time when the client wrote it).
    pub timestamp: u32,
    /// Namespace version this entry was last written in (0 in uploads).
    pub version: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NamespaceData {
    pub namespace: u32,
    pub version: u64,
    /// Versions at or below this were compacted away; a client older than it must start over.
    pub horizon: u64,
    pub entries: Vec<Entry>,
}

// ---- wire format -------------------------------------------------------------------------

fn put_varint(b: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        b.push((v as u8) | 0x80);
        v >>= 7;
    }
    b.push(v as u8);
}

fn put_tag(b: &mut Vec<u8>, field: u32, wire: u8) {
    put_varint(b, (u64::from(field) << 3) | u64::from(wire));
}

fn put_len(b: &mut Vec<u8>, field: u32, data: &[u8]) {
    put_tag(b, field, 2);
    put_varint(b, data.len() as u64);
    b.extend_from_slice(data);
}

fn put_uint(b: &mut Vec<u8>, field: u32, v: u64) {
    put_tag(b, field, 0);
    put_varint(b, v);
}

enum Val<'a> {
    Int(u64),
    Fixed32(u32),
    Bytes(&'a [u8]),
}

struct Reader<'a> {
    b: &'a [u8],
}

fn malformed(what: &str) -> Error {
    Error::AppInfo(format!("cloud config store: malformed {what}"))
}

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Result<u64, Error> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = self.b.split_first().ok_or_else(|| malformed("varint"))?;
            self.b = rest;
            v |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(malformed("varint"))
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.b.len() {
            return Err(malformed("length"));
        }
        let (head, rest) = self.b.split_at(n);
        self.b = rest;
        Ok(head)
    }

    /// Next (field number, value); None at the end.
    fn next(&mut self) -> Result<Option<(u32, Val<'a>)>, Error> {
        if self.b.is_empty() {
            return Ok(None);
        }
        let tag = self.varint()?;
        let field = u32::try_from(tag >> 3).map_err(|_| malformed("tag"))?;
        let val = match tag & 7 {
            0 => Val::Int(self.varint()?),
            1 => {
                self.take(8)?;
                Val::Int(0)
            }
            2 => {
                let n = usize::try_from(self.varint()?).map_err(|_| malformed("length"))?;
                Val::Bytes(self.take(n)?)
            }
            5 => {
                let b = self.take(4)?;
                Val::Fixed32(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            }
            _ => return Err(malformed("wire type")),
        };
        Ok(Some((field, val)))
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn encode_entry(e: &Entry) -> Vec<u8> {
    let mut b = Vec::new();
    put_len(&mut b, 1, e.key.as_bytes());
    if e.deleted {
        put_uint(&mut b, 2, 1);
    } else if let Some(v) = &e.value {
        put_len(&mut b, 3, v.as_bytes());
    }
    put_tag(&mut b, 4, 5);
    b.extend_from_slice(&e.timestamp.to_le_bytes());
    if e.version != 0 {
        put_uint(&mut b, 5, e.version);
    }
    b
}

fn decode_entry(bytes: &[u8]) -> Result<Entry, Error> {
    let mut r = Reader { b: bytes };
    let mut e = Entry::default();
    while let Some((f, v)) = r.next()? {
        match (f, v) {
            (1, Val::Bytes(b)) => e.key = text(b),
            (2, Val::Int(i)) => e.deleted = i != 0,
            (3, Val::Bytes(b)) => e.value = Some(text(b)),
            (4, Val::Fixed32(t)) => e.timestamp = t,
            (5, Val::Int(i)) => e.version = i,
            _ => {}
        }
    }
    if e.deleted {
        e.value = None;
    }
    Ok(e)
}

fn encode_namespace(d: &NamespaceData) -> Vec<u8> {
    let mut b = Vec::new();
    put_uint(&mut b, 1, u64::from(d.namespace));
    put_uint(&mut b, 2, d.version);
    for e in &d.entries {
        put_len(&mut b, 3, &encode_entry(e));
    }
    if d.horizon != 0 {
        put_uint(&mut b, 4, d.horizon);
    }
    b
}

fn decode_namespace(bytes: &[u8]) -> Result<NamespaceData, Error> {
    let mut r = Reader { b: bytes };
    let mut d = NamespaceData::default();
    while let Some((f, v)) = r.next()? {
        match (f, v) {
            (1, Val::Int(i)) => d.namespace = u32::try_from(i).unwrap_or(0),
            (2, Val::Int(i)) => d.version = i,
            (3, Val::Bytes(b)) => d.entries.push(decode_entry(b)?),
            (4, Val::Int(i)) => d.horizon = i,
            _ => {}
        }
    }
    Ok(d)
}

/// `CCloudConfigStore_NamespaceVersion`
fn encode_version(namespace: u32, version: u64) -> Vec<u8> {
    let mut b = Vec::new();
    put_uint(&mut b, 1, u64::from(namespace));
    put_uint(&mut b, 2, version);
    b
}

fn decode_versions(bytes: &[u8]) -> Result<Vec<(u32, u64)>, Error> {
    let mut r = Reader { b: bytes };
    let mut out = Vec::new();
    while let Some((f, v)) = r.next()? {
        if let (1, Val::Bytes(b)) = (f, v) {
            let mut r = Reader { b };
            let (mut ns, mut ver) = (0u32, 0u64);
            while let Some((f, v)) = r.next()? {
                match (f, v) {
                    (1, Val::Int(i)) => ns = u32::try_from(i).unwrap_or(0),
                    (2, Val::Int(i)) => ver = i,
                    _ => {}
                }
            }
            out.push((ns, ver));
        }
    }
    Ok(out)
}

/// `CCloudConfigStore_Download_Request`: everything changed since `version` (0 = all).
pub fn encode_download_request(namespace: u32, version: u64) -> Vec<u8> {
    let mut b = Vec::new();
    put_len(&mut b, 1, &encode_version(namespace, version));
    b
}

pub fn decode_download_response(bytes: &[u8]) -> Result<Vec<NamespaceData>, Error> {
    let mut r = Reader { b: bytes };
    let mut out = Vec::new();
    while let Some((f, v)) = r.next()? {
        if let (1, Val::Bytes(b)) = (f, v) {
            out.push(decode_namespace(b)?);
        }
    }
    Ok(out)
}

/// `CCloudConfigStore_Upload_Request` for one namespace.
pub fn encode_upload_request(namespace: u32, base_version: u64, entries: &[Entry]) -> Vec<u8> {
    let mut b = Vec::new();
    let data = NamespaceData {
        namespace,
        version: base_version,
        horizon: 0,
        entries: entries.to_vec(),
    };
    put_len(&mut b, 1, &encode_namespace(&data));
    b
}

/// `CCloudConfigStore_Upload_Response`: (namespace, new version) pairs.
pub fn decode_upload_response(bytes: &[u8]) -> Result<Vec<(u32, u64)>, Error> {
    decode_versions(bytes)
}

// ---- service calls -------------------------------------------------------------------------

/// A request body encoded above, sent as the service method `NAME`.
macro_rules! raw_request {
    ($ty:ident, $resp:ident, $proto:literal, $method:literal) => {
        #[derive(Debug, Clone, Default, PartialEq)]
        struct $ty {
            body: Vec<u8>,
            special: SpecialFields,
        }

        impl Message for $ty {
            const NAME: &'static str = $proto;
            fn is_initialized(&self) -> bool {
                true
            }
            fn merge_from(&mut self, is: &mut CodedInputStream<'_>) -> protobuf::Result<()> {
                while !is.eof()? {
                    self.body.push(is.read_raw_byte()?);
                }
                Ok(())
            }
            fn compute_size(&self) -> u64 {
                self.body.len() as u64
            }
            fn write_to_with_cached_sizes(
                &self,
                os: &mut CodedOutputStream<'_>,
            ) -> protobuf::Result<()> {
                os.write_raw_bytes(&self.body)
            }
            fn special_fields(&self) -> &SpecialFields {
                &self.special
            }
            fn mut_special_fields(&mut self) -> &mut SpecialFields {
                &mut self.special
            }
            fn new() -> Self {
                Self::default()
            }
            fn default_instance() -> &'static Self {
                static D: $ty = $ty {
                    body: Vec::new(),
                    special: SpecialFields::new(),
                };
                &D
            }
        }

        impl RpcMessage for $ty {
            fn parse(reader: &mut dyn Read) -> protobuf::Result<Self> {
                let mut body = Vec::new();
                reader.read_to_end(&mut body)?;
                Ok(Self {
                    body,
                    special: SpecialFields::new(),
                })
            }
            fn write(&self, writer: &mut dyn Write) -> protobuf::Result<()> {
                Ok(writer.write_all(&self.body)?)
            }
            fn encode_size(&self) -> usize {
                self.body.len()
            }
        }

        impl RpcMethod for $ty {
            const METHOD_NAME: &'static str = $method;
            type Response = $resp;
        }

        /// The raw response body, decoded by the functions above.
        #[derive(Debug)]
        struct $resp(Vec<u8>);

        impl RpcMessage for $resp {
            fn parse(reader: &mut dyn Read) -> protobuf::Result<Self> {
                let mut body = Vec::new();
                reader.read_to_end(&mut body)?;
                Ok(Self(body))
            }
            fn write(&self, writer: &mut dyn Write) -> protobuf::Result<()> {
                Ok(writer.write_all(&self.0)?)
            }
            fn encode_size(&self) -> usize {
                self.0.len()
            }
        }
    };
}

raw_request!(
    DownloadRequest,
    DownloadResponse,
    "CCloudConfigStore_Download_Request",
    "CloudConfigStore.Download#1"
);
raw_request!(
    UploadRequest,
    UploadResponse,
    "CCloudConfigStore_Upload_Request",
    "CloudConfigStore.Upload#1"
);

/// The whole namespace (always a full download, so no local cache can go stale).
pub async fn download(conn: &Connection, namespace: u32) -> Result<NamespaceData, Error> {
    let r = conn
        .service_method(DownloadRequest {
            body: encode_download_request(namespace, 0),
            special: SpecialFields::new(),
        })
        .await?;
    Ok(decode_download_response(&r.0)?
        .into_iter()
        .find(|d| d.namespace == namespace)
        .unwrap_or(NamespaceData {
            namespace,
            ..Default::default()
        }))
}

/// Write `entries` on top of `base_version`; returns the namespace's new version. Fails with
/// eresult 60 (RemoteFileConflict) when the namespace moved on since `base_version`.
pub async fn upload(
    conn: &Connection,
    namespace: u32,
    base_version: u64,
    entries: &[Entry],
) -> Result<u64, Error> {
    let r = conn
        .service_method(UploadRequest {
            body: encode_upload_request(namespace, base_version, entries),
            special: SpecialFields::new(),
        })
        .await?;
    Ok(decode_upload_response(&r.0)?
        .into_iter()
        .find(|(ns, _)| *ns == namespace)
        .map_or(0, |(_, v)| v))
}

/// True for the error Steam gives when an upload raced another client's write.
pub fn is_conflict(e: &Error) -> bool {
    matches!(
        e,
        Error::Net(steam_vent::NetworkError::ApiError(
            steam_vent::EResult::RemoteFileConflict
        ))
    )
}

// ---- collections ---------------------------------------------------------------------------

/// A collection as Steam stores it.
#[derive(Debug, Clone, PartialEq)]
pub struct SteamCollection {
    pub key: String,
    pub id: String,
    pub name: String,
    /// The `added` list: all members of a static collection.
    pub apps: Vec<u32>,
    /// Built from filters (`filterSpec`); its members can't be worked out here.
    pub dynamic: bool,
    pub timestamp: u32,
    /// The whole JSON object, so fields we don't know survive a rewrite.
    pub raw: serde_json::Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Collections {
    /// Namespace version these came from (the base for an upload).
    pub version: u64,
    /// Live collections by key.
    pub collections: BTreeMap<String, SteamCollection>,
    /// Keys Steam lists as deleted.
    pub deleted: BTreeSet<String>,
    /// Newest timestamp of any key in the namespace; new writes must be later.
    pub latest_timestamp: u32,
}

/// Pull the collections out of namespace 1. Values that aren't a JSON object with a string `id`
/// and a non-empty `name` are skipped (the Steam client ignores those too).
pub fn parse(ns: &NamespaceData) -> Collections {
    let mut out = Collections {
        version: ns.version,
        ..Default::default()
    };
    for e in &ns.entries {
        out.latest_timestamp = out.latest_timestamp.max(e.timestamp);
        if !e.key.starts_with(KEY_PREFIX) {
            continue;
        }
        if e.deleted {
            out.deleted.insert(e.key.clone());
            continue;
        }
        let Some(raw) = e
            .value
            .as_deref()
            .and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok())
            .filter(|v| v.is_object())
        else {
            continue;
        };
        let id = raw.get("id").and_then(|v| v.as_str()).unwrap_or_default();
        let name = raw.get("name").and_then(|v| v.as_str()).unwrap_or_default();
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let apps = raw
            .get("added")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_u64().and_then(|n| u32::try_from(n).ok()))
                    .collect()
            })
            .unwrap_or_default();
        out.collections.insert(
            e.key.clone(),
            SteamCollection {
                key: e.key.clone(),
                id: id.to_string(),
                name: name.to_string(),
                apps,
                dynamic: raw.get("filterSpec").is_some_and(|f| !f.is_null()),
                timestamp: e.timestamp,
                raw,
            },
        );
    }
    out
}

/// Download and parse the user's collections.
pub async fn fetch(conn: &Connection) -> Result<Collections, Error> {
    Ok(parse(&download(conn, NS_USER_COLLECTIONS).await?))
}

/// The key a collection id is stored under (the client escapes `%` and `/`).
pub fn key_for_id(id: &str) -> String {
    let mut k = String::from(KEY_PREFIX);
    for c in id.chars() {
        match c {
            '%' => k.push_str("**"),
            '/' => k.push_str("*+"),
            c => k.push(c),
        }
    }
    k
}

/// A fresh collection id like the client's (`uc-` and 12 characters), without `/`, `+` or `%`.
pub fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut id = String::from("uc-");
    for i in 0..2u8 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(nanos);
        h.write_u8(i);
        let mut x = h.finish();
        for _ in 0..6 {
            id.push(char::from(ALPHABET[(x % 62) as usize]));
            x /= 62;
        }
    }
    id
}

/// The JSON for a collection with this name and these apps. Starts from `raw` (the value Steam
/// had) so unknown fields are kept; apps now present are dropped from `removed`.
pub fn collection_value(
    raw: Option<&serde_json::Value>,
    id: &str,
    name: &str,
    apps: &[u32],
) -> String {
    use serde_json::{json, Value};
    let mut obj = raw.and_then(|r| r.as_object().cloned()).unwrap_or_default();
    obj.entry("id").or_insert_with(|| json!(id));
    obj.insert("name".into(), json!(name));
    obj.insert("added".into(), json!(apps));
    let removed: Vec<Value> = obj
        .get("removed")
        .and_then(|r| r.as_array())
        .map(|a| {
            a.iter()
                .filter(|x| {
                    !x.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .is_some_and(|n| apps.contains(&n))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    obj.insert("removed".into(), Value::Array(removed));
    Value::Object(obj).to_string()
}

/// A write that sets `key` to `value`.
pub fn put(key: &str, value: String, timestamp: u32) -> Entry {
    Entry {
        key: key.to_string(),
        value: Some(value),
        deleted: false,
        timestamp,
        version: 0,
    }
}

/// A write that deletes `key`.
pub fn delete(key: &str, timestamp: u32) -> Entry {
    Entry {
        key: key.to_string(),
        value: None,
        deleted: true,
        timestamp,
        version: 0,
    }
}

/// Timestamp for new writes: now, but always after every entry already there.
pub fn write_timestamp(latest: u32, now: u32) -> u32 {
    now.max(latest.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped like a real namespace-1 download (values as the Steam client writes them).
    fn sample() -> NamespaceData {
        let e = |key: &str, value: &str, ts: u32, v: u64| Entry {
            key: key.into(),
            value: Some(value.into()),
            deleted: false,
            timestamp: ts,
            version: v,
        };
        NamespaceData {
            namespace: 1,
            version: 1082,
            horizon: 0,
            entries: vec![
                e(
                    "showcases.0",
                    r#"{"nShowcaseId":0,"strCollectionId":"type-games","eSortBy":1,"bExpanded":true}"#,
                    1704173397,
                    1,
                ),
                e(
                    FAVORITE_KEY,
                    r#"{"id":"favorite","name":"Favorites","added":[1687950],"removed":[]}"#,
                    1792843340,
                    1051,
                ),
                e(
                    HIDDEN_KEY,
                    r#"{"id":"hidden","name":"Hidden","added":[698780,2000040],"removed":[]}"#,
                    1794631782,
                    1073,
                ),
                e(
                    "user-collections.uc-63Kdn0vgXovU",
                    r#"{"id":"uc-63Kdn0vgXovU","name":"Co-op","added":[203160,1222140],"removed":[]}"#,
                    1791874020,
                    1037,
                ),
                e(
                    "user-collections.uc-fw297+KMbFoH",
                    r#"{"id":"uc-fw297+KMbFoH","name":"Shooters","added":[10],"removed":[20],"filterSpec":{"nFormatVersion":2,"strSearchText":"","filterGroups":[]}}"#,
                    1790000000,
                    1000,
                ),
                e("user-collections.uc-bad", "not json", 1700000000, 5),
                e("collection-bootstrap-complete", "true", 1795000000, 1),
                Entry {
                    key: "user-collections.uc-HEy7Vjd8gC45".into(),
                    value: None,
                    deleted: true,
                    timestamp: 1773294502,
                    version: 654,
                },
            ],
        }
    }

    #[test]
    fn wire_roundtrip() {
        let ns = sample();
        let mut resp = Vec::new();
        put_len(&mut resp, 1, &encode_namespace(&ns));
        let back = decode_download_response(&resp).unwrap();
        assert_eq!(back, vec![ns]);
    }

    #[test]
    fn download_request_bytes() {
        // versions { enamespace: 1, version: 0 }
        assert_eq!(
            encode_download_request(1, 0),
            vec![0x0a, 0x04, 0x08, 0x01, 0x10, 0x00]
        );
        // version 1082 = varint ba 08
        assert_eq!(
            encode_download_request(1, 1082),
            vec![0x0a, 0x05, 0x08, 0x01, 0x10, 0xba, 0x08]
        );
    }

    #[test]
    fn upload_request_bytes() {
        let b = encode_upload_request(1, 7, &[delete("k", 0x01020304)]);
        // data { enamespace 1, version 7, entries { key "k", is_deleted true, timestamp } }
        assert_eq!(
            b,
            vec![
                0x0a, 0x10, 0x08, 0x01, 0x10, 0x07, 0x1a, 0x0a, 0x0a, 0x01, b'k', 0x10, 0x01, 0x25,
                0x04, 0x03, 0x02, 0x01
            ]
        );
        let ns = decode_download_response(&b).unwrap();
        assert_eq!(ns[0].entries[0].key, "k");
        assert!(ns[0].entries[0].deleted);
        assert_eq!(ns[0].entries[0].timestamp, 0x01020304);
    }

    #[test]
    fn upload_response_versions() {
        let mut b = Vec::new();
        put_len(&mut b, 1, &encode_version(1, 1090));
        assert_eq!(decode_upload_response(&b).unwrap(), vec![(1, 1090)]);
    }

    #[test]
    fn decoder_skips_unknown_and_rejects_truncated() {
        let mut b = Vec::new();
        put_uint(&mut b, 9, 5); // unknown varint
        put_tag(&mut b, 10, 1); // unknown fixed64
        b.extend_from_slice(&[0; 8]);
        put_len(&mut b, 1, &encode_namespace(&NamespaceData::default()));
        assert_eq!(decode_download_response(&b).unwrap().len(), 1);
        assert!(decode_download_response(&[0x0a, 0x05, 0x08]).is_err());
    }

    #[test]
    fn parse_sample() {
        let c = parse(&sample());
        assert_eq!(c.version, 1082);
        assert_eq!(c.latest_timestamp, 1795000000);
        assert_eq!(c.collections.len(), 4);
        assert_eq!(c.collections[FAVORITE_KEY].apps, vec![1687950]);
        assert_eq!(c.collections[HIDDEN_KEY].apps, vec![698780, 2000040]);
        let coop = &c.collections["user-collections.uc-63Kdn0vgXovU"];
        assert_eq!(coop.name, "Co-op");
        assert!(!coop.dynamic);
        assert!(c.collections["user-collections.uc-fw297+KMbFoH"].dynamic);
        assert!(!c.collections.contains_key("user-collections.uc-bad"));
        assert!(c.deleted.contains("user-collections.uc-HEy7Vjd8gC45"));
    }

    #[test]
    fn value_keeps_unknown_fields() {
        let raw: serde_json::Value = serde_json::from_str(
            r#"{"id":"uc-x","name":"Old","added":[1],"removed":[2,3],"color":"red"}"#,
        )
        .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&collection_value(Some(&raw), "ignored", "New", &[1, 2])).unwrap();
        assert_eq!(v["id"], "uc-x");
        assert_eq!(v["name"], "New");
        assert_eq!(v["added"], serde_json::json!([1, 2]));
        assert_eq!(v["removed"], serde_json::json!([3]));
        assert_eq!(v["color"], "red");
        let fresh: serde_json::Value =
            serde_json::from_str(&collection_value(None, "uc-y", "RPG", &[5])).unwrap();
        assert_eq!(
            fresh,
            serde_json::json!({"id":"uc-y","name":"RPG","added":[5],"removed":[]})
        );
    }

    #[test]
    fn ids_and_keys() {
        let a = new_id();
        assert_eq!(a.len(), 15);
        assert!(a.starts_with("uc-"));
        assert!(a[3..].chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, new_id());
        assert_eq!(key_for_id("uc-a/b%c"), "user-collections.uc-a*+b**c");
        assert_eq!(key_for_id("favorite"), FAVORITE_KEY);
    }

    #[test]
    fn timestamps_move_forward() {
        assert_eq!(write_timestamp(100, 50), 101);
        assert_eq!(write_timestamp(100, 500), 500);
    }
}
