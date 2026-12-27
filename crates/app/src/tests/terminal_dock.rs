// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! GPUI tests for the terminal panel docked on the right of a tab: a real Command Prompt opened
//! from a folder's menu, typed into, following the pane to another folder and closing on `exit`.
//! Windows only: it runs cmd.exe through ConPTY.

use super::*;
use crate::terminal::TerminalView;

/// `%TEMP%\arke-terminal-<random>` with a folder `sub`.
fn sandbox() -> (PathBuf, tempfile::TempDir) {
    let guard = tempfile::Builder::new()
        .prefix("arke-terminal-")
        .tempdir()
        .unwrap();
    // The prompt shows the long path; a short 8.3 one would differ.
    let dir = std::fs::canonicalize(guard.path())
        .map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\")))
        .unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    (dir, guard)
}

/// Waits until the panel's screen shows `text`, failing with what it shows instead.
fn wait_screen(view: &Entity<TerminalView>, cx: &mut VisualTestContext, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        let screen = view.update(cx, |v, _| v.screen_for_test());
        if screen.contains(text) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "no {text:?} on the screen:\n{screen}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui::test]
#[cfg_attr(not(windows), ignore = "runs cmd.exe")]
fn a_command_prompt_docks_runs_follows_and_exits(cx: &mut TestAppContext) {
    let (dir, _guard) = sandbox();
    let fs = FakeFs::new();
    fs.insert_dir(&dir, vec![super::dir("sub")]);
    fs.insert_dir(dir.join("sub"), Vec::new());
    let path = dir.to_string_lossy().into_owned();
    let (ws, cx) = setup_workspace(cx, fs, &path);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(&path));

    // The folder's empty space: "Open Command Prompt in side pane".
    right_click(&view, cx, None);
    let labels = menu_labels(&view, cx).unwrap();
    let label = t!("menu.open_cmd_pane").into_owned();
    assert!(labels.contains(&label), "{labels:?}");
    run_command(&view, cx, MenuCommand::OpenCmdPane);
    let terminal = ws
        .update(cx, |ws, _| ws.terminal_for_test())
        .expect("the panel is docked");
    // The prompt in the folder, and what is typed runs there.
    wait_screen(&terminal, cx, &format!("{path}>"));
    cx.simulate_keystrokes("e c h o space h e l l o enter");
    wait_screen(&terminal, cx, "hello");

    // Its left edge drags: the panel grows into the panes' room, past its first width.
    cx.simulate_resize(gpui::size(gpui::px(1600.), gpui::px(900.)));
    cx.run_until_parked();
    let edge = |cx: &mut VisualTestContext| {
        cx.debug_bounds("terminal-divider")
            .expect("the panel's edge is drawn")
    };
    let before = edge(cx);
    let at = before.center();
    let to = at - gpui::point(gpui::px(300.), gpui::px(0.));
    let none = gpui::Modifiers::none();
    cx.simulate_mouse_down(at, gpui::MouseButton::Left, none);
    cx.run_until_parked();
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
    cx.run_until_parked();
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
    cx.run_until_parked();
    let after = edge(cx);
    assert!(
        after.left() < before.left() - gpui::px(250.),
        "the edge moved with the pointer: {before:?} then {after:?}"
    );

    // A window shortcut that is a shell key goes to the shell: Ctrl+W doesn't close the tab.
    let tabs = ws.update(cx, |ws, cx| tab_paths(ws, cx).len());
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert_eq!(ws.update(cx, |ws, cx| tab_paths(ws, cx).len()), tabs);
    assert!(ws.update(cx, |ws, _| ws.terminal_for_test()).is_some());
    cx.simulate_keystrokes("escape");

    // The pane moves on while the prompt is empty: the shell follows.
    let sub = dir.join("sub");
    view.update(cx, |v, cx| {
        v.navigate(sub.clone(), arke_core::NavKind::New, cx);
    });
    wait_screen(&terminal, cx, &format!("{}>", sub.display()));

    // `exit` ends the shell, and the panel goes.
    let focus = terminal.update(cx, |v, cx| gpui::Focusable::focus_handle(v, cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("e x i t enter");
    let deadline = Instant::now() + Duration::from_secs(20);
    while ws.update(cx, |ws, _| ws.terminal_for_test()).is_some() {
        assert!(Instant::now() < deadline, "the panel stayed after exit");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }

    // Opened again, its ✕ at the top right closes it.
    right_click(&view, cx, None);
    run_command(&view, cx, MenuCommand::OpenCmdPane);
    assert!(ws.update(cx, |ws, _| ws.terminal_for_test()).is_some());
    let close = cx
        .debug_bounds("terminal-close")
        .expect("the panel's close button is drawn");
    cx.simulate_click(close.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        ws.update(cx, |ws, _| ws.terminal_for_test()).is_none(),
        "✕ closed it"
    );
}
