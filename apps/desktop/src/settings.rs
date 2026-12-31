//! Wires `mumeum-settings` to `SettingsState` with live theme, titlebar, font, and background tracking.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use mumeum_settings::background::{self, DUOTONES, EFFECTS};
use mumeum_settings::{Appearance, Change, Values};
use origiri_config::settings as file;
use origiri_settings::{ACCENT_SWATCHES, ThemeChoice, theme_options};
use origiri_theme::ColorScheme;
use origiri_theme::palette::RgbColor;
use slint::{Color, ComponentHandle, Image, ModelRc, SharedString, VecModel};

use crate::{
    AppWindow, EffectParamView, ExplorerState, SettingsState, ThemeOption, shortcuts, theme,
    thumbs, vaults, window_chrome,
};

const BACKGROUND_EDGE: u32 = 2560;

thread_local! {
    static INSTANCE: RefCell<Weak<SettingsBinding>> = const { RefCell::new(Weak::new()) };
}

pub struct SettingsBinding {
    root: RefCell<Option<PathBuf>>,
    app: slint::Weak<AppWindow>,
    background_generation: Cell<u64>,
    generating: Cell<bool>,
}

fn bool_change(key: &str, v: bool) -> Option<Change> {
    Some(match key {
        "animations-enabled" => Change::AnimationsEnabled(v),
        "explorer-alternating-rows" => Change::ExplorerAlternatingRows(v),
        "use-system-titlebar" => Change::UseSystemTitlebar(v),
        _ => return None,
    })
}

fn text_change(key: &str, v: &str) -> Option<Change> {
    let v = v.trim().to_string();
    Some(match key {
        "theme-mode" => Change::ThemeMode(v),
        "accent-color" => Change::AccentColor(v),
        "corner-radius" => Change::CornerRadius(v),
        "border-width" => Change::BorderWidth(v),
        "animation-speed" => Change::AnimationSpeed(v),
        "ui-font-family" => Change::UiFontFamily(v),
        _ => return None,
    })
}

fn number_change(key: &str, v: f32) -> Option<Change> {
    Some(match key {
        "ui-scale" => Change::UiScale(v as f64),
        "ui-font-size" => Change::UiFontPointSize(v as f64),
        "pane-opacity" => Change::BackgroundPaneOpacity(v as f64),
        _ => return None,
    })
}

impl SettingsBinding {
    pub fn install(app: &AppWindow) -> Rc<Self> {
        let this = Rc::new(Self {
            root: RefCell::new(None),
            app: app.as_weak(),
            background_generation: Cell::new(0),
            generating: Cell::new(false),
        });
        INSTANCE.with(|i| *i.borrow_mut() = Rc::downgrade(&this));

        let state = app.global::<SettingsState>();
        state.set_has_root(false);
        vaults::show(app, None);

        app.global::<crate::SettingsSearch>()
            .on_matches(|words, text| origiri_settings::matches(&words, &text));
        shortcuts::install(app);

        {
            let this = this.clone();
            state.on_set_bool(move |key, v| {
                if let Some(c) = bool_change(&key, v) {
                    this.apply(c);
                }
            });
        }
        {
            let this = this.clone();
            state.on_set_text(move |key, v| {
                if let Some(c) = text_change(&key, &v) {
                    this.apply(c);
                }
            });
        }
        {
            let this = this.clone();
            state.on_apply_theme_choice(move || {
                let Some(app) = this.app.upgrade() else {
                    return;
                };
                let s = app.global::<SettingsState>();
                let c = s.get_accent_color();
                let choice = ThemeChoice {
                    mode: s.get_look_mode().to_string(),
                    system_colors: s.get_look_system_colors(),
                    light: s.get_look_light().to_string(),
                    dark: s.get_look_dark().to_string(),
                    accent: s.get_accent_source().to_string(),
                    accent_color: format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue()),
                    ..ThemeChoice::default()
                };
                this.apply(Change::ThemeChoice(choice));
            });
        }
        {
            let this = this.clone();
            state.on_set_number(move |key, v| {
                if let Some(c) = number_change(&key, v) {
                    this.apply(c);
                }
            });
        }
        {
            let this = this.clone();
            state.on_pick_background(move || {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg", "webp"])
                    .pick_file()
                {
                    this.apply(Change::BackgroundImage(path.to_string_lossy().into_owned()));
                }
            });
        }
        {
            let this = this.clone();
            state.on_clear_background(move || this.apply(Change::BackgroundImage(String::new())));
        }
        {
            let this = this.clone();
            state.on_set_effect_label(move |label| {
                if let Some(info) = EFFECTS.iter().find(|e| e.label == label.as_str()) {
                    this.edit_effect(|e| e.kind = info.key.to_string());
                }
            });
        }
        {
            let this = this.clone();
            state.on_set_duotone_label(move |label| {
                if let Some((key, _)) = DUOTONES.iter().find(|(_, l)| *l == label.as_str()) {
                    this.edit_effect(|e| e.duotone_preset = key.to_string());
                }
            });
        }
        {
            let this = this.clone();
            state.on_set_effect_param(move |key, v| {
                this.edit_effect(|e| background::set_param(e, &key, v));
            });
        }
        {
            let this = this.clone();
            state.on_generate_effect(move || this.generate());
        }
        {
            let weak = app.as_weak();
            state.on_pick_vault(move || {
                if let Some(app) = weak.upgrade() {
                    app.invoke_pick_vault();
                }
            });
        }
        {
            let weak = app.as_weak();
            state.on_open_vault(move |path| {
                if let Some(app) = weak.upgrade() {
                    app.invoke_open_vault_path(path);
                }
            });
        }
        {
            let this = this.clone();
            let weak = app.as_weak();
            state.on_forget_vault(move |path| {
                vaults::forget(Path::new(path.as_str()));
                if let Some(app) = weak.upgrade() {
                    let cur = this.root.borrow().clone();
                    vaults::show(&app, cur.as_deref());
                }
            });
        }
        {
            let weak = app.as_weak();
            state.on_dismiss_error(move || {
                if let Some(app) = weak.upgrade() {
                    app.global::<SettingsState>().set_error(SharedString::new());
                }
            });
        }

        this.push(app);
        this.apply_window(app, None, false, true);
        this
    }

    pub fn set_root(&self, root: Option<PathBuf>) {
        *self.root.borrow_mut() = root.clone();
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let state = app.global::<SettingsState>();
        match &root {
            Some(r) => {
                state.set_has_root(true);
                state.set_vault_path(r.to_string_lossy().as_ref().into());
                theme::apply_appearance(&app, &Appearance::load(r));
            }
            None => {
                state.set_has_root(false);
                state.set_vault_path("".into());
                app.set_has_background(false);
                app.set_background_image(Image::default());
                theme::apply_theme(&app);
            }
        }
        state.set_error(SharedString::new());
        vaults::show(&app, root.as_deref());
        self.push(&app);
        self.apply_window(&app, root.as_deref(), true, true);
    }

    fn apply_window(&self, app: &AppWindow, root: Option<&Path>, background: bool, font: bool) {
        let v = Values::load_optional(root);
        app.global::<ExplorerState>()
            .set_alternating_rows(v.explorer_alternating_rows);
        window_chrome::apply_titlebar(app, v.use_system_titlebar);
        if font {
            app.set_ui_font_family(v.ui_font_family.as_str().into());
            app.set_ui_font_size(v.ui_font_point_size as f32);
        }
        if background {
            app.set_background_pane_opacity(v.background_pane_opacity as f32);
            if let Some(root) = root {
                self.show_background(app, root);
            }
        }
    }

    fn show_background(&self, app: &AppWindow, root: &Path) {
        let generation = self.background_generation.get() + 1;
        self.background_generation.set(generation);
        let Some(path) = background::display_source(root) else {
            app.set_has_background(false);
            app.set_background_image(Image::default());
            return;
        };
        let weak = app.as_weak();
        std::thread::spawn(move || {
            let decoded = thumbs::decode_to(&path, BACKGROUND_EDGE);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(app) = weak.upgrade() else { return };
                let current = INSTANCE
                    .with(|i| i.borrow().upgrade())
                    .map(|t| t.background_generation.get());
                if current != Some(generation) {
                    return;
                }
                match decoded {
                    Some(buffer) => {
                        app.set_background_image(Image::from_rgba8(buffer));
                        app.set_has_background(true);
                    }
                    None => {
                        app.set_has_background(false);
                        app.global::<SettingsState>()
                            .set_error("Failed to load background image.".into());
                    }
                }
            });
        });
    }

    fn edit_effect(&self, change: impl FnOnce(&mut file::BackgroundEffect)) {
        let Some(root) = self.root.borrow().clone() else {
            return;
        };
        let mut effect = file::load_background_effect(&root);
        change(&mut effect);
        self.apply(Change::BackgroundEffect(effect));
    }

    fn generate(&self) {
        let Some(root) = self.root.borrow().clone() else {
            return;
        };
        if self.generating.replace(true) {
            return;
        }
        if let Some(app) = self.app.upgrade() {
            app.global::<SettingsState>().set_generating(true);
            app.global::<SettingsState>()
                .set_effect_status("Generating...".into());
        }
        let weak = self.app.clone();
        std::thread::spawn(move || {
            let result = background::generate(&root);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(app) = weak.upgrade() else { return };
                let Some(this) = INSTANCE.with(|i| i.borrow().upgrade()) else {
                    return;
                };
                this.generating.set(false);
                let state = app.global::<SettingsState>();
                state.set_generating(false);
                match &result {
                    Ok(_) => this.show_background(&app, &root),
                    Err(err) => {
                        state.set_error(format!("Failed to generate effect: {err}").into());
                    }
                }
                this.push(&app);
            });
        });
    }

    fn apply(&self, change: Change) {
        let root_opt = self.root.borrow().clone();
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let state = app.global::<SettingsState>();
        match change.save(root_opt.as_deref()) {
            Ok(()) => state.set_error(SharedString::new()),
            Err(err) => state.set_error(format!("Failed to save setting: {err}").into()),
        }
        self.push(&app);
        if change.affects_theme() {
            theme::apply_appearance(&app, &Appearance::load_optional(root_opt.as_deref()));
        }
        if change.affects_background()
            || change.affects_font()
            || matches!(
                change,
                Change::ExplorerAlternatingRows(_) | Change::UseSystemTitlebar(_)
            )
        {
            self.apply_window(
                &app,
                root_opt.as_deref(),
                change.affects_background(),
                change.affects_font(),
            );
        }
        if let Some(root) = root_opt.as_ref()
            && matches!(
                change,
                Change::BackgroundImage(_) | Change::BackgroundEffect(_)
            )
        {
            self.show_background(&app, root);
        }
    }

    fn push(&self, app: &AppWindow) {
        let root_opt = self.root.borrow().clone();
        let v = Values::load_optional(root_opt.as_deref());
        let s = app.global::<SettingsState>();
        let to_slint_color = |c: RgbColor| Color::from_rgb_u8(c.r, c.g, c.b);
        let to_option = |o: origiri_settings::ThemeOption| ThemeOption {
            id: o.id.into(),
            name: o.name.into(),
            background: to_slint_color(o.background),
            surface: to_slint_color(o.surface),
            accent: to_slint_color(o.accent),
        };
        s.set_light_themes(ModelRc::new(VecModel::from(
            theme_options(ColorScheme::Light)
                .into_iter()
                .map(to_option)
                .collect::<Vec<_>>(),
        )));
        s.set_dark_themes(ModelRc::new(VecModel::from(
            theme_options(ColorScheme::Dark)
                .into_iter()
                .map(to_option)
                .collect::<Vec<_>>(),
        )));
        s.set_system_has_colors(true);
        s.set_look_mode(v.theme_choice.mode.as_str().into());
        s.set_look_system_colors(v.theme_choice.system_colors);
        s.set_look_light(v.theme_choice.light.as_str().into());
        s.set_look_dark(v.theme_choice.dark.as_str().into());
        s.set_accent_source(v.theme_choice.accent.as_str().into());
        let accent_rgb =
            RgbColor::from_hex(&v.theme_choice.accent_color).unwrap_or(ACCENT_SWATCHES[0]);
        s.set_accent_color(to_slint_color(accent_rgb));
        s.set_accent_swatches(ModelRc::new(VecModel::from(
            ACCENT_SWATCHES
                .iter()
                .copied()
                .map(to_slint_color)
                .collect::<Vec<_>>(),
        )));
        s.set_corner_radius(v.corner_radius.as_str().into());
        s.set_border_width(v.border_width.as_str().into());
        s.set_ui_scale(v.ui_scale as f32);
        s.set_animations_enabled(v.animations_enabled);
        s.set_animation_speed(v.animation_speed.as_str().into());
        s.set_explorer_alternating_rows(v.explorer_alternating_rows);
        s.set_use_system_titlebar(v.use_system_titlebar);
        s.set_ui_font_family(v.ui_font_family.as_str().into());
        s.set_ui_font_size(v.ui_font_point_size as f32);
        s.set_background_path(v.background_image.as_str().into());
        s.set_pane_opacity(v.background_pane_opacity as f32);

        let effect = &v.background_effect;
        let info = background::effect_info(&effect.kind);
        s.set_effect_labels(ModelRc::new(VecModel::from(
            EFFECTS
                .iter()
                .map(|e| SharedString::from(e.label))
                .collect::<Vec<_>>(),
        )));
        s.set_effect_label(info.label.into());
        s.set_effect_params(ModelRc::new(VecModel::from(
            info.params
                .iter()
                .map(|p| EffectParamView {
                    key: p.key.into(),
                    label: p.label.into(),
                    min: p.min,
                    max: p.max,
                    step: p.step,
                    value: background::param_value(effect, p.key),
                })
                .collect::<Vec<_>>(),
        )));
        s.set_duotone_labels(ModelRc::new(VecModel::from(
            DUOTONES
                .iter()
                .map(|(_, l)| SharedString::from(*l))
                .collect::<Vec<_>>(),
        )));
        s.set_duotone_label(
            DUOTONES
                .iter()
                .find(|(k, _)| *k == effect.duotone_preset)
                .map(|(_, l)| *l)
                .unwrap_or(DUOTONES[0].1)
                .into(),
        );
        s.set_effect_is_duotone(effect.kind == "duotone");
        if !self.generating.get() {
            let status = if v.background_image.is_empty() || effect.kind == "none" {
                ""
            } else if let Some(root) = root_opt.as_ref() {
                if background::cache_is_current(root) {
                    "Generated"
                } else {
                    "Click Generate to apply"
                }
            } else {
                ""
            };
            s.set_effect_status(status.into());
        }
    }
}
