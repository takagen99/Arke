// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The terminal panel docked on the right of a tab: a Command Prompt or PowerShell (on Linux, the
//! user's shell) running in the folder it was opened on, drawn by Arke itself.
//!
//! `alacritty_terminal` runs the shell (through ConPTY on Windows, a pseudo-terminal elsewhere),
//! reads its output on a thread of its own and keeps the screen and its scrollback; this view
//! draws that screen, turns keys into what a terminal sends, and follows the folder the pane
//! beside it shows while the shell waits at an empty prompt.

mod keys;
mod palette;

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use alacritty_terminal::event::{Event as TermEvent, EventListener, Notify, OnResize, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, Msg, Notifier};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{CursorShape, Rgb};
use gpui::{
    App, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Font, FontStyle,
    FontWeight, HighlightStyle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, ScrollDelta, ScrollEvent, StrikethroughStyle, StyledText, Task,
    UnderlineStyle, Window, canvas, div, prelude::*, px,
};
use rust_i18n::t;

use crate::theme;

/// The window's shortcuts that are a shell's editing keys go to the shell while the panel has
/// the keyboard: Ctrl+W (delete a word), Ctrl+N (next in history), Ctrl+B (back a character) and
/// Ctrl+T (swap two). Switching tabs (Ctrl+Tab, Ctrl+Page Up/Down) and F6 to leave it still work.
pub(crate) fn bind_keys(cx: &mut App) {
    let context = Some("Terminal");
    cx.bind_keys(
        ["ctrl-w", "ctrl-n", "ctrl-b", "ctrl-t"]
            .map(|key| gpui::KeyBinding::new(key, gpui::NoAction {}, context)),
    );
}

/// Which shell the panel runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TerminalKind {
    /// `cmd.exe` (Windows only).
    CommandPrompt,
    /// PowerShell 7 when installed, else Windows PowerShell; the user's shell on Linux.
    PowerShell,
}

impl TerminalKind {
    /// The panel's title.
    pub(crate) fn title(self) -> String {
        match self {
            Self::CommandPrompt => t!("terminal.command_prompt").into_owned(),
            Self::PowerShell => t!("terminal.terminal").into_owned(),
        }
    }

    /// The program the panel runs, found on a background thread (it looks through PATH).
    fn shell(self) -> tty::Shell {
        #[cfg(windows)]
        {
            match self {
                Self::CommandPrompt => tty::Shell::new("cmd.exe".to_owned(), Vec::new()),
                Self::PowerShell => {
                    let program = if on_path("pwsh.exe") {
                        "pwsh.exe"
                    } else {
                        "powershell.exe"
                    };
                    tty::Shell::new(program.to_owned(), vec!["-NoLogo".to_owned()])
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = self;
            let program = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
            tty::Shell::new(program, Vec::new())
        }
    }

    /// The command line that moves the shell to `dir`, without the Enter.
    fn cd(self, dir: &Path) -> String {
        let dir = dir.to_string_lossy();
        if cfg!(windows) {
            match self {
                Self::CommandPrompt => format!("cd /d \"{dir}\""),
                Self::PowerShell => {
                    format!("Set-Location -LiteralPath '{}'", dir.replace('\'', "''"))
                }
            }
        } else {
            format!("cd -- '{}'", dir.replace('\'', "'\\''"))
        }
    }
}

/// Whether `program` is in a folder of PATH. Background thread.
#[cfg(windows)]
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Whether the text left of the cursor is a shell's prompt: `C:\…>` or `PS C:\…>` on Windows,
/// ending in `$`, `#` or `>` elsewhere. Only there may the panel type a `cd` for the user.
fn is_prompt(before_cursor: &str) -> bool {
    let text = before_cursor.trim_end();
    if cfg!(windows) {
        let bytes = text.as_bytes();
        let drive = bytes.len() >= 3 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic();
        text.ends_with('>') && (drive || text.starts_with("\\\\") || text.starts_with("PS "))
    } else {
        text.ends_with('$') || text.ends_with('#') || text.ends_with('>')
    }
}

/// Passes the terminal's events to the view's pump.
#[derive(Clone)]
struct Proxy(flume::Sender<TermEvent>);

impl EventListener for Proxy {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.send(event);
    }
}

/// The grid's size in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cells {
    columns: usize,
    lines: usize,
}

impl Dimensions for Cells {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

/// The room around the text inside the panel.
fn padding() -> Pixels {
    theme::scaled_px(8.)
}

/// What the panel tells the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TerminalEvent {
    /// The shell ended (`exit`, or it was closed): the panel goes.
    Exited,
    /// The shell couldn't be started.
    Failed(String),
}

pub(crate) struct TerminalView {
    kind: TerminalKind,
    term: Arc<FairMutex<Term<Proxy>>>,
    /// Writes to the shell and resizes it; `None` until it has started.
    notifier: Option<Notifier>,
    /// What was typed before the shell had started.
    queued: Vec<u8>,
    focus: FocusHandle,
    cells: Cells,
    /// One cell's size, measured from the font as drawn.
    cell: gpui::Size<Pixels>,
    /// Where the text area was last drawn, for the grid's size and mouse positions.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Keys went to the prompt since the last Enter: it isn't empty, so the panel doesn't follow
    /// the folder.
    typed: bool,
    /// The folder the panel last moved the shell to (or started in).
    dir: PathBuf,
    /// A mouse drag is selecting text.
    selecting: bool,
    exited: bool,
    _pump: Task<()>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        // Ends the shell: its console closes with the event loop.
        if let Some(notifier) = &self.notifier {
            let _ = notifier.0.send(Msg::Shutdown);
        }
    }
}

impl TerminalView {
    /// A panel running `kind` in `dir`. The shell starts on a thread of its own; keys typed
    /// before then wait for it.
    pub(crate) fn new(
        kind: TerminalKind,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events, received) = flume::unbounded::<TermEvent>();
        let cells = Cells {
            columns: 80,
            lines: 24,
        };
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &cells,
            Proxy(events.clone()),
        )));
        let (started, ready) = flume::bounded::<Result<Notifier, String>>(1);
        {
            let term = Arc::clone(&term);
            let dir = dir.clone();
            crate::explorer::spawn_thread("terminal-start", move || {
                let options = tty::Options {
                    shell: Some(kind.shell()),
                    working_directory: Some(dir),
                    drain_on_exit: true,
                    env: HashMap::new(),
                    #[cfg(windows)]
                    escape_args: true,
                };
                let size = WindowSize {
                    num_lines: 24,
                    num_cols: 80,
                    cell_width: 8,
                    cell_height: 16,
                };
                let result = tty::new(&options, size, 0)
                    .map_err(|e| e.to_string())
                    .and_then(|pty| {
                        EventLoop::new(term, Proxy(events), pty, true, false)
                            .map_err(|e| e.to_string())
                    })
                    .map(|event_loop| {
                        let notifier = Notifier(event_loop.channel());
                        event_loop.spawn();
                        notifier
                    });
                let _ = started.send(result);
            });
        }
        let pump = cx.spawn_in(window, async move |view, cx| {
            match ready.recv_async().await {
                Ok(Ok(notifier)) => {
                    if view
                        .update(cx, |view, cx| view.started(notifier, cx))
                        .is_err()
                    {
                        return;
                    }
                }
                Ok(Err(error)) => {
                    let _ = view.update(cx, |_, cx| cx.emit(TerminalEvent::Failed(error)));
                    return;
                }
                Err(_) => return,
            }
            // Output arrives in bursts: each wakes the view once.
            while let Ok(first) = received.recv_async().await {
                let batch: Vec<TermEvent> =
                    std::iter::once(first).chain(received.try_iter()).collect();
                let alive = view.update(cx, |view, cx| {
                    for event in batch {
                        view.on_event(event, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            kind,
            term,
            notifier: None,
            queued: Vec::new(),
            focus,
            cells,
            cell: gpui::size(px(8.), px(16.)),
            bounds: Rc::new(Cell::new(Bounds::default())),
            typed: false,
            dir,
            selecting: false,
            exited: false,
            _pump: pump,
        }
    }

    pub(crate) const fn kind(&self) -> TerminalKind {
        self.kind
    }

    /// The screen's text, row by row, trailing blanks dropped.
    #[cfg(test)]
    pub(crate) fn screen_for_test(&self) -> String {
        self.rows(false)
            .into_iter()
            .map(|(text, _)| text.trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn started(&mut self, mut notifier: Notifier, cx: &mut Context<Self>) {
        notifier.on_resize(self.window_size());
        if !self.queued.is_empty() {
            notifier.notify(std::mem::take(&mut self.queued));
        }
        self.notifier = Some(notifier);
        cx.notify();
    }

    fn window_size(&self) -> WindowSize {
        let clamp = |v: usize| u16::try_from(v).unwrap_or(u16::MAX);
        WindowSize {
            num_lines: clamp(self.cells.lines),
            num_cols: clamp(self.cells.columns),
            cell_width: f32::from(self.cell.width).round() as u16,
            cell_height: f32::from(self.cell.height).round() as u16,
        }
    }

    /// Sends `bytes` to the shell, or keeps them until it has started.
    fn write(&mut self, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        match &self.notifier {
            Some(notifier) => notifier.notify(bytes),
            None => self.queued.extend(bytes),
        }
    }

    fn on_event(&mut self, event: TermEvent, cx: &mut Context<Self>) {
        match event {
            TermEvent::Wakeup => cx.notify(),
            TermEvent::PtyWrite(text) => self.write(text.into_bytes()),
            TermEvent::ClipboardStore(_, text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            TermEvent::ClipboardLoad(_, format) => {
                let text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                self.write(format(&text).into_bytes());
            }
            TermEvent::ColorRequest(index, format) => {
                let rgb = self.term.lock().colors()[index].unwrap_or_else(|| {
                    u8::try_from(index).map_or(palette::FOREGROUND, palette::indexed)
                });
                self.write(format(rgb).into_bytes());
            }
            TermEvent::TextAreaSizeRequest(format) => {
                let size = self.window_size();
                self.write(format(size).into_bytes());
            }
            TermEvent::ChildExit(_) | TermEvent::Exit if !self.exited => {
                self.exited = true;
                cx.emit(TerminalEvent::Exited);
            }
            _ => {}
        }
    }

    /// The pane beside the panel shows `dir`: the shell moves there too, but only while it waits
    /// at an empty prompt (nothing typed since the last Enter, no program running).
    pub(crate) fn follow(&mut self, dir: &Path, cx: &mut Context<Self>) {
        if self.exited || self.typed || self.notifier.is_none() || dir == self.dir {
            return;
        }
        if !self.at_prompt() {
            return;
        }
        self.dir = dir.to_path_buf();
        let mut line = self.kind.cd(dir).into_bytes();
        line.push(b'\r');
        self.write(line);
        cx.notify();
    }

    /// Whether the cursor stands right after the shell's prompt.
    fn at_prompt(&self) -> bool {
        let before: String = {
            let term = self.term.lock();
            let grid = term.grid();
            let cursor = grid.cursor.point;
            let row = &grid[cursor.line];
            (0..cursor.column.0.min(term.columns()))
                .map(|c| row[Column(c)].c)
                .collect()
        };
        is_prompt(&before)
    }

    /// Measures a cell from the font as drawn, and fits the grid to the room the panel had
    /// when it was last drawn.
    fn fit(&mut self, window: &mut Window) {
        let font_size = theme::scaled_px(13.);
        let font = Font {
            family: theme::mono_font(),
            ..Font::default()
        };
        let text = window.text_system();
        let id = text.resolve_font(&font);
        let width = text
            .advance(id, font_size, 'M')
            .map_or(font_size * 0.6, |size| size.width);
        self.cell = gpui::size(width, (font_size * 1.3).round());
        let room = self.bounds.get().size;
        if room.width <= px(0.) || room.height <= px(0.) {
            return;
        }
        let cells = Cells {
            columns: ((room.width - padding() * 2.) / self.cell.width)
                .floor()
                .max(2.) as usize,
            lines: ((room.height - padding() * 2.) / self.cell.height)
                .floor()
                .max(1.) as usize,
        };
        if cells != self.cells {
            self.cells = cells;
            self.term.lock().resize(cells);
            let size = self.window_size();
            if let Some(notifier) = &mut self.notifier {
                notifier.on_resize(size);
            }
        }
    }

    /// The grid cell under `position`, and the half of it.
    fn grid_point(&self, position: gpui::Point<Pixels>) -> (GridPoint, Side) {
        let bounds = self.bounds.get();
        let x = f32::from(position.x - bounds.origin.x - padding()) / f32::from(self.cell.width);
        let y = f32::from(position.y - bounds.origin.y - padding()) / f32::from(self.cell.height);
        let (columns, lines, offset) = {
            let term = self.term.lock();
            (
                term.columns(),
                term.screen_lines(),
                term.grid().display_offset(),
            )
        };
        let column = (x.max(0.) as usize).min(columns.saturating_sub(1));
        let row = (y.max(0.) as usize).min(lines.saturating_sub(1));
        let line =
            i32::try_from(row).unwrap_or(i32::MAX) - i32::try_from(offset).unwrap_or(i32::MAX);
        let side = if x.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (GridPoint::new(Line(line), Column(column)), side)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let (point, side) = self.grid_point(event.position);
        let ty = match event.click_count {
            2 => SelectionType::Semantic,
            3.. => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.term.lock().selection = Some(Selection::new(ty, point, side));
        self.selecting = true;
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (point, side) = self.grid_point(event.position);
        if let Some(selection) = &mut self.term.lock().selection {
            selection.update(point, side);
        }
        cx.notify();
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.selecting = false;
        {
            let mut term = self.term.lock();
            if term.selection.as_ref().is_some_and(Selection::is_empty) {
                term.selection = None;
            }
        }
        cx.notify();
    }

    /// Right click: copies what is selected, or pastes, as the Windows console does.
    fn right_click(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if !self.copy(cx) {
            self.paste(cx);
        }
    }

    /// Copies the selection and clears it. `false`: nothing was selected.
    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let mut term = self.term.lock();
        let Some(text) = term.selection_to_string().filter(|t| !t.is_empty()) else {
            return false;
        };
        term.selection = None;
        drop(term);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.notify();
        true
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let mode = *self.term.lock().mode();
        self.typed = true;
        self.term.lock().scroll_display(Scroll::Bottom);
        self.write(keys::paste(&text, mode));
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let lines = match event.delta {
            ScrollDelta::Lines(lines) => lines.y * 3.,
            ScrollDelta::Pixels(pixels) => f32::from(pixels.y) / f32::from(self.cell.height),
        }
        .round() as i32;
        if lines == 0 {
            return;
        }
        let mode = *self.term.lock().mode();
        if mode.contains(TermMode::ALT_SCREEN) {
            // A full-screen program (an editor, a pager) has no scrollback: it scrolls itself.
            let key = if lines > 0 { "\x1b[A" } else { "\x1b[B" };
            self.write(key.repeat(lines.unsigned_abs() as usize).into_bytes());
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let m = &keystroke.modifiers;
        let key = keystroke.key.as_str();
        let selected = self.term.lock().selection.is_some();
        // Copy: Ctrl+Shift+C, Ctrl+Insert, or Ctrl+C over a selection (Windows Terminal's keys).
        let copy = m.control && (key == "insert" || (key == "c" && (m.shift || selected)));
        if copy && self.copy(cx) {
            cx.stop_propagation();
            return;
        }
        if (m.control && !m.alt && key == "v") || (m.shift && key == "insert") {
            self.paste(cx);
            cx.stop_propagation();
            return;
        }
        if m.shift && (key == "pageup" || key == "pagedown") {
            let scroll = if key == "pageup" {
                Scroll::PageUp
            } else {
                Scroll::PageDown
            };
            self.term.lock().scroll_display(scroll);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let mode = *self.term.lock().mode();
        let Some(bytes) = keys::bytes(keystroke, mode) else {
            return;
        };
        // Whether the prompt still holds something the user typed (see `follow`).
        match key {
            "enter" | "escape" => self.typed = false,
            "c" if m.control => self.typed = false,
            _ => self.typed = true,
        }
        {
            let mut term = self.term.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
        }
        self.write(bytes);
        cx.stop_propagation();
    }

    /// The screen's rows: each row's text and its coloured runs.
    fn rows(&self, focused: bool) -> Vec<Row> {
        let term = self.term.lock();
        let content = term.renderable_content();
        let lines = term.screen_lines();
        let offset = i32::try_from(content.display_offset).unwrap_or(i32::MAX);
        let show_cursor = content.mode.contains(TermMode::SHOW_CURSOR)
            && content.cursor.shape != CursorShape::Hidden;
        let cursor = content.cursor.point;
        let mut rows: Vec<StyledRow> = vec![Default::default(); lines];
        // What the rows need is copied out below: the lock is held only while they are read.
        for indexed in content.display_iter {
            let cell = indexed.cell;
            let Ok(row) = usize::try_from(indexed.point.line.0 + offset) else {
                continue;
            };
            if row >= lines || cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let mut fg = palette::resolve(cell.fg, content.colors, bold);
            let mut bg = palette::resolve(cell.bg, content.colors, false);
            if cell.flags.contains(Flags::DIM) {
                fg = palette::dim(fg);
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if content.selection.is_some_and(|s| s.contains(indexed.point)) {
                bg = palette::SELECTION;
            }
            let is_cursor = show_cursor && indexed.point == cursor;
            let mut underline = cell.flags.intersects(Flags::ALL_UNDERLINES);
            if is_cursor {
                if focused {
                    (fg, bg) = (palette::BACKGROUND, palette::FOREGROUND);
                } else {
                    underline = true;
                }
            }
            let style = Style {
                fg,
                bg,
                bold,
                italic: cell.flags.contains(Flags::ITALIC),
                underline,
                strike: cell.flags.contains(Flags::STRIKEOUT),
            };
            let (text, runs) = &mut rows[row];
            let start = text.len();
            text.push(if cell.c == '\0' { ' ' } else { cell.c });
            let end = text.len();
            match runs.last_mut() {
                Some((range, last)) if *last == style && range.end == start => range.end = end,
                _ => runs.push((start..end, style)),
            }
        }
        drop(term);
        rows.into_iter()
            .map(|(text, runs)| {
                let runs = runs
                    .into_iter()
                    .filter(|(_, style)| !style.is_plain())
                    .map(|(range, style)| (range, style.highlight()))
                    .collect();
                (text, runs)
            })
            .collect()
    }
}

/// One screen row as drawn: its text and its styled runs (byte ranges of the text).
type Row = (String, Vec<(Range<usize>, HighlightStyle)>);

/// A row while it is read: its text and the [`Style`] of each run.
type StyledRow = (String, Vec<(Range<usize>, Style)>);

/// How a run of cells is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent text attributes of a cell: bold, italic, underline, strikethrough"
)]
struct Style {
    fg: Rgb,
    bg: Rgb,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

impl Style {
    /// Drawn as the panel's own text is: no run needed.
    fn is_plain(&self) -> bool {
        self.fg == palette::FOREGROUND
            && self.bg == palette::BACKGROUND
            && !self.bold
            && !self.italic
            && !self.underline
            && !self.strike
    }

    fn highlight(self) -> HighlightStyle {
        HighlightStyle {
            color: (self.fg != palette::FOREGROUND).then(|| palette::color(self.fg)),
            background_color: (self.bg != palette::BACKGROUND).then(|| palette::color(self.bg)),
            font_weight: self.bold.then_some(FontWeight::BOLD),
            font_style: self.italic.then_some(FontStyle::Italic),
            underline: self.underline.then_some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            }),
            strikethrough: self.strike.then_some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            }),
            ..HighlightStyle::default()
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit(window);
        let focused = self.focus.is_focused(window);
        let rows = self.rows(focused);
        let bounds = Rc::clone(&self.bounds);
        let cell_height = self.cell.height;
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(palette::color(palette::BACKGROUND))
            .text_color(palette::color(palette::FOREGROUND))
            .font_family(theme::mono_font())
            .text_size(theme::scaled_px(13.))
            .line_height(cell_height)
            .cursor_text()
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::right_click))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_scroll(cx.listener(Self::scroll))
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, (), _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .p(padding())
                    .flex()
                    .flex_col()
                    .children(rows.into_iter().map(|(text, runs)| {
                        div()
                            .h(cell_height)
                            .flex_none()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(StyledText::new(text).with_highlights(runs))
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_are_told_from_typing_and_output() {
        if cfg!(windows) {
            assert!(is_prompt(r"C:\Users\momo>"));
            assert!(is_prompt(r"PS C:\Users\momo> "));
            assert!(is_prompt(r"\\server\share>"));
            assert!(!is_prompt(r"C:\Users\momo>dir"));
            assert!(!is_prompt("Press any key to continue . . ."));
            assert!(!is_prompt(""));
        } else {
            assert!(is_prompt("momo@gb10:~$ "));
            assert!(!is_prompt("momo@gb10:~$ ls"));
        }
    }

    #[test]
    fn cd_lines_quote_the_folder() {
        let dir = Path::new(r"C:\it's here");
        if cfg!(windows) {
            assert_eq!(
                TerminalKind::CommandPrompt.cd(dir),
                r#"cd /d "C:\it's here""#
            );
            assert_eq!(
                TerminalKind::PowerShell.cd(dir),
                r"Set-Location -LiteralPath 'C:\it''s here'"
            );
        } else {
            assert_eq!(
                TerminalKind::PowerShell.cd(Path::new("/tmp/it's")),
                r"cd -- '/tmp/it'\''s'"
            );
        }
    }
}
