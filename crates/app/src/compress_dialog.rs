// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! "Compress to…": the name of the new archive, zip or 7z, how hard it is compressed, and a
//! password if it gets one. A few choices rather than 7-Zip's dozens: Enter takes them as they
//! stand, which is what "Compress to “name.zip”" does at once.
//!
//! The password lives only in this dialog's inputs and the compression it starts: never logged,
//! never saved, not copyable while hidden, as the archive password dialog keeps its own.

use arke_core::archive::{ArchiveFormat, CompressLevel, ZipEncryption};
use gpui::{
    App, ClickEvent, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    SharedString, Subscription, Window, actions, div, prelude::*,
};
use rust_i18n::t;

use crate::a11y::A11yExt as _;
use crate::components::Checkbox;
use crate::keynav::KeyStop;
use crate::net_dialog::{field, label};
use crate::text_input::{InputEvent, TextInput};
use crate::theme;

actions!(compress_dialog, [CompressDialogCancel]);

const CONTEXT: &str = "CompressDialog";

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        CompressDialogCancel,
        Some(CONTEXT),
    )]);
}

/// What a pane asks to compress: its selection, the name "Compress to" would give the archive
/// and the folder it goes in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompressAsk {
    pub(crate) targets: Vec<(std::path::PathBuf, bool)>,
    pub(crate) stem: String,
    pub(crate) folder: std::path::PathBuf,
}

/// What the dialog was answered with: the new archive and how it is made.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CompressChoice {
    /// Its name without the extension; a number is added if it is taken.
    pub(crate) stem: String,
    pub(crate) format: ArchiveFormat,
    pub(crate) level: CompressLevel,
    /// `None`: no password.
    pub(crate) password: Option<String>,
    /// For a zip with a password.
    pub(crate) zip_encryption: ZipEncryption,
    /// For a 7z with a password: its file names need the password too.
    pub(crate) hide_names: bool,
}

impl CompressChoice {
    /// "Compress to “name.zip”": a plain zip, normal compression, no password.
    pub(crate) fn zip(stem: String) -> Self {
        Self {
            stem,
            format: ArchiveFormat::Zip,
            level: CompressLevel::Normal,
            password: None,
            zip_encryption: ZipEncryption::default(),
            hide_names: false,
        }
    }
}

/// The password stays out of logs and test failures.
impl std::fmt::Debug for CompressChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompressChoice")
            .field("stem", &self.stem)
            .field("format", &self.format)
            .field("level", &self.level)
            .field("password", &self.password.as_ref().map(|_| "…"))
            .field("zip_encryption", &self.zip_encryption)
            .field("hide_names", &self.hide_names)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CompressDialogEvent {
    /// Compress so.
    Submit(CompressChoice),
    /// Cancelled or closed.
    Closed,
}

/// Why Compress doesn't go ahead yet.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Problem {
    /// The name can't be a file's.
    Name(String),
    /// The two passwords differ.
    Mismatch,
}

pub(crate) struct CompressDialog {
    /// The folder the archive goes in, as shown.
    folder: String,
    format: ArchiveFormat,
    level: CompressLevel,
    zip_encryption: ZipEncryption,
    hide_names: bool,
    /// The password is shown as typed, and needs no confirming.
    show_password: bool,
    /// What the last press of Compress found wrong; cleared by typing.
    problem: Option<Problem>,
    /// Cancelled, and fading out until the window drops it.
    leaving: bool,
    focus: FocusHandle,
    name: Entity<TextInput>,
    password: Entity<TextInput>,
    confirm: Entity<TextInput>,
    _inputs: [Subscription; 3],
}

impl EventEmitter<CompressDialogEvent> for CompressDialog {}

impl Focusable for CompressDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl CompressDialog {
    /// `stem`: the name "Compress to" would give it; `folder`: where it goes.
    pub(crate) fn new(
        stem: String,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            let mut input = TextInput::new("", cx).key_stop();
            input.set_text(stem, cx);
            input.select_all_text(cx);
            input
        });
        let secret = |cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = TextInput::new("", cx).key_stop();
                input.set_masked(true, cx);
                input
            })
        };
        let password = secret(cx);
        let confirm = secret(cx);
        let inputs = [
            cx.subscribe_in(&name, window, Self::on_input),
            cx.subscribe_in(&password, window, Self::on_input),
            cx.subscribe_in(&confirm, window, Self::on_input),
        ];
        window.focus(&name.focus_handle(cx), cx);
        Self {
            folder,
            format: ArchiveFormat::Zip,
            level: CompressLevel::Normal,
            zip_encryption: ZipEncryption::ZipCrypto,
            hide_names: true,
            show_password: false,
            problem: None,
            leaving: false,
            focus: cx.focus_handle(),
            name,
            password,
            confirm,
            _inputs: inputs,
        }
    }

    /// Enter compresses and Esc cancels in any input; typing clears what was wrong, and a
    /// password typed shows how it encrypts.
    fn on_input(
        &mut self,
        _: &Entity<TextInput>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Confirm => self.submit(window, cx),
            InputEvent::Cancel => self.cancel(cx),
            InputEvent::Changed => {
                self.problem = None;
                cx.notify();
            }
        }
    }

    fn has_password(&self, cx: &App) -> bool {
        !self.password.read(cx).text().is_empty()
    }

    /// What the dialog says now, or why it can't be done yet (and the input to go back to).
    fn choice(&self, cx: &App) -> Result<CompressChoice, (Problem, Entity<TextInput>)> {
        let extension = self.format.extension();
        let typed = self.name.read(cx).text().trim();
        // "Report.zip" typed for a zip is "Report", not "Report.zip.zip".
        let stem = match typed.rsplit_once('.') {
            Some((stem, ext)) if ext.eq_ignore_ascii_case(extension) => stem.trim_end(),
            _ => typed,
        }
        .to_owned();
        let file = format!("{stem}.{extension}");
        if let Err(problem) = arke_core::path::validate_file_name(&stem)
            .and_then(|()| arke_core::path::validate_file_name(&file))
        {
            return Err((Problem::Name(problem.to_string()), self.name.clone()));
        }
        let password = self.password.read(cx).text().to_owned();
        if !self.show_password && password != self.confirm.read(cx).text() {
            return Err((Problem::Mismatch, self.confirm.clone()));
        }
        Ok(CompressChoice {
            stem,
            format: self.format,
            level: self.level,
            password: (!password.is_empty()).then_some(password),
            zip_encryption: self.zip_encryption,
            hide_names: self.hide_names,
        })
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leaving {
            return;
        }
        match self.choice(cx) {
            Ok(choice) => {
                self.clear_passwords(cx);
                self.leaving = true;
                cx.emit(CompressDialogEvent::Submit(choice));
            }
            Err((problem, input)) => {
                self.problem = Some(problem);
                window.focus(&input.focus_handle(cx), cx);
                cx.notify();
            }
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.leaving {
            return;
        }
        self.clear_passwords(cx);
        // The window keeps it a moment to fade out (`Workspace::on_compress_dialog`).
        self.leaving = true;
        cx.emit(CompressDialogEvent::Closed);
    }

    fn clear_passwords(&self, cx: &mut Context<Self>) {
        for input in [&self.password, &self.confirm] {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
    }

    /// Shows the password as typed, or as dots again. Shown, it needs no confirming: what was
    /// typed in the confirmation goes, and the keyboard with it goes to the password.
    fn set_show_password(&mut self, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        if show && self.confirm.focus_handle(cx).is_focused(window) {
            window.focus(&self.password.focus_handle(cx), cx);
        }
        self.show_password = show;
        self.password
            .update(cx, |input, cx| input.set_masked(!show, cx));
        if show {
            self.confirm.update(cx, |input, cx| input.set_text("", cx));
        }
        if self.problem == Some(Problem::Mismatch) {
            self.problem = None;
        }
        cx.notify();
    }

    fn set_format(&mut self, format: ArchiveFormat, cx: &mut Context<Self>) {
        self.format = format;
        // A name that was fine may not be with the other extension, and the other way round.
        if matches!(self.problem, Some(Problem::Name(_))) {
            self.problem = None;
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn inputs_for_test(&self) -> [Entity<TextInput>; 3] {
        [
            self.name.clone(),
            self.password.clone(),
            self.confirm.clone(),
        ]
    }

    fn problem_text(problem: &Problem) -> String {
        match problem {
            Problem::Name(text) => text.clone(),
            Problem::Mismatch => t!("compress_dialog.mismatch").into_owned(),
        }
    }
}

/// One choice of a row of segments: raised while it is the one, greyed while it can't be had.
fn segment(
    id: ElementId,
    text: SharedString,
    on: bool,
    enabled: bool,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let selector = format!("{id}");
    div()
        .id(id)
        .debug_selector(move || selector)
        .a11y(gpui::Role::RadioButton, text.clone())
        .aria_toggled(crate::a11y::toggled(on))
        .a11y_disabled(!enabled)
        .h(theme::h_ctl_sm())
        .px(theme::s_8())
        .flex()
        .items_center()
        .text_size(theme::fs_12())
        .whitespace_nowrap()
        .when(on || enabled, |d| {
            crate::components::segment(d, on, theme::text_subtle())
        })
        // Every choice that can be had is a Tab stop, the one chosen too; Space or Enter picks it.
        .when(enabled, KeyStop::key_stop)
        .when(!on && enabled, |d| d.cursor_pointer().on_click(click))
        .when(!enabled, |d| d.text_color(theme::text_disabled()))
        .child(text)
}

/// A labelled row of segments.
fn choices(name: String, group: &'static str, segments: Vec<gpui::AnyElement>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(theme::s_4())
        .child(label(name.clone()))
        .child(
            crate::components::Segmented::new()
                .into_div()
                .id(group)
                .debug_selector(move || group.to_owned())
                .a11y(gpui::Role::RadioGroup, name)
                .flex_none()
                .self_start()
                .items_center()
                .children(segments),
        )
}

/// The dialog's parts, top to bottom.
impl CompressDialog {
    /// The archive's name, its extension beside it and the folder it goes in.
    fn name_section(&self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let extension = format!(".{}", self.format.extension());
        div()
            .flex()
            .flex_col()
            .gap(theme::s_4())
            .child(label(t!("compress_dialog.name").into_owned()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_6())
                    .child(field(&self.name, window, cx).flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme::text_muted())
                            .child(extension),
                    ),
            )
            .child(
                div()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .truncate()
                    .child(t!("compress_dialog.in_folder", folder = self.folder).into_owned()),
            )
    }

    /// Zip or 7z, and how hard.
    fn format_and_level(&self, cx: &mut Context<Self>) -> gpui::Div {
        let formats = [(ArchiveFormat::Zip, "Zip"), (ArchiveFormat::SevenZip, "7z")]
            .into_iter()
            .map(|(format, text)| {
                segment(
                    ("compress-format", format as usize).into(),
                    text.into(),
                    self.format == format,
                    true,
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.set_format(format, cx)),
                )
                .into_any_element()
            })
            .collect();
        let levels = [
            (CompressLevel::Fast, t!("compress_dialog.fast")),
            (CompressLevel::Normal, t!("compress_dialog.normal")),
            (CompressLevel::Smallest, t!("compress_dialog.smallest")),
        ]
        .into_iter()
        .map(|(level, text)| {
            segment(
                ("compress-level", level as usize).into(),
                text.into_owned().into(),
                self.level == level,
                true,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.level = level;
                    cx.notify();
                }),
            )
            .into_any_element()
        })
        .collect();
        div()
            .flex()
            .flex_wrap()
            .gap(theme::s_16())
            .child(choices(
                t!("compress_dialog.format").into_owned(),
                "compress-format",
                formats,
            ))
            .child(choices(
                t!("compress_dialog.level").into_owned(),
                "compress-level",
                levels,
            ))
    }

    /// The password, its confirmation while it is hidden, and "Show password".
    fn password_section(&self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let show = self.show_password;
        let this = cx.entity().downgrade();
        div()
            .flex()
            .flex_col()
            .gap(theme::s_4())
            .child(label(t!("compress_dialog.password").into_owned()))
            .child(field(&self.password, window, cx))
            .when(!show, |d| {
                d.child(label(t!("compress_dialog.confirm").into_owned()))
                    .child(field(&self.confirm, window, cx))
            })
            .when(crate::a11y::active(), |d| {
                d.child(crate::a11y::end_label_scope())
            })
            .child(
                Checkbox::new(
                    "compress-show-password",
                    t!("archive_password.show").into_owned(),
                    show,
                )
                .key_stop()
                .on_toggle(move |want, window, cx| {
                    let _ = this.update(cx, |this, cx| this.set_show_password(want, window, cx));
                }),
            )
    }

    /// How the password encrypts: a zip's choice, a 7z's AES-256 and whether its names are
    /// hidden too. Shown once there is a password.
    fn encryption_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let zip = self.format == ArchiveFormat::Zip;
        // A 7z is AES-256 only.
        let methods = [
            (ZipEncryption::ZipCrypto, "ZipCrypto"),
            (ZipEncryption::Aes256, "AES-256"),
        ]
        .into_iter()
        .map(|(method, text)| {
            let on = if zip {
                self.zip_encryption == method
            } else {
                method == ZipEncryption::Aes256
            };
            segment(
                ("compress-encryption", method as usize).into(),
                text.into(),
                on,
                zip,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.zip_encryption = method;
                    cx.notify();
                }),
            )
            .into_any_element()
        })
        .collect();
        let note = if !zip {
            t!("compress_dialog.aes_7z")
        } else if self.zip_encryption == ZipEncryption::ZipCrypto {
            t!("compress_dialog.zipcrypto_note")
        } else {
            t!("compress_dialog.aes_zip_note")
        };
        let this = cx.entity().downgrade();
        div()
            .flex()
            .flex_col()
            .gap(theme::s_6())
            .child(choices(
                t!("compress_dialog.encryption").into_owned(),
                "compress-encryption",
                methods,
            ))
            .child(
                div()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .child(note.into_owned()),
            )
            .when(!zip, |d| {
                d.child(
                    Checkbox::new(
                        "compress-hide-names",
                        t!("compress_dialog.hide_names").into_owned(),
                        self.hide_names,
                    )
                    .key_stop()
                    .on_toggle(move |want, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.hide_names = want;
                            cx.notify();
                        });
                    }),
                )
            })
    }
}

impl Render for CompressDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::components::{Button, Dialog, DialogButtons, DialogWidth, error_line};
        let problem = self.problem.as_ref().map(Self::problem_text);
        Dialog::new("compress-dialog", t!("compress_dialog.title").into_owned())
            .width(DialogWidth::Form)
            .leaving(self.leaving.then(|| "compress-dialog-leave".into()))
            .key_context(CONTEXT)
            .focus_scope(&self.focus)
            .on_action(cx.listener(|this, _: &CompressDialogCancel, _, cx| this.cancel(cx)))
            .on_dismiss(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| this.cancel(cx)))
            .child(self.name_section(window, cx))
            .child(self.format_and_level(cx))
            .when(crate::a11y::active(), |d| {
                d.child(crate::a11y::end_label_scope())
            })
            .child(self.password_section(window, cx))
            .when(self.has_password(cx), |d| {
                d.child(self.encryption_section(cx))
            })
            .when_some(problem, |d, problem| {
                // Read out as it appears.
                d.child(
                    error_line(problem.clone())
                        .id("compress-problem")
                        .a11y_live(gpui::Role::Alert, problem),
                )
            })
            .buttons(DialogButtons::new(
                Button::new("compress-cancel", t!("confirm.cancel").into_owned())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cancel(cx))),
                Button::new("compress-ok", t!("compress_dialog.ok").into_owned()).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.submit(window, cx)),
                ),
            ))
    }
}
