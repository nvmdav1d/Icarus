//! Download queue and update detection.
//!
//! One download runs at a time. `Command::Install` adds a game to the end of the queue and
//! starts it right away when nothing else runs; the rest wait in order.
//!
//! States while waiting: a game that is not installed (or only partly) shows
//! `InstallState::Paused { done, total }` (no bytes flow, Install would continue it); an
//! installed game waiting for its update stays `Installed` and playable until its turn.
//! The UI tells "waiting" from "paused" by the game's position in `Event::Queue`.
//!
//! Pause takes the game out of the queue (it stays Paused) and starts the next one.
//!
//! The order lives in `<support>/queue.json`. After a restart the order is restored but
//! nothing starts by itself: the next Install (of any game) starts that game, and when it
//! ends the queue carries on in order.
use crate::store::{write_atomic, InstallRec};
use crate::Error;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use steam::steam_vent::{Connection, ConnectionTrait};
use steam_vent_proto::steammessages_clientserver_appinfo::{
    cmsg_client_picsproduct_info_request, CMsgClientPICSAccessTokenRequest,
    CMsgClientPICSAccessTokenResponse, CMsgClientPICSProductInfoRequest,
    CMsgClientPICSProductInfoResponse,
};

const FILE: &str = "queue.json";

/// What an installed game looked like before its update started, so a cancelled update can
/// go back to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prior {
    pub rec: InstallRec,
    /// (depot, manifest) installed when the update started.
    pub depots: Vec<(u32, u64)>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Queue {
    /// Download order. The running download, if any, is first.
    pub order: Vec<u32>,
    /// Updates in progress, by app.
    pub prior: BTreeMap<u32, Prior>,
    /// The running download.
    #[serde(skip)]
    pub active: Option<u32>,
    /// Downloads being cancelled: their end is handled by the cancel, not the queue.
    #[serde(skip)]
    pub cancelling: HashSet<u32>,
}

impl Queue {
    /// Position in the queue, 0 = first.
    #[cfg(test)]
    pub fn position(&self, appid: u32) -> Option<usize> {
        self.order.iter().position(|&x| x == appid)
    }

    pub fn load(dir: &Path) -> Self {
        let mut q: Queue = std::fs::read(dir.join(FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut seen = HashSet::new();
        q.order.retain(|id| seen.insert(*id));
        q
    }

    pub fn save(&self, dir: &Path) -> Result<(), Error> {
        let b = serde_json::to_vec_pretty(self).map_err(|e| Error::Other(e.to_string()))?;
        write_atomic(&dir.join(FILE), &b)
    }

    /// Queue `appid` (kept where it is if already queued). Returns it when it should start
    /// now, i.e. nothing else is running; it then moves to the front.
    pub fn request(&mut self, appid: u32) -> Option<u32> {
        if self.active.is_some() {
            if !self.order.contains(&appid) {
                self.order.push(appid);
            }
            return None;
        }
        self.order.retain(|&x| x != appid);
        self.order.insert(0, appid);
        self.active = Some(appid);
        Some(appid)
    }

    /// The running download ended (done, paused, failed or cancelled): drop it and return the
    /// next one to start, which becomes the running one.
    pub fn finished(&mut self, appid: u32) -> Option<u32> {
        self.order.retain(|&x| x != appid);
        if self.active == Some(appid) {
            self.active = self.order.first().copied();
            return self.active;
        }
        None
    }

    /// Stop running the queue without dropping anything (e.g. signed out).
    pub fn halt(&mut self) {
        self.active = None;
    }

    /// Take a waiting game out of the queue. The running one is left alone (stop it first).
    /// True if it was waiting.
    pub fn remove_waiting(&mut self, appid: u32) -> bool {
        if self.active == Some(appid) || !self.order.contains(&appid) {
            return false;
        }
        self.order.retain(|&x| x != appid);
        true
    }

    /// Move a waiting game `delta` places (negative = sooner). The running download stays
    /// first. True if the order changed.
    pub fn move_by(&mut self, appid: u32, delta: i32) -> bool {
        let first = usize::from(self.active.is_some());
        let Some(i) = self.order.iter().position(|&x| x == appid) else {
            return false;
        };
        if i < first || self.order.len() <= first {
            return false;
        }
        let last = self.order.len() - 1;
        let to = (i as i64 + i64::from(delta)).clamp(first as i64, last as i64) as usize;
        if to == i {
            return false;
        }
        let id = self.order.remove(i);
        self.order.insert(to, id);
        true
    }
}

/// Installed games whose build is older than Steam's public build, sorted.
/// `installed` is (appid, installed build id); `latest` the public branch build ids.
pub fn outdated(installed: &[(u32, u64)], latest: &HashMap<u32, u64>) -> Vec<u32> {
    let mut v: Vec<u32> = installed
        .iter()
        .filter(|(id, b)| latest.get(id).is_some_and(|l| *l != 0 && l > b))
        .map(|(id, _)| *id)
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Public branch build id per app, from PICS, 50 apps per request. Apps Steam does not
/// answer for are left out.
pub async fn build_ids(conn: &Connection, appids: &[u32]) -> HashMap<u32, u64> {
    let mut out = HashMap::new();
    for chunk in appids.chunks(50) {
        let tok = match conn
            .job::<_, CMsgClientPICSAccessTokenResponse>(CMsgClientPICSAccessTokenRequest {
                appids: chunk.to_vec(),
                ..Default::default()
            })
            .await
        {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "update check: access tokens failed");
                continue;
            }
        };
        let apps = chunk
            .iter()
            .map(|&id| cmsg_client_picsproduct_info_request::AppInfo {
                appid: Some(id),
                access_token: tok
                    .app_access_tokens
                    .iter()
                    .find(|t| t.appid() == id)
                    .map(|t| t.access_token()),
                ..Default::default()
            })
            .collect();
        let rsp = match conn
            .job::<_, CMsgClientPICSProductInfoResponse>(CMsgClientPICSProductInfoRequest {
                apps,
                single_response: Some(true),
                ..Default::default()
            })
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "update check: app info failed");
                continue;
            }
        };
        for a in &rsp.apps {
            let Some(buf) = a.buffer.as_deref() else {
                continue;
            };
            if let Some(b) = public_build(&String::from_utf8_lossy(buf)) {
                out.insert(a.appid(), b);
            }
        }
    }
    out
}

/// `depots/branches/public/buildid` from an app's PICS text, as `steam::content` reads it.
fn public_build(vdf: &str) -> Option<u64> {
    steam::content::parse_app_info(vdf)
        .ok()
        .map(|i| i.build_id)
        .filter(|&b| b != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(build_id: u64) -> InstallRec {
        InstallRec {
            dir: "/g/x".into(),
            name: "X".into(),
            launch: vec![],
            build_id,
            size: 10,
            complete: true,
            os: steam::content::OS_WINDOWS,
        }
    }

    #[test]
    fn one_runs_rest_wait_in_order() {
        let mut q = Queue::default();
        assert_eq!(q.request(1), Some(1));
        assert_eq!(q.request(2), None);
        assert_eq!(q.request(3), None);
        assert_eq!(q.request(2), None, "already queued: stays put");
        assert_eq!(q.order, [1, 2, 3]);
        assert_eq!(q.finished(1), Some(2));
        assert_eq!(q.active, Some(2));
        assert_eq!(q.order, [2, 3]);
        assert_eq!(q.finished(2), Some(3));
        assert_eq!(q.finished(3), None);
        assert!(q.order.is_empty() && q.active.is_none());
        // Ending something that is not running starts nothing.
        q.request(5);
        q.request(6);
        assert_eq!(q.finished(6), None);
        assert_eq!(q.order, [5]);
    }

    #[test]
    fn pause_then_resume_goes_to_the_back() {
        let mut q = Queue::default();
        q.request(1);
        q.request(2);
        // Pause of the running one: it leaves, the next starts.
        assert_eq!(q.finished(1), Some(2));
        assert_eq!(q.request(1), None);
        assert_eq!(q.order, [2, 1]);
        // Pause of a waiting one.
        assert!(q.remove_waiting(1));
        assert!(!q.remove_waiting(2), "the running one is not removed");
        assert_eq!(q.order, [2]);
    }

    #[test]
    fn moves_only_waiting_items() {
        let mut q = Queue::default();
        for id in [1, 2, 3, 4] {
            q.request(id);
        }
        assert!(!q.move_by(1, 2), "running stays first");
        assert!(q.move_by(4, -1));
        assert_eq!(q.order, [1, 2, 4, 3]);
        assert!(q.move_by(3, -10), "clamped behind the running one");
        assert_eq!(q.order, [1, 3, 2, 4]);
        assert!(q.move_by(3, 10));
        assert_eq!(q.order, [1, 2, 4, 3]);
        assert!(!q.move_by(3, 1), "already last");
        assert!(!q.move_by(9, 1), "not queued");
        // Nothing running (after a restart): every item can move to the front.
        q.halt();
        assert!(q.move_by(3, -5));
        assert_eq!(q.order, [3, 1, 2, 4]);
        assert_eq!(q.position(2), Some(2));
    }

    #[test]
    fn restart_restores_order_but_starts_nothing() {
        let t = tempfile::tempdir().unwrap();
        let mut q = Queue::default();
        q.request(7);
        q.request(8);
        q.request(9);
        q.prior.insert(
            8,
            Prior {
                rec: rec(3),
                depots: vec![(81, 5)],
            },
        );
        q.cancelling.insert(7);
        q.save(t.path()).unwrap();
        let mut back = Queue::load(t.path());
        assert_eq!(back.order, [7, 8, 9]);
        assert_eq!(back.prior, q.prior);
        assert!(back.active.is_none() && back.cancelling.is_empty());
        // The next Install starts the game asked for; the others follow in order.
        assert_eq!(back.request(9), Some(9));
        assert_eq!(back.order, [9, 7, 8]);
        assert_eq!(back.finished(9), Some(7));
        assert!(Queue::load(&t.path().join("missing")).order.is_empty());
    }

    #[test]
    fn update_only_when_steam_is_newer() {
        let latest = HashMap::from([(1, 100), (2, 100), (3, 0), (5, 90)]);
        let installed = [(5, 100), (2, 100), (1, 99), (3, 7), (4, 1)];
        // 1 is older; 2 is current; 3 Steam sent no build; 4 unknown; 5 ahead (beta).
        assert_eq!(outdated(&installed, &latest), vec![1]);
    }

    #[test]
    fn reads_public_build() {
        let vdf = r#""appinfo" { "appid" "5" "common" { "name" "G" }
            "depots" { "51" { "manifests" { "public" { "gid" "1" } } }
            "branches" { "public" { "buildid" "4242" } "beta" { "buildid" "9999" } } } }"#;
        assert_eq!(public_build(vdf), Some(4242));
        assert_eq!(public_build("garbage {"), None);
    }
}
