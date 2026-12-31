//! The appearance settings of a vault (`.mumeum/settings.toml`), read as they are on disk and turned into the
//! theme Mumeum resolves.
//!
//! `origiri-config`'s loaders fill in Cettila's defaults for keys that are missing, which would change Mumeum's
//! own look (small corners, thick borders, 1.2x spacing) the moment a vault without those keys is opened. So the
//! raw file is read here and only the keys that are present override Mumeum's defaults.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use origiri_settings::ThemeChoice;
use origiri_theme::palette::RgbColor;
use origiri_theme::palette::presets::{self, SchemeVariant};
use origiri_theme::{
    Accent, AnimationSpeed, BorderWidth, ColorScheme, Coloring, CornerRadius, Look, ThemeSettings,
};

/// Path to Mumeum-specific app settings (`mumeum.toml`), stored alongside `origiri-config`'s `app.toml`.
fn mumeum_app_path() -> Option<PathBuf> {
    origiri_config::app::app_config_path()
        .and_then(|p| p.parent().map(|dir| dir.join("mumeum.toml")))
}

/// Loads `ThemeChoice` from `mumeum.toml` if present.
pub fn load_theme_choice() -> Option<ThemeChoice> {
    let path = mumeum_app_path()?;
    let text = fs::read_to_string(path).ok()?;
    let table = text.parse::<toml::Table>().ok()?;
    let section = table.get("theme_choice")?.clone();
    section.try_into().ok()
}

/// Saves `ThemeChoice` into `mumeum.toml` under `[theme_choice]`.
pub fn save_theme_choice(choice: &ThemeChoice) -> io::Result<()> {
    let path = mumeum_app_path().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "could not resolve user config directory",
        )
    })?;
    let mut table = fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .unwrap_or_default();
    let value = toml::Value::try_from(choice)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    table.insert("theme_choice".to_string(), value);
    let content = toml::to_string_pretty(&table)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Appearance {
    /// `"system"` (follow the desktop's light/dark) or a palette variant id (`"light"`, `"dark"`,
    /// `"catppuccin-mocha"`, ... see [`schemes`]).
    pub theme_mode: Option<String>,
    /// `"#RRGGBB"`.
    pub accent_color: Option<String>,
    pub corner_radius: Option<String>,
    pub border_width: Option<String>,
    pub ui_scale: Option<f64>,
    pub animation_speed: Option<String>,
    pub animations_enabled: Option<bool>,
    /// Rich look/accent choice from `origiri-settings` (`LookSettings` + `AccentPicker`).
    pub theme_choice: Option<ThemeChoice>,
}

impl Appearance {
    /// Reads application settings without any vault overrides.
    pub fn load_app() -> Self {
        let app = origiri_config::app::load();
        Self {
            theme_mode: app.theme_mode,
            accent_color: app.accent_color,
            corner_radius: app.corner_radius,
            border_width: app.border_width,
            ui_scale: app.ui_scale,
            animation_speed: app.animation_speed,
            animations_enabled: app.animations_enabled,
            theme_choice: load_theme_choice(),
        }
    }

    /// Backwards-compatibility alias for [`load_app`].
    pub fn load_preferences() -> Self {
        Self::load_app()
    }

    /// Reads app settings first, overridden by any keys set in the vault's settings file.
    pub fn load(vault_root: &Path) -> Self {
        let mut app = Self::load_app();
        let path = origiri_config::settings::settings_path(vault_root);
        let Ok(text) = std::fs::read_to_string(path) else {
            return app;
        };
        let Ok(table) = text.parse::<toml::Table>() else {
            return app;
        };
        let string = |key: &str| table.get(key).and_then(|v| v.as_str()).map(str::to_string);
        if let Some(m) = string("theme_mode") {
            app.theme_mode = Some(m);
        }
        if let Some(a) = string("accent_color") {
            app.accent_color = Some(a);
        }
        if let Some(c) = string("corner_radius") {
            app.corner_radius = Some(c);
        }
        if let Some(b) = string("border_width") {
            app.border_width = Some(b);
        }
        if let Some(s) = table.get("ui_scale").and_then(|v| v.as_float()) {
            app.ui_scale = Some(s);
        }
        if let Some(s) = string("animation_speed") {
            app.animation_speed = Some(s);
        }
        if let Some(e) = table.get("animations_enabled").and_then(|v| v.as_bool()) {
            app.animations_enabled = Some(e);
        }
        app
    }

    /// Loads appearance with an optional vault root.
    pub fn load_optional(vault_root: Option<&Path>) -> Self {
        match vault_root {
            Some(root) => Self::load(root),
            None => Self::load_app(),
        }
    }

    /// Mumeum's own theme, with every key this vault sets on top.
    ///
    /// `"system"` (and no key at all) uses [`Look::System`] and [`Accent::System`]. An explicit
    /// `accent_color` overrides the accent; a named palette variant fixes the look to that scheme.
    pub fn theme_settings(&self) -> ThemeSettings {
        let mut s = mumeum_defaults();
        if let Some(choice) = &self.theme_choice {
            let tc = choice.to_settings();
            s.look = tc.look;
            s.accent = tc.accent;
        } else {
            match self.theme_mode.as_deref() {
                None | Some("system") => {
                    s.look = Look::System;
                    s.accent = Accent::System;
                }
                Some(id) => {
                    if let Some(variant) = find_variant(id) {
                        s.look = Look::Fixed(Coloring::Scheme(variant));
                    }
                }
            }
            if let Some(hex) = &self.accent_color
                && let Some(color) = RgbColor::from_hex(hex)
            {
                s.accent = Accent::Custom(color);
            }
        }
        if let Some(c) = self.corner_radius.as_deref().and_then(corner_radius) {
            s.corner_radius = Some(c);
        }
        if let Some(b) = self.border_width.as_deref().and_then(border_width) {
            s.border_width = Some(b);
        }
        if let Some(scale) = self.ui_scale {
            s.ui_scale = scale.clamp(0.5, 2.0) as f32;
        }
        if let Some(a) = self.animation_speed.as_deref().and_then(animation_speed) {
            s.animation_speed = a;
        }
        if let Some(on) = self.animations_enabled {
            s.animations_enabled = on;
        }
        s
    }
}

fn find_variant(id: &str) -> Option<SchemeVariant> {
    if let Some(v) = SchemeVariant::from_id(id) {
        return Some(v);
    }
    match id {
        "light" => return Some(presets::origiri(ColorScheme::Light)),
        "dark" => return Some(presets::origiri(ColorScheme::Dark)),
        _ => {}
    }
    SchemeVariant::all().find(|v| format!("{}-{}", v.scheme().id, v.info().id) == id)
}

/// The theme before any settings: Origiri's light/dark look, small corners, thick borders.
/// Spacing is origiri's own (`ui_scale` 1.0, what the settings page shows when nothing is set).
pub fn mumeum_defaults() -> ThemeSettings {
    ThemeSettings {
        corner_radius: Some(CornerRadius::Small),
        border_width: Some(BorderWidth::Thick),
        ..ThemeSettings::default()
    }
}

/// A palette variant the settings screen offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub id: String,
    pub name: &'static str,
}

/// A family of palette variants (Origiri, TokyoNight, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scheme {
    pub id: &'static str,
    pub name: &'static str,
    pub variants: Vec<Variant>,
}

/// Every scheme with its variants, in the order the settings screen lists them.
pub fn schemes() -> Vec<Scheme> {
    presets::SCHEMES
        .iter()
        .map(|s| Scheme {
            id: s.id,
            name: s.name,
            variants: s
                .variants
                .iter()
                .map(|v| Variant {
                    id: format!("{}/{}", s.id, v.id),
                    name: v.name,
                })
                .collect(),
        })
        .collect()
}

/// The scheme a `theme_mode` belongs to; `None` for `"system"` and for an id that is not a variant.
pub fn scheme_of_mode(mode: &str) -> Option<&'static str> {
    find_variant(mode).map(|v| v.scheme().id)
}

/// The variant to switch to when `scheme` is picked: the one that is as dark (or as light) as the theme in use
/// (`dark`), or the scheme's first variant when it has no such one.
pub fn variant_for_scheme(scheme: &str, dark: bool) -> Option<String> {
    let info = presets::SCHEMES.iter().find(|s| s.id == scheme)?;
    let target = if dark {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    };
    let v = info
        .variants
        .iter()
        .find(|v| v.color_scheme == target)
        .or(info.variants.first())?;
    Some(format!("{}/{}", info.id, v.id))
}

fn corner_radius(s: &str) -> Option<CornerRadius> {
    Some(match s {
        "disabled" => CornerRadius::Disabled,
        "small" => CornerRadius::Small,
        "medium" => CornerRadius::Medium,
        "large" => CornerRadius::Large,
        "circle" => CornerRadius::Circle,
        _ => return None,
    })
}

fn border_width(s: &str) -> Option<BorderWidth> {
    Some(match s {
        "disabled" => BorderWidth::Disabled,
        "thin" => BorderWidth::Thin,
        "default" => BorderWidth::Default,
        "thick" => BorderWidth::Thick,
        _ => return None,
    })
}

fn animation_speed(s: &str) -> Option<AnimationSpeed> {
    Some(match s {
        "slow" => AnimationSpeed::Slow,
        "normal" => AnimationSpeed::Normal,
        "fast" => AnimationSpeed::Fast,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use origiri_config::settings as s;

    struct TestEnv {
        dir: tempfile::TempDir,
    }

    impl TestEnv {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            origiri_config::app::set_app_path_for_thread(Some(
                dir.path().join("app.toml"),
            ));
            Self { dir }
        }
        fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    impl Drop for TestEnv {
        fn drop(&mut self) {
            origiri_config::app::set_app_path_for_thread(None);
        }
    }

    #[test]
    fn a_vault_without_settings_keeps_mumeums_own_theme() {
        let env = TestEnv::new();
        let a = Appearance::load(env.path());
        assert_eq!(a, Appearance::default());
        assert_eq!(
            a.theme_settings(),
            ThemeSettings {
                look: Look::System,
                accent: Accent::System,
                ..mumeum_defaults()
            }
        );
    }

    #[test]
    fn only_the_keys_that_are_set_override_the_defaults() {
        let env = TestEnv::new();
        s::save_corner_radius(env.path(), "large").unwrap();
        s::save_accent_color(env.path(), "#112233").unwrap();
        let t = Appearance::load(env.path()).theme_settings();
        assert_eq!(t.corner_radius, Some(CornerRadius::Large));
        assert_eq!(t.accent, Accent::Custom(RgbColor::from_hex("#112233").unwrap()));
        // Untouched: still Mumeum's.
        assert_eq!(t.border_width, Some(BorderWidth::Thick));
        assert_eq!(t.ui_scale, 1.0);
    }

    #[test]
    fn a_variant_id_picks_that_palette() {
        let env = TestEnv::new();
        for (input, expected) in [
            ("light", "origiri/light"),
            ("dark", "origiri/dark"),
            ("catppuccin-mocha", "catppuccin/mocha"),
            ("catppuccin/mocha", "catppuccin/mocha"),
            ("tokyonight-day", "tokyonight/day"),
            ("flexoki-light", "flexoki/light"),
        ] {
            s::save_theme_mode(env.path(), input).unwrap();
            assert_eq!(
                Appearance::load(env.path()).theme_settings().look,
                Look::Fixed(Coloring::Scheme(SchemeVariant::from_id(expected).unwrap()))
            );
        }
        s::save_theme_mode(env.path(), "nonsense").unwrap();
        assert_eq!(
            Appearance::load(env.path()).theme_settings().look,
            mumeum_defaults().look,
            "an unknown id keeps the default"
        );
    }

    #[test]
    fn system_follows_the_desktop_and_so_does_a_vault_without_the_key() {
        let env = TestEnv::new();
        assert_eq!(Appearance::load(env.path()).theme_settings().look, Look::System);
        s::save_theme_mode(env.path(), "system").unwrap();
        let a = Appearance::load(env.path());
        assert_eq!(a.theme_settings().look, Look::System);
        assert_eq!(a.theme_settings().accent, Accent::System);
    }

    #[test]
    fn a_scheme_is_switched_to_the_variant_as_dark_as_the_one_in_use() {
        assert_eq!(
            variant_for_scheme("catppuccin", true).as_deref(),
            Some("catppuccin/frappe")
        );
        assert_eq!(
            variant_for_scheme("catppuccin", false).as_deref(),
            Some("catppuccin/latte")
        );
        assert_eq!(
            variant_for_scheme("flexoki", true).as_deref(),
            Some("flexoki/dark")
        );
        assert_eq!(
            variant_for_scheme("origiri", false).as_deref(),
            Some("origiri/light")
        );
        assert_eq!(variant_for_scheme("nonsense", true), None);
        assert_eq!(scheme_of_mode("catppuccin-mocha"), Some("catppuccin"));
        assert_eq!(scheme_of_mode("catppuccin/mocha"), Some("catppuccin"));
        assert_eq!(scheme_of_mode("system"), None);
    }

    #[test]
    fn scale_animation_and_unknown_values_are_handled() {
        let env = TestEnv::new();
        s::save_ui_scale(env.path(), 9.0).unwrap(); // clamped on save
        s::save_animation_speed(env.path(), "fast").unwrap();
        s::save_animations_enabled(env.path(), false).unwrap();
        s::save_border_width(env.path(), "nonsense").unwrap();
        let t = Appearance::load(env.path()).theme_settings();
        assert_eq!(t.ui_scale, 2.0);
        assert_eq!(t.animation_speed, AnimationSpeed::Fast);
        assert!(!t.animations_enabled);
        assert_eq!(
            t.border_width,
            Some(BorderWidth::Thick),
            "an unknown preset is ignored"
        );
    }

    #[test]
    fn explicit_accent_and_named_variant_override_system() {
        let env = TestEnv::new();

        let a = Appearance::load(env.path());
        let t = a.theme_settings();
        assert_eq!(t.look, Look::System);
        assert_eq!(t.accent, Accent::System);

        // Explicit user accent overrides the OS accent.
        s::save_accent_color(env.path(), "#112233").unwrap();
        let t = Appearance::load(env.path()).theme_settings();
        assert_eq!(
            t.accent,
            Accent::Custom(RgbColor::from_hex("#112233").unwrap())
        );

        // Explicit named variant uses Look::Fixed and Accent::Look (unless custom accent is set).
        s::save_theme_mode(env.path(), "catppuccin/mocha").unwrap();
        s::save_accent_color(env.path(), "").unwrap();
        let t = Appearance::load(env.path()).theme_settings();
        assert_eq!(
            t.look,
            Look::Fixed(Coloring::Scheme(
                SchemeVariant::from_id("catppuccin/mocha").unwrap()
            ))
        );
        assert_eq!(t.accent, Accent::Look);
    }

    #[test]
    fn disabled_border_width_maps_to_disabled() {
        let env = TestEnv::new();
        s::save_border_width(env.path(), "disabled").unwrap();
        let t = Appearance::load(env.path()).theme_settings();
        assert_eq!(t.border_width, Some(BorderWidth::Disabled));
    }

    #[test]
    fn a_broken_settings_file_gives_no_overrides() {
        let env = TestEnv::new();
        let path = s::settings_path(env.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "this is = = not toml").unwrap();
        assert_eq!(Appearance::load(env.path()), Appearance::default());
    }
}
