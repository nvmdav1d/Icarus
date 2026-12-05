//! Steam Cloud: list, download, upload and delete a game's remote files through the `Cloud` service.
//! A cloud file's full name is its path prefix plus its file name. Plain names (`cfg/config.cfg`) are
//! files a game saves through ISteamRemoteStorage; names starting with a `%Root%` token
//! (`%WinSavedGames%Game/save.dat`) are Auto-Cloud files that live in a Windows folder.
use crate::content::Error;
use sha1::{Digest, Sha1};
use steam_vent::{Connection, ConnectionTrait};
use steam_vent_proto::steammessages_cloud_steamclient::{
    CCloud_BeginAppUploadBatch_Request, CCloud_ClientBeginFileUpload_Request,
    CCloud_ClientCommitFileUpload_Request, CCloud_ClientDeleteFile_Request,
    CCloud_ClientFileDownload_Request, CCloud_CompleteAppUploadBatch_Request,
    CCloud_GetAppFileChangelist_Request,
};

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteFile {
    pub name: String,
    pub sha: Vec<u8>,
    /// Unix seconds.
    pub time: u64,
    pub size: u32,
    /// True when Steam lists the file as deleted or forgotten.
    pub deleted: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Changelist {
    pub change_number: u64,
    pub files: Vec<RemoteFile>,
}

/// Split `%Root%rest` into (root, rest). A plain name has no root.
pub fn split_root(name: &str) -> (Option<&str>, &str) {
    match name.strip_prefix('%').and_then(|r| r.split_once('%')) {
        Some((root, rest)) => (Some(root), rest),
        None => (None, name),
    }
}

/// The part of a name after any `%Root%` must be a safe relative path.
pub fn safe_name(n: &str) -> bool {
    let rest = split_root(n).1;
    !rest.is_empty()
        && !rest.starts_with('/')
        && !rest.contains('\\')
        && !rest.contains(':')
        && rest.split('/').all(|c| !c.is_empty() && c != "..")
}

/// Files that changed since `since` (0 = everything).
pub async fn changelist(conn: &Connection, appid: u32, since: u64) -> Result<Changelist, Error> {
    let r = conn
        .service_method(CCloud_GetAppFileChangelist_Request {
            appid: Some(appid),
            synced_change_number: Some(since),
            ..Default::default()
        })
        .await?;
    let files = r
        .files
        .iter()
        .map(|f| {
            let prefix = r
                .path_prefixes
                .get(f.path_prefix_index() as usize)
                .map(String::as_str)
                .unwrap_or("");
            RemoteFile {
                name: format!("{prefix}{}", f.file_name()),
                sha: f.sha_file().to_vec(),
                time: f.time_stamp(),
                size: f.raw_file_size(),
                // persist_state: 0 persisted, 1 forgotten, 2 deleted
                deleted: f.persist_state.map(|p| p.value()).unwrap_or(0) != 0,
            }
        })
        .filter(|f| safe_name(&f.name))
        .collect();
    Ok(Changelist {
        change_number: r.current_change_number(),
        files,
    })
}

fn header_map(h: impl Iterator<Item = (String, String)>) -> Vec<(String, String)> {
    h.collect()
}

/// Download one file's contents.
pub async fn download(
    conn: &Connection,
    http: &reqwest::Client,
    appid: u32,
    name: &str,
) -> Result<Vec<u8>, Error> {
    let r = conn
        .service_method(CCloud_ClientFileDownload_Request {
            appid: Some(appid),
            filename: Some(name.to_string()),
            ..Default::default()
        })
        .await?;
    let scheme = if r.use_https() { "https" } else { "http" };
    let url = format!("{scheme}://{}{}", r.url_host(), r.url_path());
    let mut req = http.get(url);
    for (k, v) in header_map(
        r.request_headers
            .iter()
            .map(|h| (h.name().to_string(), h.value().to_string())),
    ) {
        req = req.header(k, v);
    }
    let bytes = req
        .send()
        .await
        .and_then(|x| x.error_for_status())
        .map_err(|e| Error::AppInfo(format!("cloud download: {e}")))?
        .bytes()
        .await
        .map_err(|e| Error::AppInfo(format!("cloud download: {e}")))?;
    // When the stored size differs from the real size, the blob is compressed.
    let data = if r.file_size() != r.raw_file_size() {
        inflate(&bytes, r.raw_file_size() as usize)?
    } else {
        bytes.to_vec()
    };
    if !r.sha_file().is_empty() && Sha1::digest(&data).as_slice() != r.sha_file() {
        return Err(Error::AppInfo(format!(
            "cloud file {name} failed its SHA-1 check"
        )));
    }
    Ok(data)
}

fn inflate(b: &[u8], want: usize) -> Result<Vec<u8>, Error> {
    use std::io::Read;
    let mut out = Vec::with_capacity(want);
    // zip container (what Steam sends for compressed files), else raw zlib
    if b.starts_with(b"PK") {
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(b))
            .map_err(|e| Error::AppInfo(e.to_string()))?;
        z.by_index(0)
            .map_err(|e| Error::AppInfo(e.to_string()))?
            .read_to_end(&mut out)
            .map_err(|e| Error::AppInfo(e.to_string()))?;
    } else {
        flate2::read::ZlibDecoder::new(b)
            .read_to_end(&mut out)
            .map_err(|e| Error::AppInfo(e.to_string()))?;
    }
    Ok(out)
}

/// Upload (and/or delete) files in one batch. `files` are (name, bytes, unix time).
pub async fn upload(
    conn: &Connection,
    http: &reqwest::Client,
    appid: u32,
    files: &[(String, Vec<u8>, u64)],
    deletes: &[String],
) -> Result<(), Error> {
    let begin = conn
        .service_method(CCloud_BeginAppUploadBatch_Request {
            appid: Some(appid),
            machine_name: Some("steamac".into()),
            files_to_upload: files.iter().map(|f| f.0.clone()).collect(),
            files_to_delete: deletes.to_vec(),
            client_id: Some(0x5445_414d_4143),
            app_build_id: Some(0),
            ..Default::default()
        })
        .await?;
    let batch = begin.batch_id();
    let mut result = 1u32; // OK
    for (name, data, time) in files {
        if let Err(e) = upload_one(conn, http, appid, batch, name, data, *time).await {
            tracing::warn!(error = %e, name, "cloud upload failed");
            result = 2;
        }
    }
    for name in deletes {
        let r = conn
            .service_method(CCloud_ClientDeleteFile_Request {
                appid: Some(appid),
                filename: Some(name.clone()),
                is_explicit_delete: Some(true),
                upload_batch_id: Some(batch),
                ..Default::default()
            })
            .await;
        if r.is_err() {
            result = 2;
        }
    }
    conn.service_method(CCloud_CompleteAppUploadBatch_Request {
        appid: Some(appid),
        batch_id: Some(batch),
        batch_eresult: Some(result),
        ..Default::default()
    })
    .await?;
    if result == 1 {
        Ok(())
    } else {
        Err(Error::AppInfo("some cloud files failed to upload".into()))
    }
}

async fn upload_one(
    conn: &Connection,
    http: &reqwest::Client,
    appid: u32,
    batch: u64,
    name: &str,
    data: &[u8],
    time: u64,
) -> Result<(), Error> {
    let sha = Sha1::digest(data).to_vec();
    let begin = conn
        .service_method(CCloud_ClientBeginFileUpload_Request {
            appid: Some(appid),
            file_size: Some(data.len() as u32),
            raw_file_size: Some(data.len() as u32),
            file_sha: Some(sha.clone()),
            time_stamp: Some(time),
            filename: Some(name.to_string()),
            platforms_to_sync: Some(0xFFFF_FFFF),
            can_encrypt: Some(false),
            upload_batch_id: Some(batch),
            ..Default::default()
        })
        .await?;
    let mut ok = true;
    for b in &begin.block_requests {
        let scheme = if b.use_https() { "https" } else { "http" };
        let url = format!("{scheme}://{}{}", b.url_host(), b.url_path());
        let (off, len) = (b.block_offset() as usize, b.block_length() as usize);
        let body = data
            .get(off..(off + len).min(data.len()))
            .unwrap_or(&[])
            .to_vec();
        let mut req = if b.http_method() == 1 {
            http.get(&url)
        } else {
            http.put(&url)
        };
        for h in &b.request_headers {
            req = req.header(h.name(), h.value());
        }
        let sent = req
            .body(body)
            .send()
            .await
            .and_then(|r| r.error_for_status());
        if sent.is_err() {
            ok = false;
            break;
        }
    }
    let commit = conn
        .service_method(CCloud_ClientCommitFileUpload_Request {
            transfer_succeeded: Some(ok),
            appid: Some(appid),
            file_sha: Some(sha),
            filename: Some(name.to_string()),
            ..Default::default()
        })
        .await?;
    if ok && commit.file_committed() {
        Ok(())
    } else {
        Err(Error::AppInfo(format!("cloud commit refused for {name}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() {
        for ok in ["save.dat", "saves/slot1.dat", "a b/c.txt"] {
            assert!(safe_name(ok), "{ok}");
        }
        for bad in [
            "",
            "/etc/x",
            "../x",
            "a/../b",
            "a//b",
            "C:x",
            "a\\b",
            "%WinSavedGames%../x",
            "%WinSavedGames%",
        ] {
            assert!(!safe_name(bad), "{bad}");
        }
        assert!(safe_name(
            "%WinSavedGames%CD Projekt Red/Cyberpunk 2077/AutoSave-0/sav.dat"
        ));
    }

    #[test]
    fn splits_roots() {
        assert_eq!(
            split_root("%WinSavedGames%A/b.sav"),
            (Some("WinSavedGames"), "A/b.sav")
        );
        assert_eq!(split_root("cfg/config.cfg"), (None, "cfg/config.cfg"));
        assert_eq!(split_root("%broken"), (None, "%broken"));
    }
}
