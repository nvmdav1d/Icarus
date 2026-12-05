//! Keeps the Mac awake while downloads run, by holding a `caffeinate` child process.
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

type Spawner = fn() -> Option<Child>;

struct State {
    count: usize,
    child: Option<Child>,
}

/// Counts active holders; the child lives while the count is above zero.
pub struct Awake {
    st: Mutex<State>,
    spawn: Spawner,
}

/// Releases one hold when dropped.
pub struct Hold(Arc<Awake>);

fn caffeinate() -> Option<Child> {
    // -i: no idle sleep. -w: exit by itself if we die without cleaning up.
    Command::new("caffeinate")
        .args(["-i", "-w", &std::process::id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

impl Awake {
    pub fn new() -> Arc<Self> {
        Self::with(caffeinate)
    }

    fn with(spawn: Spawner) -> Arc<Self> {
        Arc::new(Self {
            st: Mutex::new(State {
                count: 0,
                child: None,
            }),
            spawn,
        })
    }

    pub fn hold(self: &Arc<Self>) -> Hold {
        let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        st.count += 1;
        if st.child.is_none() {
            st.child = (self.spawn)();
        }
        Hold(self.clone())
    }

    #[cfg(test)]
    fn running(&self) -> bool {
        self.st
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .child
            .is_some()
    }
}

fn kill(child: Option<Child>) {
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut st = self.0.st.lock().unwrap_or_else(|e| e.into_inner());
        st.count = st.count.saturating_sub(1);
        if st.count == 0 {
            kill(st.child.take());
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        let st = self.st.get_mut().unwrap_or_else(|e| e.into_inner());
        kill(st.child.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleeper() -> Option<Child> {
        Command::new("sleep").arg("60").spawn().ok()
    }

    #[test]
    fn child_lives_while_any_hold_is_held() {
        let a = Awake::with(sleeper);
        assert!(!a.running());
        let h1 = a.hold();
        let h2 = a.hold();
        assert!(a.running());
        drop(h1);
        assert!(a.running());
        drop(h2);
        assert!(!a.running());
        let _h = a.hold();
        assert!(a.running());
    }
}
