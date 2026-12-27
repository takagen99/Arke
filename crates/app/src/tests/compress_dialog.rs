// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! GPUI tests for "Compress to…": the menu has it beside "Compress to “name.zip”", the dialog
//! asks for the name, zip or 7z, the level and a password, and checks the name and that the
//! passwords match before anything is made.
//!
//! Compressing writes a real disk, so the folder is a real one under %TEMP%. Nothing here
//! encrypts by default: anti-ransomware tools quarantine a test process that does (see
//! `arke_core`'s `archive/tests/formats.rs`); the test that does is ignored.

use super::screen::{self, Screen};
use super::*;
use crate::compress_dialog::{CompressDialog, CompressDialogCancel};
use crate::text_input::TextInput;

/// `%TEMP%\arke-compress-dialog-<tag>-<random>\Report` with `a.txt`, `b.txt` and `c.txt`.
fn sandbox(tag: &str) -> (PathBuf, tempfile::TempDir) {
    let guard = tempfile::Builder::new()
        .prefix(&format!("arke-compress-dialog-{tag}-"))
        .tempdir()
        .unwrap();
    let dir = guard.path().join("Report");
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(name), format!("this is {name}")).unwrap();
    }
    (dir, guard)
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
) -> (
    Entity<Workspace>,
    Entity<Explorer>,
    &'a mut VisualTestContext,
) {
    let fs = FakeFs::new();
    fs.insert_dir(
        dir,
        vec![file("a.txt", 9), file("b.txt", 9), file("c.txt", 9)],
    );
    let path = dir.to_string_lossy().into_owned();
    let (ws, cx) = setup_workspace(cx, fs, &path);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(&path));
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(900.)));
    screen::connect(cx);
    (ws, view, cx)
}

/// Gives `input` the keyboard, as a click in it does.
fn focus(input: &Entity<TextInput>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.focus(&gpui::Focusable::focus_handle(input.read(cx), cx), cx));
    cx.run_until_parked();
}

/// What the dialog says is wrong, read out as an alert.
fn alert(cx: &mut VisualTestContext) -> Option<String> {
    Screen::read(cx)
        .with_role("Alert")
        .map(|n| n.label().to_owned())
        .next()
}

/// Enter in `input`.
fn enter_in(input: &Entity<TextInput>, cx: &mut VisualTestContext) {
    focus(input, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

fn open_dialog(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> Option<Entity<CompressDialog>> {
    ws.update(cx, |ws, _| ws.compress_dialog_for_test())
}

/// Selects `names`, opens the menu on the first and picks "Compress to…"; returns the menu's
/// labels.
fn ask(view: &Entity<Explorer>, cx: &mut VisualTestContext, names: &[&str]) -> Vec<String> {
    let row = view
        .update(cx, |v, _| {
            v.selection
                .select_names(names.iter().map(|n| Arc::<str>::from(*n)));
            view_names(v).iter().position(|n| n == names[0])
        })
        .expect("listed");
    right_click(view, cx, Some(row));
    let labels = menu_labels(view, cx).unwrap();
    run_command(view, cx, MenuCommand::CompressAs);
    labels
}

/// Waits for `path` to be made and the job to be over.
fn wait_made(view: &Entity<Explorer>, cx: &mut VisualTestContext, path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        cx.run_until_parked();
        if path.is_file() && view.update(cx, |v, _| v.archives.jobs.is_empty()) {
            return;
        }
        assert!(Instant::now() < deadline, "{} made", path.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Extracts `archive` (with `password`) and reads `a.txt` back, on a thread of its own as the app
/// does.
fn read_back(
    archive: &Path,
    password: Option<&str>,
) -> Result<String, arke_core::archive::ArchiveError> {
    let (archive, password) = (archive.to_path_buf(), password.map(str::to_owned));
    std::thread::spawn(move || read_back_here(&archive, password.as_deref()))
        .join()
        .unwrap()
}

fn read_back_here(
    archive: &Path,
    password: Option<&str>,
) -> Result<String, arke_core::archive::ArchiveError> {
    use arke_core::archive::{ExtractOptions, archive_kind, extract};
    let out = archive.with_extension(format!("{}.out", password.map_or(0, str::len)));
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let name = archive.file_name().unwrap().to_string_lossy();
    let opts = ExtractOptions {
        cancel: &cancel,
        progress: &|_| {},
        decode_legacy: &|raw| String::from_utf8_lossy(raw).into_owned(),
        local_time: &|_| None,
        password,
        workers: 1,
        taken: None,
    };
    extract(archive, &out, archive_kind(&name).unwrap(), &opts)?;
    Ok(std::fs::read_to_string(out.join("a.txt")).unwrap())
}

/// The menu keeps "Compress to “Report.zip”" and has "Compress to…" too; the dialog starts with
/// that name, and Enter in it makes the archive as chosen.
#[gpui::test]
fn compress_to_asks_then_makes_a_7z(cx: &mut TestAppContext) {
    let (dir, _guard) = sandbox("7z");
    let (ws, view, cx) = open(cx, &dir);
    let labels = ask(&view, cx, &["a.txt", "b.txt"]);
    let quick = t!("menu.compress", name = "Report.zip").into_owned();
    let asks = t!("menu.compress_as").into_owned();
    let at = |label: &str| labels.iter().position(|l| l == label);
    assert!(at(&quick).is_some(), "{labels:?}");
    assert_eq!(at(&asks), at(&quick).map(|i| i + 1), "{labels:?}");

    let dialog = open_dialog(&ws, cx).expect("the dialog is open");
    let [name, password, _] = dialog.update(cx, |d, _| d.inputs_for_test());
    assert_eq!(name.update(cx, |n, _| n.text().to_owned()), "Report");
    // The extension typed too is taken off, not doubled.
    name.update(cx, |n, cx| n.set_text("Report.7Z", cx));
    assert!(password.update(cx, |p, _| p.is_masked()));
    screen::click(cx, "7z");
    screen::click(cx, &t!("compress_dialog.fast"));
    assert_eq!(Screen::read(cx).named("7z").toggled(), Some("True"));
    // No password, no encryption to choose.
    assert!(Screen::read(cx).find("AES-256").is_none());
    // Enter in the name compresses.
    enter_in(&name, cx);
    let made = dir.join("Report.7z");
    wait_made(&view, cx, &made);
    assert!(open_dialog(&ws, cx).is_none());
    assert!(!dir.join("Report.zip").exists());
    assert_eq!(read_back(&made, None).unwrap(), "this is a.txt");
    assert_eq!(view.update(cx, |v, _| v.error.clone()), None);
}

/// A name that can't be a file's, or passwords that differ, keep the dialog open and say so;
/// shown as typed, the password needs no confirming. Cancelling makes nothing.
#[gpui::test]
fn the_dialog_checks_the_name_and_the_passwords(cx: &mut TestAppContext) {
    let (dir, _guard) = sandbox("checks");
    let (ws, view, cx) = open(cx, &dir);
    ask(&view, cx, &["a.txt"]);
    let dialog = open_dialog(&ws, cx).expect("the dialog is open");
    let [name, password, confirm] = dialog.update(cx, |d, _| d.inputs_for_test());
    let submit = |cx: &mut VisualTestContext| {
        enter_in(&name, cx);
        assert!(open_dialog(&ws, cx).is_some(), "it stays open");
        alert(cx)
    };

    name.update(cx, |n, cx| n.set_text("bad:name", cx));
    let problem = submit(cx);
    assert!(problem.is_some(), "a name with a colon");
    // Only the extension is no name either.
    name.update(cx, |n, cx| n.set_text(".zip", cx));
    assert!(submit(cx).is_some(), "only the extension");

    name.update(cx, |n, cx| n.set_text("Fine", cx));
    password.update(cx, |p, cx| p.set_text("one", cx));
    confirm.update(cx, |p, cx| p.set_text("two", cx));
    assert_eq!(
        submit(cx),
        Some(t!("compress_dialog.mismatch").into_owned())
    );
    // A password shows how it encrypts: a zip's choice, ZipCrypto first.
    assert_eq!(Screen::read(cx).named("ZipCrypto").toggled(), Some("True"));

    // The confirmation has the keyboard (it was wrong). Shown as typed it goes, and the keyboard
    // to the password.
    focus(&confirm, cx);
    let show = t!("archive_password.show").into_owned();
    screen::click(cx, &show);
    assert!(!password.update(cx, |p, _| p.is_masked()));
    assert_eq!(confirm.update(cx, |p, _| p.text().to_owned()), "");
    assert_eq!(alert(cx), None);
    screen::click(cx, &show);
    assert!(password.update(cx, |p, _| p.is_masked()));

    cx.dispatch_action(CompressDialogCancel);
    cx.run_until_parked();
    assert!(open_dialog(&ws, cx).is_none());
    // The passwords don't stay behind in the inputs.
    assert_eq!(password.update(cx, |p, _| p.text().to_owned()), "");
    assert!(view.update(cx, |v, _| v.archives.jobs.is_empty()));
    let names: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    assert_eq!(names.len(), 3, "nothing was made");
}

/// With a password a zip needs it to come out again (the method in it is checked in
/// `arke_core`'s `archive/tests/packing.rs`).
#[gpui::test]
#[ignore = "encrypts, which anti-ransomware tools quarantine; run with --ignored"]
fn a_zip_with_a_password_needs_it(cx: &mut TestAppContext) {
    let (dir, _guard) = sandbox("password");
    let (ws, view, cx) = open(cx, &dir);
    ask(&view, cx, &["a.txt"]);
    let dialog = open_dialog(&ws, cx).expect("the dialog is open");
    let [_, password, confirm] = dialog.update(cx, |d, _| d.inputs_for_test());
    password.update(cx, |p, cx| p.set_text("pear", cx));
    confirm.update(cx, |p, cx| p.set_text("pear", cx));
    enter_in(&confirm, cx);
    let made = dir.join("a.zip");
    wait_made(&view, cx, &made);
    assert!(matches!(
        read_back(&made, None),
        Err(arke_core::archive::ArchiveError::Encrypted)
    ));
    assert_eq!(read_back(&made, Some("pear")).unwrap(), "this is a.txt");
}
