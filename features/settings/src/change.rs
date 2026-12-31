//! The settings screen's form values and the edits it makes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use origiri_config::settings::{self as s, BackgroundEffect};
use origiri_settings::ThemeChoice;

/// Path to Mumeum-specific app settings (`mumeum.toml`), stored alongside `origiri-config`'s `app.toml`.
fn mumeum_app_path() -> Option<PathBuf> {
    origiri_config::app::app_config_path()
        .and_then(|p| p.parent().map(|dir| dir.join("mumeum.toml")))
}

fn load_use_system_titlebar() -> bool {
    let Some(path) = mumeum_app_path() else {
        return false;
    };
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return false;
    };
    table
        .get("use_system_titlebar")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn save_use_system_titlebar(use_system: bool) -> io::Result<()> {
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
    table.insert(
        "use_system_titlebar".to_string(),
        toml::Value::Boolean(use_system),
    );
    let content = toml::to_string_pretty(&table)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Values {
    pub theme_mode: String,
    pub accent_color: String,
    pub corner_radius: String,
    pub border_width: String,
    pub ui_scale: f64,
    pub animations_enabled: bool,
    pub animation_speed: String,
    /// The window's background picture ("" = none).
    pub background_image: String,
    pub background_pane_opacity: f64,
    pub background_effect: BackgroundEffect,
    /// The UI font ("" = the system's); the size is in points (0 = the default).
    pub ui_font_family: String,
    pub ui_font_point_size: f64,
    pub explorer_alternating_rows: bool,
    pub use_system_titlebar: bool,
    pub theme_choice: ThemeChoice,
}

impl Values {
    /// Loads values from application settings.
    pub fn load_app() -> Self {
        let app = origiri_config::app::load();
        Self {
            theme_mode: app.theme_mode.unwrap_or_else(|| "system".to_string()),
            accent_color: app.accent_color.unwrap_or_else(|| "#3daee9".to_string()),
            corner_radius: app.corner_radius.unwrap_or_else(|| "small".to_string()),
            border_width: app.border_width.unwrap_or_else(|| "default".to_string()),
            ui_scale: app.ui_scale.unwrap_or(1.0),
            animations_enabled: app.animations_enabled.unwrap_or(true),
            animation_speed: app.animation_speed.unwrap_or_else(|| "normal".to_string()),
            background_image: String::new(),
            background_pane_opacity: 0.85,
            background_effect: BackgroundEffect::default(),
            ui_font_family: app.ui_font_family.unwrap_or_default(),
            ui_font_point_size: app.ui_font_point_size.unwrap_or(0.0),
            explorer_alternating_rows: app.explorer_alternating_row_colors.unwrap_or(true),
            use_system_titlebar: load_use_system_titlebar(),
            theme_choice: crate::appearance::load_theme_choice().unwrap_or_default(),
        }
    }

    pub fn load_preferences() -> Self {
        Self::load_app()
    }

    /// Loads values for a directory-scoped config root, falling back to app settings for missing keys.
    pub fn load(root: &Path) -> Self {
        Self {
            theme_mode: s::load_theme_mode(root),
            accent_color: s::load_accent_color(root),
            corner_radius: s::load_corner_radius(root),
            border_width: s::load_border_width(root),
            ui_scale: s::load_ui_scale(root),
            animations_enabled: s::load_animations_enabled(root),
            animation_speed: s::load_animation_speed(root),
            background_image: s::load_background_image_path(root).unwrap_or_default(),
            background_pane_opacity: s::load_background_pane_opacity(root),
            background_effect: s::load_background_effect(root),
            ui_font_family: s::load_ui_font_family(root).unwrap_or_default(),
            ui_font_point_size: s::load_ui_font_point_size(root).unwrap_or(0.0),
            explorer_alternating_rows: s::load_explorer_alternating_row_colors(root),
            use_system_titlebar: load_use_system_titlebar(),
            theme_choice: crate::appearance::load_theme_choice().unwrap_or_default(),
        }
    }

    pub fn load_optional(root: Option<&Path>) -> Self {
        match root {
            Some(r) => Self::load(r),
            None => Self::load_app(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    ThemeMode(String),
    AccentColor(String),
    CornerRadius(String),
    BorderWidth(String),
    UiScale(f64),
    AnimationsEnabled(bool),
    AnimationSpeed(String),
    /// "" clears the picture.
    BackgroundImage(String),
    BackgroundPaneOpacity(f64),
    BackgroundEffect(BackgroundEffect),
    UiFontFamily(String),
    UiFontPointSize(f64),
    ExplorerAlternatingRows(bool),
    UseSystemTitlebar(bool),
    ThemeChoice(ThemeChoice),
}

impl Change {
    pub fn is_app(&self) -> bool {
        !matches!(
            self,
            Change::BackgroundImage(_)
                | Change::BackgroundPaneOpacity(_)
                | Change::BackgroundEffect(_)
        )
    }

    pub fn is_preference(&self) -> bool {
        self.is_app()
    }

    pub fn affects_theme(&self) -> bool {
        matches!(
            self,
            Change::ThemeMode(_)
                | Change::AccentColor(_)
                | Change::ThemeChoice(_)
                | Change::CornerRadius(_)
                | Change::BorderWidth(_)
                | Change::UiScale(_)
                | Change::AnimationsEnabled(_)
                | Change::AnimationSpeed(_)
        )
    }

    pub fn affects_background(&self) -> bool {
        matches!(
            self,
            Change::BackgroundImage(_) | Change::BackgroundPaneOpacity(_)
        )
    }

    pub fn affects_font(&self) -> bool {
        matches!(self, Change::UiFontFamily(_) | Change::UiFontPointSize(_))
    }

    pub fn save_app(&self) -> io::Result<()> {
        use origiri_config::app;
        match self {
            Change::ThemeMode(v) => app::update(|p| p.theme_mode = Some(v.clone())),
            Change::AccentColor(v) => {
                if origiri_theme::palette::RgbColor::from_hex(v).is_none() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("Color must be #RRGGBB: {v}"),
                    ));
                }
                app::update(|p| p.accent_color = Some(v.clone()))
            }
            Change::CornerRadius(v) => app::update(|p| p.corner_radius = Some(v.clone())),
            Change::BorderWidth(v) => app::update(|p| p.border_width = Some(v.clone())),
            Change::UiScale(v) => app::update(|p| p.ui_scale = Some(*v)),
            Change::AnimationsEnabled(v) => app::update(|p| p.animations_enabled = Some(*v)),
            Change::AnimationSpeed(v) => app::update(|p| p.animation_speed = Some(v.clone())),
            Change::UiFontFamily(v) => {
                app::update(|p| p.ui_font_family = Some(v.trim().to_string()))
            }
            Change::UiFontPointSize(v) => {
                app::update(|p| p.ui_font_point_size = Some(v.clamp(0.0, 72.0)))
            }
            Change::ExplorerAlternatingRows(v) => {
                app::update(|p| p.explorer_alternating_row_colors = Some(*v))
            }
            Change::UseSystemTitlebar(v) => save_use_system_titlebar(*v),
            Change::ThemeChoice(choice) => crate::appearance::save_theme_choice(choice),
            _ => Ok(()),
        }
    }

    pub fn save_preference(&self) -> io::Result<()> {
        self.save_app()
    }

    pub fn save_to_root(&self, root: &Path) -> io::Result<()> {
        match self {
            Change::BackgroundImage(path) if path.is_empty() => {
                s::clear_background_image_path(root)
            }
            Change::BackgroundImage(path) => s::save_background_image_path(root, path),
            Change::BackgroundPaneOpacity(v) => s::save_background_pane_opacity(root, *v),
            Change::BackgroundEffect(e) => s::save_background_effect(root, e),
            _ => self.save_app(),
        }
    }

    pub fn save<'a>(&self, root: impl Into<Option<&'a Path>>) -> io::Result<()> {
        if self.is_app() {
            self.save_app()
        } else {
            let root = root.into().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "settings root directory is not available",
                )
            })?;
            self.save_to_root(root)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestEnv {
        dir: tempfile::TempDir,
    }

    impl TestEnv {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            origiri_config::app::set_app_path_for_thread(Some(dir.path().join("app.toml")));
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
    fn defaults_match_mumeum_baseline() {
        let env = TestEnv::new();
        let v = Values::load(env.path());
        assert_eq!(v.theme_mode, "system");
        assert!(v.explorer_alternating_rows);
    }

    #[test]
    fn every_change_round_trips_through_the_file() {
        let env = TestEnv::new();
        let r = env.path();
        for c in [
            Change::ThemeMode("light".into()),
            Change::AccentColor("#aabbcc".into()),
            Change::CornerRadius("circle".into()),
            Change::BorderWidth("thin".into()),
            Change::UiScale(1.5),
            Change::AnimationsEnabled(false),
            Change::AnimationSpeed("slow".into()),
        ] {
            c.save(r).unwrap();
        }
        let v = Values::load(r);
        assert_eq!(
            (v.theme_mode.as_str(), v.accent_color.as_str()),
            ("light", "#aabbcc")
        );
        assert_eq!(
            (v.corner_radius.as_str(), v.border_width.as_str()),
            ("circle", "thin")
        );
        assert_eq!(v.ui_scale, 1.5);
        assert!(!v.animations_enabled);
        assert_eq!(v.animation_speed.as_str(), "slow");
    }

    #[test]
    fn a_malformed_accent_is_refused_and_leaves_the_file_alone() {
        let env = TestEnv::new();
        Change::AccentColor("#123456".into())
            .save(env.path())
            .unwrap();
        assert!(Change::AccentColor("#12".into()).save(env.path()).is_err());
        assert_eq!(Values::load(env.path()).accent_color, "#123456");
    }

    #[test]
    fn unrelated_keys_survive_an_edit() {
        let env = TestEnv::new();
        origiri_config::settings::save_ui_font_family(env.path(), "Noto").unwrap();
        Change::ThemeMode("dark".into()).save(env.path()).unwrap();
        assert_eq!(
            origiri_config::settings::load_ui_font_family(env.path()).as_deref(),
            Some("Noto")
        );
    }

    #[test]
    fn the_background_font_and_explorer_settings_round_trip() {
        let env = TestEnv::new();
        let r = env.path();
        let effect = BackgroundEffect {
            kind: "vignette".into(),
            vignette_strength: 70.0,
            ..BackgroundEffect::default()
        };
        for c in [
            Change::BackgroundImage("/pics/wall.png".into()),
            Change::BackgroundPaneOpacity(0.4),
            Change::BackgroundEffect(effect.clone()),
            Change::UiFontFamily("  Noto Sans JP ".into()),
            Change::UiFontPointSize(13.0),
            Change::ExplorerAlternatingRows(false),
        ] {
            c.save(r).unwrap();
        }
        let v = Values::load(r);
        assert_eq!(v.background_image, "/pics/wall.png");
        assert_eq!(v.background_pane_opacity, 0.4);
        assert_eq!(v.background_effect, effect);
        assert_eq!(
            (v.ui_font_family.as_str(), v.ui_font_point_size),
            ("Noto Sans JP", 13.0)
        );
        assert!(!v.explorer_alternating_rows);
        Change::BackgroundImage(String::new()).save(r).unwrap();
        assert_eq!(Values::load(r).background_image, "");
        assert_eq!(Values::load(r).background_pane_opacity, 0.4);
    }

    #[test]
    fn saving_app_setting_without_root() {
        let _env = TestEnv::new();
        Change::ThemeMode("dark".into()).save(None).unwrap();
        let v = Values::load_app();
        assert_eq!(v.theme_mode, "dark");

        assert!(
            Change::BackgroundImage("/path/to/img.png".into())
                .save(None)
                .is_err()
        );
    }

    #[test]
    fn edits_say_whether_they_change_the_background_or_the_font() {
        assert!(Change::BackgroundImage(String::new()).affects_background());
        assert!(Change::BackgroundPaneOpacity(0.5).affects_background());
        assert!(!Change::BackgroundEffect(BackgroundEffect::default()).affects_background());
        assert!(
            Change::UiFontPointSize(12.0).affects_font() && !Change::UiScale(1.0).affects_font()
        );
    }

    #[test]
    fn use_system_titlebar_defaults_false_and_persists_across_app_updates() {
        let _env = TestEnv::new();
        assert!(!Values::load_app().use_system_titlebar);
        Change::UseSystemTitlebar(true).save(None).unwrap();
        assert!(Values::load_app().use_system_titlebar);
        Change::ThemeMode("dark".into()).save(None).unwrap();
        assert!(Values::load_app().use_system_titlebar);
        Change::UseSystemTitlebar(false).save(None).unwrap();
        assert!(!Values::load_app().use_system_titlebar);
    }

    #[test]
    fn only_appearance_edits_affect_the_theme() {
        assert!(Change::CornerRadius("small".into()).affects_theme());
        assert!(!Change::ExplorerAlternatingRows(false).affects_theme());
        assert!(!Change::UseSystemTitlebar(true).affects_theme());
    }
}
