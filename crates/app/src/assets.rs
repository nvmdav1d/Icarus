//! Icons are embedded in the binary.
use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

macro_rules! icons {
    ($($n:literal),* $(,)?) => {
        &[$((concat!("icons/", $n, ".svg"), include_str!(concat!("../assets/icons/", $n, ".svg")))),*]
    };
}

const ICONS: &[(&str, &str)] = icons![
    "alert",
    "back",
    "check",
    "chevron-down",
    "chevron-right",
    "compact",
    "controller",
    "copy",
    "download",
    "external",
    "filter",
    "folder",
    "gear",
    "grid",
    "hidden",
    "installed",
    "library",
    "list",
    "minus",
    "pause",
    "pencil",
    "play",
    "plus",
    "recent",
    "search",
    "sort",
    "star",
    "star-fill",
    "stop",
    "tag",
    "trash",
    "x",
    "home",
    "friends",
    "user",
    "refresh",
    "update",
    "wine",
    "terminal",
    "bell",
    "moon",
    "globe",
    "camera",
    "clock",
    "trophy",
    "shield",
    "lock",
    "link",
    "image",
    "info",
    "check-circle",
    "wifi-off",
    "cloud",
    "cloud-off",
];

/// Static asset path of an embedded icon, so drawing an icon does not allocate.
pub fn icon_path(name: &str) -> Option<&'static str> {
    ICONS.iter().map(|(p, _)| *p).find(|p| {
        p.strip_prefix("icons/")
            .and_then(|r| r.strip_suffix(".svg"))
            == Some(name)
    })
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, s)| Cow::Borrowed(s.as_bytes())))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}
