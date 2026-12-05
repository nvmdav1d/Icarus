//! Presence and friends: our online status, the friends list with live persona states, the
//! game we are playing, and keeping the CM connection alive (reconnecting when it dies).
//!
//! One supervisor task per signed-in session owns the connection's lifetime: it runs the friends
//! session on the current connection, checks it every minute, and when it is dead reconnects with
//! the saved refresh token. Signing in again replaces the supervisor, so there is never more than
//! one reconnect loop.
use crate::{store, Event, Friend};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use steam::social::{self as ss, Incoming, Persona};
use steam::steam_vent::{Connection, ServerList};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How often the connection is checked.
const CHECK_EVERY: Duration = Duration::from_secs(60);

/// Wait before reconnect attempt `n` (0-based): 5 s, 10 s, 30 s, then every 60 s.
pub(crate) fn backoff(n: u32) -> Duration {
    Duration::from_secs(match n {
        0 => 5,
        1 => 10,
        2 => 30,
        _ => 60,
    })
}

type OnConn = Box<dyn Fn(Connection) + Send + Sync>;

#[derive(Default)]
struct State {
    me: u64,
    /// Steam ids on the friends list.
    ids: HashSet<u64>,
    /// Latest persona info per user (friends and anyone else Steam told us about).
    known: HashMap<u64, Friend>,
    /// Games we run now: appid -> process id (0 unknown).
    playing: BTreeMap<u32, u32>,
    /// Prefs.persona_state.
    persona: u8,
    /// App names for friends' games: the library, then PICS lookups ("" = being looked up).
    names: HashMap<u32, String>,
    /// The live connection, None while reconnecting.
    conn: Option<Connection>,
    task: Option<JoinHandle<()>>,
    last_sent: Option<Vec<Friend>>,
}

pub(crate) struct Social {
    ev: async_channel::Sender<Event>,
    st: Mutex<State>,
    /// Called with each new connection after a reconnect, so the rest of the engine uses it.
    on_conn: Mutex<Option<OnConn>>,
    /// Check the connection now (instead of waiting for the next minute).
    check: Notify,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Social {
    pub(crate) fn new(ev: async_channel::Sender<Event>) -> Arc<Self> {
        Arc::new(Social {
            ev,
            st: Mutex::new(State {
                persona: 1,
                ..Default::default()
            }),
            on_conn: Mutex::new(None),
            check: Notify::new(),
        })
    }

    fn emit(&self, e: Event) {
        let _ = self.ev.try_send(e);
    }

    pub(crate) fn set_on_reconnect(&self, f: impl Fn(Connection) + Send + Sync + 'static) {
        *lock(&self.on_conn) = Some(Box::new(f));
    }

    /// A session started on `conn`: go online, load friends, and watch the connection.
    pub(crate) fn attach(self: &Arc<Self>, conn: Connection, persona: u8) {
        // Listen right away: the friends list arrives unsolicited just after logon.
        let first = ss::listen(&conn);
        let mut names: HashMap<u32, String> = store::load_library(&store::support())
            .into_iter()
            .map(|g| (g.appid, g.name))
            .collect();
        let mut st = lock(&self.st);
        if let Some(t) = st.task.take() {
            t.abort();
        }
        names.extend(st.names.drain().filter(|(_, n)| !n.is_empty()));
        *st = State {
            me: conn.steam_id().steam64(),
            persona,
            names,
            playing: std::mem::take(&mut st.playing),
            conn: Some(conn.clone()),
            ..Default::default()
        };
        st.task = Some(tokio::spawn(self.clone().supervise(conn, first)));
        drop(st);
        self.emit(Event::Online(true));
    }

    /// Signed out: stop everything and forget the friends.
    pub(crate) fn detach(&self) {
        let mut st = lock(&self.st);
        if let Some(t) = st.task.take() {
            t.abort();
        }
        *st = State {
            persona: st.persona,
            ..Default::default()
        };
        drop(st);
        self.emit(Event::Friends(Vec::new()));
    }

    fn conn(&self) -> Option<Connection> {
        lock(&self.st).conn.clone()
    }

    /// Command::SetPersonaState. Sent now if connected, and again after every reconnect.
    pub(crate) fn set_persona(self: &Arc<Self>, state: u8) {
        lock(&self.st).persona = state;
        if let Some(conn) = self.conn() {
            let me = self.clone();
            tokio::spawn(async move {
                if let Err(e) = ss::change_status(&conn, ss::status_to_send(state)).await {
                    tracing::warn!(error = %e, "change status failed");
                    me.check.notify_one();
                }
            });
        }
    }

    /// Command::Friends: send the list again and ask Steam for fresh persona states.
    pub(crate) fn refresh(self: &Arc<Self>) {
        let ids: Vec<u64> = {
            let mut st = lock(&self.st);
            st.last_sent = None;
            st.ids.iter().copied().collect()
        };
        self.flush();
        if let Some(conn) = self.conn() {
            let me = self.clone();
            tokio::spawn(async move {
                if ss::request_personas(&conn, &ids).await.is_err() {
                    me.check.notify_one();
                }
            });
        }
    }

    /// A Steam game started (pid 0 if unknown) or stopped (None). Steam shows it on the profile
    /// and counts playtime.
    pub(crate) fn playing(self: &Arc<Self>, appid: u32, pid: Option<u32>) {
        let (games, conn) = {
            let mut st = lock(&self.st);
            match pid {
                Some(p) => st.playing.insert(appid, p),
                None => st.playing.remove(&appid),
            };
            (games_of(&st.playing), st.conn.clone())
        };
        if let Some(conn) = conn {
            let me = self.clone();
            tokio::spawn(async move {
                if let Err(e) = ss::games_played(&conn, &games).await {
                    tracing::warn!(error = %e, "games played failed");
                    me.check.notify_one();
                }
            });
        }
    }

    // ---- the supervisor --------------------------------------------------------------------

    async fn supervise(
        self: Arc<Self>,
        mut conn: Connection,
        mut first: (tokio::sync::mpsc::UnboundedReceiver<Incoming>, ss::Listener),
    ) {
        loop {
            self.session(&conn, first).await;
            tracing::warn!("Steam connection lost; reconnecting");
            lock(&self.st).conn = None;
            self.emit(Event::Online(false));
            let Some(c) = self.reconnect().await else {
                return;
            };
            conn = c;
            first = ss::listen(&conn);
            if let Some(f) = lock(&self.on_conn).as_ref() {
                f(conn.clone());
            }
            lock(&self.st).conn = Some(conn.clone());
            tracing::info!("Steam connection back");
            self.emit(Event::Online(true));
        }
    }

    /// New connection with the saved token, backing off between tries. None if signed out.
    async fn reconnect(&self) -> Option<Connection> {
        let mut n = 0;
        loop {
            tokio::time::sleep(backoff(n)).await;
            n = n.saturating_add(1);
            let (account, token) = match steam::load_token() {
                Ok(Some(t)) => t,
                Ok(None) => return None,
                Err(e) => {
                    tracing::warn!(error = %e, "reconnect: could not read the saved sign-in");
                    continue;
                }
            };
            let attempt = async {
                let servers = ServerList::discover().await.map_err(|e| e.to_string())?;
                Connection::access(&servers, &account, &token)
                    .await
                    .map_err(|e| e.to_string())
            };
            match tokio::time::timeout(Duration::from_secs(45), attempt).await {
                Ok(Ok(c)) => return Some(c),
                Ok(Err(e)) => tracing::warn!(error = %e, tries = n, "reconnect failed"),
                Err(_) => tracing::warn!(tries = n, "reconnect timed out"),
            }
        }
    }

    /// Run status, friends and now-playing on one connection until it dies.
    async fn session(
        self: &Arc<Self>,
        conn: &Connection,
        (mut rx, _listener): (tokio::sync::mpsc::UnboundedReceiver<Incoming>, ss::Listener),
    ) {
        let (persona, games) = {
            let st = lock(&self.st);
            (st.persona, games_of(&st.playing))
        };
        if ss::change_status(conn, ss::status_to_send(persona))
            .await
            .is_err()
        {
            return;
        }
        if !games.is_empty() && ss::games_played(conn, &games).await.is_err() {
            return;
        }
        let mut check = tokio::time::interval_at(Instant::now() + CHECK_EVERY, CHECK_EVERY);
        let mut flush = tokio::time::interval(Duration::from_millis(400));
        let (mut dirty, mut lagged, mut have_list) = (true, false, false);
        let mut last_full = Instant::now();
        let list_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            tokio::select! {
                m = rx.recv() => match m {
                    None | Some(Incoming::Closed) => return,
                    Some(Incoming::Lagged) => lagged = true,
                    Some(Incoming::List(u)) => {
                        have_list = true;
                        let new = self.apply_list(&u);
                        if !new.is_empty() && ss::request_personas(conn, &new).await.is_err() {
                            return;
                        }
                        dirty = true;
                    }
                    Some(Incoming::Personas(p)) => {
                        let missing = self.apply_personas(&p);
                        self.look_up_names(conn, missing);
                        dirty = true;
                    }
                },
                _ = flush.tick() => {
                    if dirty {
                        dirty = false;
                        self.flush();
                    }
                    if lagged && last_full.elapsed() > Duration::from_secs(30) {
                        lagged = false;
                        last_full = Instant::now();
                        let ids: Vec<u64> = lock(&self.st).ids.iter().copied().collect();
                        if ss::request_personas(conn, &ids).await.is_err() {
                            return;
                        }
                    }
                    if !have_list && Instant::now() > list_deadline {
                        // Should not happen: the list comes with every logon.
                        have_list = true;
                        tracing::warn!("no friends list from Steam after sign-in");
                    }
                }
                _ = check.tick() => if !self.alive(conn).await { return },
                _ = self.check.notified() => if !self.alive(conn).await { return },
            }
        }
    }

    async fn alive(&self, conn: &Connection) -> bool {
        match ss::ping(conn).await {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(error = %e, "Steam connection check failed");
                false
            }
        }
    }

    /// Returns friends that are new (their persona must be requested).
    fn apply_list(&self, u: &ss::FriendsUpdate) -> Vec<u64> {
        let mut st = lock(&self.st);
        let me = st.me;
        let new = merge_list(&mut st.ids, u, me);
        for id in &new {
            st.known.entry(*id).or_insert_with(|| Friend {
                steamid: *id,
                ..Default::default()
            });
        }
        new
    }

    /// Returns app ids friends play whose names we do not know yet.
    fn apply_personas(&self, ps: &[Persona]) -> Vec<u32> {
        let mut st = lock(&self.st);
        let me = st.me;
        let mut missing = Vec::new();
        for p in ps.iter().filter(|p| p.steamid != me && p.steamid != 0) {
            let f = st.known.entry(p.steamid).or_insert_with(|| Friend {
                steamid: p.steamid,
                ..Default::default()
            });
            apply_persona(f, p);
            let (appid, has_name) = (f.appid, !f.game.is_empty());
            if appid != 0 && !has_name && !st.names.contains_key(&appid) {
                st.names.insert(appid, String::new());
                missing.push(appid);
            }
        }
        missing
    }

    /// Look up names of games friends play (PICS), then send the list again.
    fn look_up_names(self: &Arc<Self>, conn: &Connection, appids: Vec<u32>) {
        if appids.is_empty() {
            return;
        }
        let conn = conn.clone();
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            for appid in appids {
                let name = steam::content::app_info(&conn, appid)
                    .await
                    .map(|i| i.name)
                    .unwrap_or_default();
                let Some(s) = me.upgrade() else { return };
                if name.is_empty() {
                    // Try again next time someone plays it.
                    lock(&s.st).names.remove(&appid);
                } else {
                    lock(&s.st).names.insert(appid, name);
                    s.flush();
                }
            }
        });
    }

    /// Send the friends list if it changed.
    fn flush(&self) {
        let list = {
            let mut st = lock(&self.st);
            let list = build_list(&st.ids, &st.known, &st.names, st.me);
            if st.last_sent.as_ref() == Some(&list) {
                return;
            }
            st.last_sent = Some(list.clone());
            list
        };
        self.emit(Event::Friends(list));
    }
}

fn games_of(playing: &BTreeMap<u32, u32>) -> Vec<(u32, u32)> {
    playing.iter().map(|(&a, &p)| (a, p)).collect()
}

/// Apply a friends list message to the set of friend ids; returns ids that are new.
fn merge_list(ids: &mut HashSet<u64>, u: &ss::FriendsUpdate, me: u64) -> Vec<u64> {
    if !u.incremental {
        let keep: HashSet<u64> = u
            .friends
            .iter()
            .filter(|(id, f)| *f && *id != me)
            .map(|(id, _)| *id)
            .collect();
        let new = keep.difference(ids).copied().collect();
        *ids = keep;
        return new;
    }
    let mut new = Vec::new();
    for &(id, is_friend) in &u.friends {
        if id == me {
            continue;
        }
        if is_friend {
            if ids.insert(id) {
                new.push(id);
            }
        } else {
            ids.remove(&id);
        }
    }
    new
}

/// Merge one persona update into a friend; fields Steam left out keep their values.
fn apply_persona(f: &mut Friend, p: &Persona) {
    if let Some(s) = p.state {
        f.state = s;
    }
    if let Some(n) = &p.name {
        f.name = n.clone();
    }
    if let Some(a) = p.appid {
        if a != f.appid {
            f.game.clear();
        }
        f.appid = a;
    }
    if let Some(g) = &p.game {
        f.game = g.clone();
    }
    if let Some(a) = &p.avatar {
        f.avatar = a.clone();
    }
    if let Some(t) = p.last_logoff {
        f.last_online = t;
    }
    if f.state == 0 {
        f.appid = 0;
        f.game.clear();
    }
}

/// 0 in-game, 1 online, 2 away/busy/snooze, 3 offline.
fn rank(f: &Friend) -> u8 {
    match f.state {
        0 => 3,
        _ if f.appid != 0 || !f.game.is_empty() => 0,
        1 | 5 | 6 => 1,
        _ => 2,
    }
}

fn build_list(
    ids: &HashSet<u64>,
    known: &HashMap<u64, Friend>,
    names: &HashMap<u32, String>,
    me: u64,
) -> Vec<Friend> {
    let mut list: Vec<Friend> = ids
        .iter()
        .filter(|&&id| id != me)
        .map(|&id| {
            let mut f = known.get(&id).cloned().unwrap_or(Friend {
                steamid: id,
                ..Default::default()
            });
            if f.game.is_empty() && f.appid != 0 {
                f.game = names.get(&f.appid).cloned().unwrap_or_default();
            }
            f
        })
        .collect();
    list.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.steamid.cmp(&b.steamid))
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn friend(id: u64, name: &str, state: u8, appid: u32) -> Friend {
        Friend {
            steamid: id,
            name: name.into(),
            state,
            appid,
            ..Default::default()
        }
    }

    #[test]
    fn backoff_schedule() {
        let s: Vec<u64> = (0..6).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(s, [5, 10, 30, 60, 60, 60]);
        assert_eq!(backoff(u32::MAX).as_secs(), 60);
    }

    #[test]
    fn list_merge_full_and_incremental() {
        let me = 9;
        let mut ids = HashSet::new();
        let full = ss::FriendsUpdate {
            incremental: false,
            friends: vec![(1, true), (2, true), (3, false), (9, true)],
        };
        let mut new = merge_list(&mut ids, &full, me);
        new.sort();
        assert_eq!(new, [1, 2]);
        assert_eq!(ids, HashSet::from([1, 2]));
        let inc = ss::FriendsUpdate {
            incremental: true,
            friends: vec![(2, false), (4, true), (1, true)],
        };
        assert_eq!(merge_list(&mut ids, &inc, me), [4]);
        assert_eq!(ids, HashSet::from([1, 4]));
        // A fresh full list replaces everything.
        let full = ss::FriendsUpdate {
            incremental: false,
            friends: vec![(4, true)],
        };
        assert!(merge_list(&mut ids, &full, me).is_empty());
        assert_eq!(ids, HashSet::from([4]));
    }

    #[test]
    fn persona_merge_keeps_unsent_fields() {
        let mut f = friend(1, "Gabe", 1, 0);
        f.avatar = "https://a/x_full.jpg".into();
        apply_persona(
            &mut f,
            &Persona {
                steamid: 1,
                state: Some(1),
                appid: Some(440),
                ..Default::default()
            },
        );
        assert_eq!((f.name.as_str(), f.appid), ("Gabe", 440));
        assert_eq!(f.avatar, "https://a/x_full.jpg");
        apply_persona(
            &mut f,
            &Persona {
                steamid: 1,
                state: Some(0),
                last_logoff: Some(123),
                ..Default::default()
            },
        );
        assert_eq!((f.state, f.appid, f.last_online), (0, 0, 123));
        assert!(f.game.is_empty());
    }

    #[test]
    fn sorted_in_game_online_away_offline_by_name() {
        let me = 99;
        let ids = HashSet::from([1, 2, 3, 4, 5, 6]);
        let known = HashMap::from([
            (1, friend(1, "zed", 0, 0)),
            (2, friend(2, "amy", 3, 0)),
            (3, friend(3, "Bob", 1, 0)),
            (4, friend(4, "carl", 1, 570)),
            (5, friend(5, "al", 1, 0)),
            (6, friend(6, "Abe", 0, 0)),
        ]);
        let names = HashMap::from([(570, "Dota 2".to_string())]);
        let list = build_list(&ids, &known, &names, me);
        let order: Vec<u64> = list.iter().map(|f| f.steamid).collect();
        assert_eq!(order, [4, 5, 3, 2, 6, 1]);
        assert_eq!(list[0].game, "Dota 2");
        // The user never appears in their own list.
        let ids = HashSet::from([1, me]);
        assert_eq!(build_list(&ids, &known, &names, me).len(), 1);
    }
}
