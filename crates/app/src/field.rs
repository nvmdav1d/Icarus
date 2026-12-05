//! A small single-line text field: typing, caret, selection, macOS editing keys, paste.
//! Keys: arrows (alt = word, cmd = line), shift extends, alt/cmd-backspace, ctrl-a/e/b/f/d/h/k.
//! shortcut: no mouse selection and no IME composition; add EntityInputHandler if either is needed.
use crate::theme::Theme;
use gpui::{
    div, prelude::*, px, App, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, MouseButton, SharedString, Window,
};
use std::ops::Range;

pub enum FieldEvent {
    Submit,
    Tab,
    /// Escape pressed.
    Cancel,
    /// Down arrow pressed.
    Down,
    Changed,
}

/// Text plus caret and selection; pure so the editing rules are unit-testable.
/// `cursor` and `anchor` are byte offsets on char boundaries; the selection spans them.
#[derive(Default)]
struct Buffer {
    text: String,
    cursor: usize,
    anchor: usize,
    /// Secure text has no words: word moves jump to the ends (as NSSecureTextField does).
    secure: bool,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '\''
}

impl Buffer {
    fn sel(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    fn has_sel(&self) -> bool {
        self.cursor != self.anchor
    }

    fn set(&mut self, s: &str) {
        self.text = s.to_string();
        self.cursor = self.text.len();
        self.anchor = self.cursor;
    }

    fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    /// Move the caret; `extend` keeps the anchor so the selection grows (shift).
    fn move_to(&mut self, pos: usize, extend: bool) {
        self.cursor = pos;
        if !extend {
            self.anchor = pos;
        }
    }

    fn prev_char(&self, i: usize) -> usize {
        self.text[..i]
            .char_indices()
            .next_back()
            .map_or(0, |(j, _)| j)
    }

    fn next_char(&self, i: usize) -> usize {
        self.text[i..]
            .chars()
            .next()
            .map_or(i, |c| i + c.len_utf8())
    }

    /// Start of the word before `i` (skips separators first), like alt-left.
    fn prev_word(&self, i: usize) -> usize {
        if self.secure {
            return 0;
        }
        let mut pos = i;
        let mut it = self.text[..i].char_indices().rev().peekable();
        while let Some((j, _)) = it.next_if(|(_, c)| !is_word(*c)) {
            pos = j;
        }
        while let Some((j, _)) = it.next_if(|(_, c)| is_word(*c)) {
            pos = j;
        }
        pos
    }

    /// End of the word after `i` (skips separators first), like alt-right.
    fn next_word(&self, i: usize) -> usize {
        if self.secure {
            return self.text.len();
        }
        let mut it = self.text[i..].char_indices().peekable();
        while it.next_if(|(_, c)| !is_word(*c)).is_some() {}
        while it.next_if(|(_, c)| is_word(*c)).is_some() {}
        it.peek().map_or(self.text.len(), |(j, _)| i + j)
    }

    /// Replace the selection (possibly empty) with `s`; control characters are dropped.
    fn insert(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        let r = self.sel();
        self.text.replace_range(r.clone(), &s);
        self.move_to(r.start + s.len(), false);
    }

    /// Delete the selection, or else the text between the caret and `to`. True if changed.
    fn delete_to(&mut self, to: usize) -> bool {
        if !self.has_sel() {
            if to == self.cursor {
                return false;
            }
            self.anchor = to;
        }
        self.insert("");
        true
    }

    fn selected(&self) -> &str {
        &self.text[self.sel()]
    }
}

pub struct TextField {
    buf: Buffer,
    placeholder: SharedString,
    secure: bool,
    icon: Option<&'static str>,
    focus: FocusHandle,
}

impl EventEmitter<FieldEvent> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextField {
    pub fn new(cx: &mut Context<Self>, placeholder: &'static str, secure: bool) -> Self {
        Self {
            buf: Buffer {
                secure,
                ..Buffer::default()
            },
            placeholder: placeholder.into(),
            secure,
            icon: None,
            focus: cx.focus_handle(),
        }
    }

    pub fn with_icon(mut self, name: &'static str) -> Self {
        self.icon = Some(name);
        self
    }

    pub fn value(&self) -> &str {
        &self.buf.text
    }

    pub fn set(&mut self, s: &str, cx: &mut Context<Self>) {
        self.buf.set(s);
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window) {
        window.focus(&self.focus);
    }

    /// Returns true if the text changed.
    fn paste(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            return false;
        };
        self.buf.insert(&t);
        true
    }

    /// Copy (or cut) the selection. A password is never copied. Returns true if the text changed.
    fn copy(&mut self, cut: bool, cx: &mut Context<Self>) -> bool {
        if self.secure || !self.buf.has_sel() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.buf.selected().to_string()));
        cut && self.buf.delete_to(self.buf.cursor)
    }

    /// Edit-menu actions: same behaviour as the keyboard shortcuts.
    fn edit(
        &mut self,
        f: impl FnOnce(&mut Self, &mut Context<Self>) -> bool,
        cx: &mut Context<Self>,
    ) {
        if f(self, cx) {
            cx.emit(FieldEvent::Changed);
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (k, m) = (ev.keystroke.key.as_str(), &ev.keystroke.modifiers);
        let b = &mut self.buf;
        let (cur, len, shift) = (b.cursor, b.text.len(), m.shift);
        // Ctrl without cmd: the Emacs keys every Cocoa text field understands.
        let emacs = m.control && !m.platform;
        let mut changed = false;
        match k {
            "enter" => cx.emit(FieldEvent::Submit),
            "tab" => cx.emit(FieldEvent::Tab),
            "escape" => cx.emit(FieldEvent::Cancel),
            "down" if !shift => cx.emit(FieldEvent::Down),
            "down" => b.move_to(len, true),
            "up" => b.move_to(0, shift),
            "backspace" => {
                let to = if m.platform {
                    0
                } else if m.alt {
                    b.prev_word(cur)
                } else {
                    b.prev_char(cur)
                };
                changed = b.delete_to(to);
            }
            "h" if emacs => changed = b.delete_to(b.prev_char(cur)),
            "delete" => {
                let to = if m.platform {
                    len
                } else if m.alt {
                    b.next_word(cur)
                } else {
                    b.next_char(cur)
                };
                changed = b.delete_to(to);
            }
            "d" if emacs => changed = b.delete_to(b.next_char(cur)),
            "k" if emacs => {
                b.anchor = cur;
                changed = b.delete_to(len);
            }
            "left" | "b" if k == "left" || emacs => {
                let to = if m.platform {
                    0
                } else if m.alt {
                    b.prev_word(cur)
                } else if b.has_sel() && !shift {
                    b.sel().start
                } else {
                    b.prev_char(cur)
                };
                b.move_to(to, shift);
            }
            "right" | "f" if k == "right" || emacs => {
                let to = if m.platform {
                    len
                } else if m.alt {
                    b.next_word(cur)
                } else if b.has_sel() && !shift {
                    b.sel().end
                } else {
                    b.next_char(cur)
                };
                b.move_to(to, shift);
            }
            "home" => b.move_to(0, shift),
            "a" if emacs => b.move_to(0, shift),
            "end" => b.move_to(len, shift),
            "e" if emacs => b.move_to(len, shift),
            "a" if m.platform => b.select_all(),
            "v" if m.platform => changed = self.paste(cx),
            "c" | "x" if m.platform && !self.secure => changed = self.copy(k == "x", cx),
            _ if !m.platform && !m.control => {
                if let Some(ch) = ev.keystroke.key_char.as_deref() {
                    b.insert(ch);
                    changed = true;
                }
            }
            _ => return,
        }
        if changed {
            cx.emit(FieldEvent::Changed);
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl gpui::Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let t = Theme::of(window, cx);
        let focused = self.focus.is_focused(window);
        let secure = self.secure;
        let shown = |s: &str| -> SharedString {
            if secure {
                "\u{2022}".repeat(s.chars().count()).into()
            } else {
                SharedString::from(s.to_string())
            }
        };
        let caret = || div().flex_none().w(px(1.5)).h(px(15.)).bg(t.accent);
        let b = &self.buf;

        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(18.))
            .min_w(px(0.));
        if b.text.is_empty() {
            if focused {
                row = row.child(caret());
            }
            row = row.child(div().text_color(t.text3).child(self.placeholder.clone()));
        } else if focused && b.has_sel() {
            // Selected text: no caret, highlighted run (selectedTextBackgroundColor).
            let r = b.sel();
            row = row
                .children((r.start > 0).then(|| shown(&b.text[..r.start])))
                .child(div().bg(t.selection).child(shown(&b.text[r.clone()])))
                .children((r.end < b.text.len()).then(|| shown(&b.text[r.end..])));
        } else if focused {
            let (before, after) = b.text.split_at(b.cursor);
            row = row
                .children((!before.is_empty()).then(|| shown(before)))
                .child(caret())
                .children((!after.is_empty()).then(|| shown(after)));
        } else {
            row = row.child(shown(&b.text));
        }

        let ring = crate::widgets::focus_ring(&t);
        div()
            .id("field")
            .track_focus(&self.focus)
            .h(px(crate::theme::H_CONTROL))
            .px(px(8.))
            .rounded(px(7.))
            .bg(t.field)
            .border_1()
            .border_color(if focused {
                t.accent.opacity(0.6)
            } else {
                t.line
            })
            .when(focused, |d| d.shadow(ring))
            .text_size(px(crate::theme::T_BODY))
            .text_color(t.text)
            .flex()
            .items_center()
            .gap(px(6.))
            .overflow_hidden()
            .cursor_text()
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &crate::macos::Paste, _, cx| {
                this.edit(|f, cx| f.paste(cx), cx)
            }))
            .on_action(cx.listener(|this, _: &crate::macos::Copy, _, cx| {
                this.edit(|f, cx| f.copy(false, cx), cx)
            }))
            .on_action(cx.listener(|this, _: &crate::macos::Cut, _, cx| {
                this.edit(|f, cx| f.copy(true, cx), cx)
            }))
            .on_action(cx.listener(|this, _: &crate::macos::SelectAll, _, cx| {
                this.edit(
                    |f, _| {
                        f.buf.select_all();
                        false
                    },
                    cx,
                )
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus);
                    let end = this.buf.text.len();
                    this.buf.move_to(end, false);
                    cx.notify();
                }),
            )
            .children(self.icon.map(|n| crate::widgets::icon(n, 13., t.text3)))
            .child(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(s: &str, cursor: usize) -> Buffer {
        Buffer {
            text: s.into(),
            cursor,
            anchor: cursor,
            secure: false,
        }
    }

    #[test]
    fn word_moves() {
        let b = buf("hello, big world", 16);
        assert_eq!(b.prev_word(16), 11);
        assert_eq!(b.prev_word(11), 7);
        assert_eq!(b.prev_word(7), 0);
        assert_eq!(b.prev_word(3), 0);
        assert_eq!(b.next_word(0), 5);
        assert_eq!(b.next_word(5), 10);
        assert_eq!(b.next_word(10), 16);
        assert_eq!(b.next_word(16), 16);
        let u = buf("caf\u{e9} \u{fc}ber", 0);
        assert_eq!(u.next_word(0), 5);
        assert_eq!(u.prev_word(u.text.len()), 6);
        let s = Buffer {
            secure: true,
            ..buf("a b", 1)
        };
        assert_eq!((s.prev_word(1), s.next_word(1)), (0, 3));
    }

    #[test]
    fn selection_edits() {
        let mut b = buf("hello world", 11);
        b.move_to(b.prev_word(11), true);
        assert_eq!(b.selected(), "world");
        b.insert("there");
        assert_eq!(
            (b.text.as_str(), b.cursor, b.has_sel()),
            ("hello there", 11, false)
        );
        assert!(b.delete_to(b.prev_word(11)));
        assert_eq!(b.text, "hello ");
        assert!(!b.delete_to(b.cursor));
        b.select_all();
        assert!(b.delete_to(0));
        assert_eq!((b.text.as_str(), b.cursor), ("", 0));
        b.insert("a\nb");
        assert_eq!(b.text, "ab");
        b.move_to(0, false);
        b.move_to(1, true);
        assert!(b.delete_to(b.next_char(b.cursor)));
        assert_eq!(b.text, "b");
    }
}
