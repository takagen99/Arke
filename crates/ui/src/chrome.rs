// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The window's title bar and frame, which Arke draws itself.
//!
//! On Windows the system still runs them: an element marked as a [`WindowControlArea`] answers
//! the system's hit test, so a press there drags the window, a double click maximizes it and the
//! caption buttons get the snap layouts menu, while the system's invisible border resizes it.
//!
//! X11 and Wayland ask no such question: with client-side decorations the window does all of it
//! itself, from the mouse events. [`ChromeExt::caption_area`] does that for each area, and
//! [`resize_frame`] gives the window edges to resize it by. Nor is there a system frame to cast a
//! shadow: [`client_frame`] draws one in a clear margin around the window, as GTK does for its own
//! client-side decorations, so the window stands out over a white one.

#[cfg(not(windows))]
use gpui::{
    AnyElement, CursorStyle, Decorations, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ResizeEdge, Window, div, prelude::*,
};
use gpui::{InteractiveElement, WindowControlArea};

/// Title bar parts for elements.
pub trait ChromeExt: InteractiveElement + Sized {
    /// Marks this element as `area` of the title bar: an empty stretch that moves the window
    /// (double click maximizes or restores it), or a caption button.
    ///
    /// Only ever a sibling of other controls, never around one: on Windows the system asks about
    /// the topmost area under the pointer, so an area around a control takes its clicks.
    #[must_use]
    fn caption_area(self, area: WindowControlArea) -> Self {
        #[cfg(not(windows))]
        let this = drive_area(self, area);
        #[cfg(windows)]
        let this = self;
        this.window_control_area(area)
    }
}

impl<E: InteractiveElement> ChromeExt for E {}

/// The window decorations to ask for when opening a window: Arke draws its own title bar.
/// Windows ignores the request (its frame keeps only the border and the snap layouts).
pub const DECORATIONS: gpui::WindowDecorations = gpui::WindowDecorations::Client;

/// Which caption area the left button went down in, so its release there is a click and a move
/// from it drags the window. One pointer: one press at a time across all windows.
#[cfg(not(windows))]
static PRESSED: parking_lot::Mutex<Option<WindowControlArea>> = parking_lot::Mutex::new(None);

#[cfg(not(windows))]
fn pressed() -> parking_lot::MutexGuard<'static, Option<WindowControlArea>> {
    PRESSED.lock()
}

/// What the system does for `area` on Windows, done here from the mouse events. The press isn't
/// consumed, so the element's own handlers (ending a path edit, say) still run.
#[cfg(not(windows))]
fn drive_area<E: InteractiveElement>(element: E, area: WindowControlArea) -> E {
    element
        .on_mouse_down(
            MouseButton::Left,
            move |e: &MouseDownEvent, window: &mut Window, _| {
                if area == WindowControlArea::Drag && crate::press::is_double_click(e.click_count) {
                    *pressed() = None;
                    window.zoom_window();
                } else {
                    *pressed() = Some(area);
                }
            },
        )
        .on_mouse_move(move |e: &MouseMoveEvent, window: &mut Window, _| {
            if area != WindowControlArea::Drag || e.pressed_button != Some(MouseButton::Left) {
                return;
            }
            let mut pressed = pressed();
            if *pressed == Some(WindowControlArea::Drag) {
                *pressed = None;
                drop(pressed);
                // The compositor moves the window from here; the release never comes back.
                window.start_window_move();
            }
        })
        .on_mouse_up(
            MouseButton::Left,
            move |_: &MouseUpEvent, window: &mut Window, _| {
                if pressed().take() != Some(area) {
                    return;
                }
                match area {
                    WindowControlArea::Min => window.minimize_window(),
                    // Toggles: restores a maximized window.
                    WindowControlArea::Max => window.zoom_window(),
                    WindowControlArea::Close => window.remove_window(),
                    WindowControlArea::Drag => {}
                }
            },
        )
}

/// How far in from the window's edge a press resizes it, at 100%.
#[cfg(not(windows))]
const RESIZE_REACH: f32 = 5.;

/// The window's edges and corners as handles that resize it, laid over the content (put it last
/// in the window's root, which must be `relative`). `None` where the system resizes the window
/// itself: with server-side decorations, and while the window is maximized or full screen. An
/// edge tiled against another window or the screen has no handle.
#[cfg(not(windows))]
pub fn resize_frame(window: &Window) -> Option<AnyElement> {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return None;
    };
    if window.is_maximized() || window.is_fullscreen() {
        return None;
    }
    let reach = crate::theme::scaled_px(RESIZE_REACH);
    // A corner takes this much of each edge it ends, so a diagonal resize is easy to hit.
    let corner = reach * 4.;
    let (top, bottom, left, right) = (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right);
    let mut frame = div().absolute().inset_0();
    // Edges first: the corners' strips go on top of their ends.
    for (edge, open) in [
        (ResizeEdge::Top, top),
        (ResizeEdge::Bottom, bottom),
        (ResizeEdge::Left, left),
        (ResizeEdge::Right, right),
    ] {
        if open {
            let strip = handle(edge, 0);
            frame = frame.child(match edge {
                ResizeEdge::Top => strip.top_0().left_0().right_0().h(reach),
                ResizeEdge::Bottom => strip.bottom_0().left_0().right_0().h(reach),
                ResizeEdge::Left => strip.top_0().bottom_0().left_0().w(reach),
                _ => strip.top_0().bottom_0().right_0().w(reach),
            });
        }
    }
    for (edge, open) in [
        (ResizeEdge::TopLeft, top && left),
        (ResizeEdge::TopRight, top && right),
        (ResizeEdge::BottomLeft, bottom && left),
        (ResizeEdge::BottomRight, bottom && right),
    ] {
        if !open {
            continue;
        }
        // Along the top or bottom edge, then along the side.
        let along = handle(edge, 1).w(corner).h(reach);
        let side = handle(edge, 2).w(reach).h(corner);
        let (along, side) = match edge {
            ResizeEdge::TopLeft => (along.top_0().left_0(), side.top_0().left_0()),
            ResizeEdge::TopRight => (along.top_0().right_0(), side.top_0().right_0()),
            ResizeEdge::BottomLeft => (along.bottom_0().left_0(), side.bottom_0().left_0()),
            _ => (along.bottom_0().right_0(), side.bottom_0().right_0()),
        };
        frame = frame.child(along).child(side);
    }
    Some(frame.into_any_element())
}

/// One strip resizing the window by `edge`; `part` tells a corner's two strips apart.
#[cfg(not(windows))]
fn handle(edge: ResizeEdge, part: usize) -> gpui::Stateful<gpui::Div> {
    let cursor = match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    };
    div()
        .id(("window-resize", edge as usize * 3 + part))
        .absolute()
        .occlude()
        .cursor(cursor)
        .on_mouse_down(
            MouseButton::Left,
            move |_: &MouseDownEvent, window: &mut Window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            },
        )
}

/// Windows resizes the window by its own border.
#[cfg(windows)]
pub const fn resize_frame(_window: &gpui::Window) -> Option<gpui::AnyElement> {
    None
}

/// How far the clear margin around a floating window reaches, in logical pixels: the shadow is
/// drawn in it and a press there resizes the window. OpenXplorer's (GTK's) 16px ring.
#[cfg(not(windows))]
const SHADOW_REACH: f32 = 16.;

/// `content` (the window's root) inside the margin its shadow is drawn in, with client-side
/// decorations on X11 and Wayland: the window is that much larger than what shows, and tells the
/// window manager so (`_GTK_FRAME_EXTENTS` on X11), which places and snaps it by what shows. No
/// margin on an edge that is tiled, nor when maximized or full screen. The shadow is GTK's, as
/// OpenXplorer has it: `0 3px 9px 1px` black at 50% while the window is active, `0 2px 6px 2px`
/// at 20% behind another, and a 1px edge. The window's background must be transparent.
#[cfg(not(windows))]
pub fn client_frame(content: impl IntoElement, window: &mut Window) -> AnyElement {
    use gpui::px;
    let Decorations::Client { tiling } = window.window_decorations() else {
        return content.into_any_element();
    };
    let floating = !window.is_maximized() && !window.is_fullscreen();
    let reach = px(if floating { SHADOW_REACH } else { 0. });
    window.set_client_inset(reach);
    let pad = |tiled: bool| if tiled { px(0.) } else { reach };
    let shadow = floating && !tiling.is_tiled();
    let active = window.is_window_active();
    let mut backdrop = div()
        .id("window-backdrop")
        .relative()
        .size_full()
        .pt(pad(tiling.top))
        .pb(pad(tiling.bottom))
        .pl(pad(tiling.left))
        .pr(pad(tiling.right))
        .child(
            div()
                .relative()
                .size_full()
                .when(shadow, |d| d.shadow(crate::theme::window_shadow(active)))
                .child(content),
        );
    if floating {
        // The margin resizes the window, as GTK's shadow does: its edges and corners.
        let corner = reach * 2.;
        let (top, bottom, left, right) = (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right);
        for (edge, open) in [
            (ResizeEdge::Top, top),
            (ResizeEdge::Bottom, bottom),
            (ResizeEdge::Left, left),
            (ResizeEdge::Right, right),
        ] {
            if open {
                let strip = handle(edge, 0);
                backdrop = backdrop.child(match edge {
                    ResizeEdge::Top => strip.top_0().left_0().right_0().h(reach),
                    ResizeEdge::Bottom => strip.bottom_0().left_0().right_0().h(reach),
                    ResizeEdge::Left => strip.top_0().bottom_0().left_0().w(reach),
                    _ => strip.top_0().bottom_0().right_0().w(reach),
                });
            }
        }
        for (edge, open) in [
            (ResizeEdge::TopLeft, top && left),
            (ResizeEdge::TopRight, top && right),
            (ResizeEdge::BottomLeft, bottom && left),
            (ResizeEdge::BottomRight, bottom && right),
        ] {
            if open {
                // Along the top or bottom of the margin, then along its side: never over the
                // window itself.
                let along = handle(edge, 1).w(corner).h(reach);
                let side = handle(edge, 2).w(reach).h(corner);
                let (along, side) = match edge {
                    ResizeEdge::TopLeft => (along.top_0().left_0(), side.top_0().left_0()),
                    ResizeEdge::TopRight => (along.top_0().right_0(), side.top_0().right_0()),
                    ResizeEdge::BottomLeft => (along.bottom_0().left_0(), side.bottom_0().left_0()),
                    _ => (along.bottom_0().right_0(), side.bottom_0().right_0()),
                };
                backdrop = backdrop.child(along).child(side);
            }
        }
    }
    backdrop.into_any_element()
}

/// Windows draws the window's frame and shadow itself.
#[cfg(windows)]
pub fn client_frame(
    content: impl gpui::IntoElement,
    _window: &mut gpui::Window,
) -> gpui::AnyElement {
    gpui::IntoElement::into_any_element(content)
}

/// What a window's background must be for [`client_frame`]'s margin to show what is behind it:
/// transparent where the window draws its own frame, else `opaque`.
pub fn frame_background(
    opaque: gpui::WindowBackgroundAppearance,
) -> gpui::WindowBackgroundAppearance {
    if cfg!(windows) || opaque != gpui::WindowBackgroundAppearance::Opaque {
        opaque
    } else {
        gpui::WindowBackgroundAppearance::Transparent
    }
}
