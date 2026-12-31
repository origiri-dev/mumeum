//! Wires OS window drag, resize, and close operations to the frameless Slint window.

use i_slint_backend_winit::{WinitWindowAccessor, winit::window::ResizeDirection};
use slint::ComponentHandle;

use crate::AppWindow;

/// Switches between the OS native window frame/titlebar and Mumeum's custom frameless chrome.
pub fn apply_titlebar(app: &AppWindow, use_system_titlebar: bool) {
    app.set_use_system_titlebar(use_system_titlebar);
    app.window().with_winit_window(|w| {
        w.set_decorations(use_system_titlebar);
    });
}

pub fn wire(app: &AppWindow) {
    app.on_window_drag({
        let app_weak = app.as_weak();
        move || {
            let Some(app) = app_weak.upgrade() else {
                return;
            };
            app.window().with_winit_window(|w| {
                let _ = w.drag_window();
            });
        }
    });

    app.on_window_resize({
        let app_weak = app.as_weak();
        move |direction| {
            let Some(app) = app_weak.upgrade() else {
                return;
            };
            let direction = match direction.as_str() {
                "n" => ResizeDirection::North,
                "s" => ResizeDirection::South,
                "e" => ResizeDirection::East,
                "w" => ResizeDirection::West,
                "nw" => ResizeDirection::NorthWest,
                "ne" => ResizeDirection::NorthEast,
                "sw" => ResizeDirection::SouthWest,
                "se" => ResizeDirection::SouthEast,
                _ => return,
            };
            app.window().with_winit_window(|w| {
                let _ = w.drag_resize_window(direction);
            });
        }
    });

    app.on_window_close({
        let app_weak = app.as_weak();
        move || {
            if let Some(app) = app_weak.upgrade() {
                let _ = app.hide();
            }
        }
    });
}
