// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The terminal panel docked on the right of a tab ("Open Command Prompt in side pane", "Open
//! Terminal in side pane"): one per tab, beside its pane or panes, its width dragged at its left
//! edge. It closes with its ✕, when its shell exits, and with its tab.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, AppContext as _, Context, Entity, MouseDownEvent, MouseMoveEvent, Pixels,
    Subscription, Window, div, prelude::*, px,
};

use super::Workspace;
use crate::assets::Icon;
use crate::components::IconButton;
use crate::splitter::{DragEnd, Splitter};
use crate::terminal::{TerminalEvent, TerminalKind, TerminalView};
use crate::theme;

/// A tab's terminal panel.
pub(super) struct TerminalDock {
    view: Entity<TerminalView>,
    /// The panel's width; the panes share the rest.
    width: Pixels,
    _events: Subscription,
}

/// The narrowest the panel gets.
fn dock_min() -> Pixels {
    theme::scaled_px(280.)
}

impl Workspace {
    /// Opens a `kind` terminal in `dir` on the right of tab `tab_ix`. A panel of the same kind
    /// that is already there moves to `dir` (if it waits at a prompt) and takes the keyboard;
    /// one of the other kind is replaced.
    pub(super) fn open_terminal_dock(
        &mut self,
        tab_ix: usize,
        kind: TerminalKind,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(dock) = &self.tabs[tab_ix].terminal
            && dock.view.read(cx).kind() == kind
        {
            let view = dock.view.clone();
            view.update(cx, |view, cx| view.follow(&dir, cx));
            window.focus(&gpui::Focusable::focus_handle(view.read(cx), cx), cx);
            return;
        }
        let width = self.tabs[tab_ix]
            .terminal
            .as_ref()
            .map_or_else(|| self.default_dock_width(), |dock| dock.width);
        let view = cx.new(|cx| TerminalView::new(kind, dir, window, cx));
        let events = cx.subscribe_in(&view, window, Self::on_terminal_event);
        self.tabs[tab_ix].terminal = Some(TerminalDock {
            view,
            width,
            _events: events,
        });
        cx.notify();
    }

    /// The active tab's terminal panel, if it has one.
    #[cfg(test)]
    pub(crate) fn terminal_for_test(&self) -> Option<Entity<TerminalView>> {
        self.tabs[self.active]
            .terminal
            .as_ref()
            .map(|dock| dock.view.clone())
    }

    /// Two fifths of the room beside the sidebar, at least [`dock_min`].
    fn default_dock_width(&self) -> Pixels {
        (self.panes_room() * 0.4).max(dock_min())
    }

    /// The room the panes and the panel share.
    fn panes_room(&self) -> Pixels {
        self.last_viewport_width - theme::sidebar_width()
    }

    fn on_terminal_event(
        &mut self,
        view: &Entity<TerminalView>,
        event: &TerminalEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_ix) = self
            .tabs
            .iter()
            .position(|tab| tab.terminal.as_ref().is_some_and(|dock| &dock.view == view))
        else {
            return;
        };
        if let TerminalEvent::Failed(error) = event {
            let text = rust_i18n::t!("terminal.failed", error = error).into_owned();
            self.tabs[tab_ix].view().update(cx, |v, cx| {
                v.error = Some(text);
                cx.notify();
            });
        }
        self.close_terminal_dock(tab_ix, window, cx);
    }

    /// Closes tab `tab_ix`'s panel, ending its shell; the keyboard goes back to the pane.
    pub(super) fn close_terminal_dock(
        &mut self,
        tab_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs[tab_ix].terminal.take().is_some() {
            if tab_ix == self.active {
                self.focus_active(window, cx);
            }
            cx.notify();
        }
    }

    /// What the active tab's panel takes from the panes' room, its gap included.
    pub(super) fn terminal_reserve(&self) -> Pixels {
        self.tabs[self.active]
            .terminal
            .as_ref()
            .map_or(px(0.), |dock| dock.width + theme::paper_gap())
    }

    /// Pane `pane_ix` of tab `tab_ix` arrived at `path`: the tab's panel follows the active
    /// pane, to folders on this PC's disks.
    pub(super) fn terminal_follow(
        &self,
        tab_ix: usize,
        pane_ix: usize,
        path: &Path,
        cx: &mut Context<Self>,
    ) {
        let tab = &self.tabs[tab_ix];
        if pane_ix != tab.active_pane || arke_core::site::off_disk(path) {
            return;
        }
        if let Some(dock) = &tab.terminal {
            dock.view.update(cx, |view, cx| view.follow(path, cx));
        }
    }

    /// The divider at the panel's left edge moved to `x`: the panel takes the room right of it,
    /// leaving the panes at least their minimum.
    fn drag_terminal_divider(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let room = self.panes_room();
        let panes = if self.tabs[self.active].is_split() {
            super::panes::pane_min() * 2.
        } else {
            super::panes::pane_min()
        };
        let max = (room - panes).max(dock_min());
        let width = window.viewport_size().width - x - theme::paper_gap();
        if let Some(dock) = &mut self.tabs[self.active].terminal {
            dock.width = width.clamp(dock_min(), max);
            cx.notify();
        }
    }

    /// The active tab's panel, drawn on paper like the panes, with its title, its ✕ and the
    /// divider at its left edge.
    pub(super) fn render_terminal_dock(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let _ = window;
        let dock = self.tabs[self.active].terminal.as_ref()?;
        let gap = theme::paper_gap();
        let title = dock.view.read(cx).kind().title();
        let close_label = rust_i18n::t!("terminal.close").into_owned();
        let active = self.active;
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(theme::h_ctl_sm())
            .pl(theme::s_8())
            .pr(theme::s_4())
            .bg(theme::terminal_header())
            .text_color(theme::terminal_header_text())
            .text_size(theme::fs_12())
            .child(div().truncate().child(title))
            .child(
                // Light on the panel's dark bar, as its title is: the theme's icon colour is
                // made for the light papers and doesn't show here.
                IconButton::new("terminal-close", Icon::Close, close_label)
                    .icon_color(theme::terminal_header_text().to_rgb())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_terminal_dock(active, window, cx);
                    })),
            );
        // As the divider between split panes: a grip in the gap, dragged while held.
        let pill = div()
            .w(theme::scaled_px(3.))
            .h(theme::s_32() + theme::s_8())
            .rounded(theme::R_FULL)
            .bg(theme::line_strong());
        let handle = Splitter::new("terminal-divider", gpui::CursorStyle::ResizeColumn)
            .round(true)
            .dragging(self.dividers.terminal)
            .on_start(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.dividers.terminal = true;
                cx.notify();
            }))
            .on_drag(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                this.drag_terminal_divider(e.position.x, window, cx);
            }))
            .on_end(cx.listener(|this, _: &DragEnd, _, cx| {
                if std::mem::take(&mut this.dividers.terminal) {
                    cx.notify();
                }
            }))
            .render(
                div()
                    .absolute()
                    .top_0()
                    .bottom(gap)
                    .left(-gap / 2. - theme::s_6())
                    .w(theme::s_12())
                    .flex()
                    .items_center()
                    .justify_center(),
                pill,
            );
        Some(
            div()
                .id("terminal-dock")
                .relative()
                .flex_none()
                .w(dock.width)
                .h_full()
                .pb(gap)
                .pr(gap)
                .child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .rounded(theme::r_paper())
                        .overflow_hidden()
                        .child(header)
                        .child(div().flex_1().min_h_0().child(dock.view.clone())),
                )
                .child(handle)
                .into_any_element(),
        )
    }
}
