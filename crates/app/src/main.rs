mod assets;
mod field;
mod imgcache;
mod macos;
mod theme;
mod view;
mod widgets;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use engine::{Command, Event, Prefs};
use gpui::{
    point, px, Action, AnyWindowHandle, App, AppContext, Application, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowOptions,
};

/// Shell state shared by the window callbacks: the engine, the event stream the views
/// read, and the latest prefs (kept current from the events) so the window frame can be
/// saved without the view's help.
struct Shell {
    engine: engine::Engine,
    events: async_channel::Receiver<Event>,
    prefs: RefCell<Option<Prefs>>,
    /// Bumped on every move/resize; a pending save only runs if it is still current.
    frame_gen: Cell<u64>,
}

impl Shell {
    /// Store `frame` in prefs.json. Skipped until the engine has sent the prefs once, so
    /// a default `Prefs` never overwrites the user's.
    fn save_frame(&self, frame: [f32; 4]) {
        let mut prefs = self.prefs.borrow_mut();
        let Some(p) = prefs.as_mut() else { return };
        if p.window == Some(frame) {
            return;
        }
        p.window = Some(frame);
        self.engine.send(Command::SetPrefs(p.clone()));
    }
}

/// How long the window must sit still before its frame is written.
const FRAME_SAVE_DELAY: Duration = Duration::from_millis(500);

/// Open the main window. The event receiver is multi-consumer, so this can run again
/// on reopen; events sent while no window existed are queued and delivered to the new one.
fn open_main_window(cx: &mut App, shell: &Rc<Shell>) -> Option<AnyWindowHandle> {
    let saved = shell.prefs.borrow().as_ref().and_then(|p| p.window);
    let bounds = macos::initial_bounds(saved, cx);
    // A reopened window's view starts blank: have the engine resend the prefs.
    shell.engine.send(Command::GetPrefs);
    let sh = shell.clone();
    let res = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Steamac".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(18.))),
            }),
            window_background: WindowBackgroundAppearance::Blurred,
            window_min_size: Some(macos::MIN_SIZE),
            ..Default::default()
        },
        move |window, cx| {
            let on_close = sh.clone();
            window.on_window_should_close(cx, move |window, _| {
                on_close.save_frame(macos::frame_of(window));
                true
            });
            cx.new(|cx| {
                let shell = sh.clone();
                cx.observe_window_bounds(window, move |_, window, cx| {
                    let gen = shell.frame_gen.get() + 1;
                    shell.frame_gen.set(gen);
                    let frame = macos::frame_of(window);
                    let shell = shell.clone();
                    cx.spawn(async move |_, cx| {
                        cx.background_executor().timer(FRAME_SAVE_DELAY).await;
                        if shell.frame_gen.get() == gen {
                            shell.save_frame(frame);
                        }
                    })
                    .detach();
                })
                .detach();
                view::AppView::new(sh.engine.clone(), sh.events.clone(), window, cx)
            })
        },
    );
    cx.activate(true);
    match res {
        Ok(h) => Some(h.into()),
        Err(e) => {
            tracing::error!("open window: {e:#}");
            None
        }
    }
}

/// Bring a main window up (opening one if none is left) and send `action` to it.
fn show_in_window(cx: &mut App, shell: &Rc<Shell>, action: Box<dyn Action>) {
    cx.activate(true);
    if let Some(h) = cx.windows().into_iter().next() {
        let _ = h.update(cx, |_, window, cx| {
            window.activate_window();
            window.dispatch_action(action, cx);
        });
    } else if let Some(h) = open_main_window(cx, shell) {
        // A new window has no element tree yet: dispatch once it has drawn.
        let _ = h.update(cx, |_, window, _| {
            window.on_next_frame(move |window, cx| window.dispatch_action(action, cx));
        });
    }
}

/// Wait briefly for the engine's first Prefs event (sent at startup) so the window opens
/// at its saved frame. Every event read meanwhile is passed on to `fwd` in order.
fn first_prefs(
    events: &async_channel::Receiver<Event>,
    fwd: &async_channel::Sender<Event>,
) -> Option<Prefs> {
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        match events.try_recv() {
            Ok(ev) => {
                let prefs = match &ev {
                    Event::Prefs { prefs, .. } => Some(prefs.clone()),
                    _ => None,
                };
                let _ = fwd.try_send(ev);
                if prefs.is_some() {
                    return prefs;
                }
            }
            Err(async_channel::TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(2)),
            Err(async_channel::TryRecvError::Closed) => return None,
        }
    }
    None
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let (engine, engine_events) = engine::start();
    // The views read a forwarded copy of the engine's events, so the shell can watch Prefs.
    let (fwd, events) = async_channel::unbounded();
    let prefs = first_prefs(&engine_events, &fwd);
    let shell = Rc::new(Shell {
        engine,
        events,
        prefs: RefCell::new(prefs),
        frame_gen: Cell::new(0),
    });

    let app = Application::new().with_assets(assets::Assets);
    let sh = shell.clone();
    app.on_reopen(move |cx| {
        if cx.windows().is_empty() {
            open_main_window(cx, &sh);
        }
    });
    app.run(move |cx: &mut App| {
        macos::init(cx);

        let sh = shell.clone();
        cx.spawn(async move |_| {
            while let Ok(ev) = engine_events.recv().await {
                if let Event::Prefs { prefs, .. } = &ev {
                    *sh.prefs.borrow_mut() = Some(prefs.clone());
                }
                if fwd.send(ev).await.is_err() {
                    break;
                }
            }
        })
        .detach();

        let sh = shell.clone();
        cx.on_action(move |_: &macos::DockLibrary, cx| {
            show_in_window(cx, &sh, Box::new(macos::ShowLibrary))
        });
        let sh = shell.clone();
        cx.on_action(move |_: &macos::DockDownloads, cx| {
            show_in_window(cx, &sh, Box::new(macos::ShowDownloads))
        });
        let sh = shell.clone();
        cx.on_action(move |_: &macos::DockFriends, cx| {
            show_in_window(cx, &sh, Box::new(macos::ShowFriends))
        });

        open_main_window(cx, &shell);
    });
    Ok(())
}
