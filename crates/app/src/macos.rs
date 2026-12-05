//! macOS shell: actions, key bindings, menu bar, Dock menu and badge, window frame.

use gpui::{
    actions, px, size, App, Bounds, KeyBinding, Menu, MenuItem, OsAction, Pixels, Size,
    SystemMenuType, Window,
};

actions!(
    steamac,
    [
        Quit,
        ShowHome,
        ShowLibrary,
        ShowDownloads,
        ShowFriends,
        ShowSettings,
        FocusSearch,
        OpenPalette,
        RefreshLibrary,
        AddGame,
        CloseWindow,
        ToggleSidebar,
        // Handled globally in `init`:
        HideApp,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom,
        ToggleFullScreen,
        // Edit menu: handled by TextField.
        Cut,
        Copy,
        Paste,
        SelectAll,
        // Dock menu: handled in main.rs (they bring a window up first, then send the
        // matching Show* action to it).
        DockLibrary,
        DockDownloads,
        DockFriends,
    ]
);

/// Register key bindings, global action handlers and the menu bar. Call once at startup.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-0", ShowHome, None),
        KeyBinding::new("cmd-1", ShowLibrary, None),
        KeyBinding::new("cmd-2", ShowDownloads, None),
        KeyBinding::new("cmd-3", ShowFriends, None),
        KeyBinding::new("cmd-,", ShowSettings, None),
        KeyBinding::new("cmd-f", FocusSearch, None),
        KeyBinding::new("cmd-k", OpenPalette, None),
        KeyBinding::new("cmd-r", RefreshLibrary, None),
        KeyBinding::new("cmd-o", AddGame, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-h", HideApp, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
    ]);

    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &CloseWindow, cx| with_front_window(cx, |w| w.remove_window()));
    cx.on_action(|_: &Minimize, cx| with_front_window(cx, |w| w.minimize_window()));
    cx.on_action(|_: &Zoom, cx| with_front_window(cx, |w| w.zoom_window()));
    cx.on_action(|_: &ToggleFullScreen, cx| with_front_window(cx, |w| w.toggle_fullscreen()));

    cx.set_menus(vec![
        Menu {
            name: "Steamac".into(),
            items: vec![
                MenuItem::action("Settings…", ShowSettings),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide Steamac", HideApp),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Steamac", Quit),
            ],
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::separator(),
                MenuItem::os_action("Cut", Cut, OsAction::Cut),
                MenuItem::os_action("Copy", Copy, OsAction::Copy),
                MenuItem::os_action("Paste", Paste, OsAction::Paste),
                MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Home", ShowHome),
                MenuItem::action("Library", ShowLibrary),
                MenuItem::action("Downloads", ShowDownloads),
                MenuItem::action("Friends", ShowFriends),
                MenuItem::action("Settings", ShowSettings),
                MenuItem::separator(),
                MenuItem::action("Find", FocusSearch),
                MenuItem::action("Command Palette…", OpenPalette),
                MenuItem::action("Refresh", RefreshLibrary),
                MenuItem::separator(),
                MenuItem::action("Add a Game from Disk…", AddGame),
                MenuItem::separator(),
                MenuItem::action("Enter Full Screen", ToggleFullScreen),
            ],
        },
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Close", CloseWindow),
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Zoom", Zoom),
            ],
        },
    ]);

    cx.set_dock_menu(vec![
        MenuItem::action("Library", DockLibrary),
        MenuItem::action("Downloads", DockDownloads),
        MenuItem::action("Friends", DockFriends),
    ]);
}

fn with_front_window(cx: &mut App, f: impl FnOnce(&mut gpui::Window)) {
    let handle = cx
        .active_window()
        .or_else(|| cx.windows().into_iter().next());
    if let Some(h) = handle {
        let _ = h.update(cx, |_, window, _| f(window));
    }
}

/// Smallest main window, and its size when there is no usable saved frame.
pub const MIN_SIZE: Size<Pixels> = size(px(900.), px(600.));
const DEFAULT_SIZE: Size<Pixels> = size(px(1180.), px(780.));

/// Where to open the main window: the saved frame `[x, y, w, h]` when it is at least
/// [`MIN_SIZE`] and its title bar is on a connected display, else centred at the default size.
pub fn initial_bounds(saved: Option<[f32; 4]>, cx: &App) -> Bounds<Pixels> {
    saved
        .and_then(|[x, y, w, h]| {
            let ok = [x, y, w, h].iter().all(|v| v.is_finite())
                && w >= f32::from(MIN_SIZE.width)
                && h >= f32::from(MIN_SIZE.height);
            // Some of the title bar (a strip 30px down, minus the traffic lights) must be visible.
            let grab = gpui::point(px(x + w / 2.), px(y + 15.));
            let visible = cx.displays().iter().any(|d| d.bounds().contains(&grab));
            (ok && visible).then(|| Bounds::new(gpui::point(px(x), px(y)), size(px(w), px(h))))
        })
        .unwrap_or_else(|| Bounds::centered(None, DEFAULT_SIZE, cx))
}

/// The window's frame to save, `[x, y, w, h]` in whole points. When maximised or full
/// screen this is the frame it returns to.
pub fn frame_of(window: &Window) -> [f32; 4] {
    let b = window.window_bounds().get_bounds();
    [b.origin.x, b.origin.y, b.size.width, b.size.height].map(|v| f32::from(v).round())
}

/// Set (Some) or clear (None) the Dock icon badge.
///
/// Must be called on the main thread (i.e. from GPUI/UI code); on any other
/// thread it does nothing.
#[cfg(target_os = "macos")]
pub fn set_badge(label: Option<&str>) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let tile = NSApplication::sharedApplication(mtm).dockTile();
    let s = label.map(NSString::from_str);
    tile.setBadgeLabel(s.as_deref());
}

#[cfg(not(target_os = "macos"))]
pub fn set_badge(_label: Option<&str>) {}
