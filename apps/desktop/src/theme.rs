//! Glue between `origiri-appearance` and Mumeum's windows (`AppWindow`).

use std::cell::RefCell;

use mumeum_settings::Appearance;
use origiri_theme::ColorScheme;
use slint::winit_030::winit::window::WindowAttributes;

use crate::{AppWindow, Tokens};

origiri_appearance::bind_tokens!(pub Theme = Tokens);

thread_local! {
    static APPEARANCE: RefCell<Option<origiri_appearance::Appearance<Theme>>> =
        const { RefCell::new(None) };
}

/// Configures winit window attributes so system backdrops (e.g. Mica) can show through.
pub fn window_attributes(attributes: WindowAttributes) -> WindowAttributes {
    origiri_appearance::window_attributes(attributes)
}

/// Initializes `origiri-appearance` with Mumeum's app settings and attaches it to `app`.
pub fn apply_theme(app: &AppWindow) {
    let settings = Appearance::load_app().theme_settings();
    let appearance = origiri_appearance::Appearance::<Theme>::new(settings);
    appearance.attach(app);
    let is_dark = appearance.resolved().color_scheme == ColorScheme::Dark;
    app.set_dark_theme(is_dark);
    APPEARANCE.with(|cell| *cell.borrow_mut() = Some(appearance));
}

/// Re-resolves the theme when appearance settings change.
pub fn apply_appearance(app: &AppWindow, settings_appearance: &Appearance) {
    let settings = settings_appearance.theme_settings();
    APPEARANCE.with(|cell| {
        if let Some(appearance) = cell.borrow().as_ref() {
            appearance.set_settings(settings);
            let is_dark = appearance.resolved().color_scheme == ColorScheme::Dark;
            app.set_dark_theme(is_dark);
        }
    });
}

/// Attaches the active appearance theme to any secondary/detached window.
pub fn attach_window(window: &AppWindow) {
    APPEARANCE.with(|cell| {
        if let Some(appearance) = cell.borrow().as_ref() {
            appearance.attach(window);
            let is_dark = appearance.resolved().color_scheme == ColorScheme::Dark;
            window.set_dark_theme(is_dark);
        }
    });
}
