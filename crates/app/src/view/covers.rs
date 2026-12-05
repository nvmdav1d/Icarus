//! SteamGridDB cover picker (owned by the covers agent).
use super::*;

impl AppView {
    /// Ask the engine for SteamGridDB covers and show the picker for `id`.
    pub(crate) fn open_cover_picker(&mut self, id: u32, cx: &mut Context<Self>) {
        self.engine.send(Command::CoverChoices(id));
        cx.notify();
    }
}
