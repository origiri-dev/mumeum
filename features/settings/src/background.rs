//! The window's background picture: which effects there are and their parameters (the settings screen builds its
//! controls from this table), which file the window should show, and making the effect's result.
//!
//! An effect is computed once, when the user asks ("生成"), never while a slider moves (`background_effects`).
//! Cettila showed the cached result whenever one existed, even after the picture or the settings had changed
//! since; here the cache remembers what it was made from, and is used only while that still matches.

use std::path::{Path, PathBuf};

use origiri_config::settings::{self, BackgroundEffect};

use crate::background_effects::{self, EffectParams};

pub struct ParamInfo {
    pub key: &'static str,
    pub label: &'static str,
    pub min: f32,
    pub max: f32,
    pub step: f32,
}

pub struct EffectInfo {
    pub key: &'static str,
    pub label: &'static str,
    pub params: &'static [ParamInfo],
}

const fn p(key: &'static str, label: &'static str, min: f32, max: f32, step: f32) -> ParamInfo {
    ParamInfo {
        key,
        label,
        min,
        max,
        step,
    }
}

/// The effects, in the order the screen lists them ("none" first).
pub const EFFECTS: &[EffectInfo] = &[
    EffectInfo {
        key: "none",
        label: "なし",
        params: &[],
    },
    EffectInfo {
        key: "blur",
        label: "ぼかし",
        params: &[p("blur_strength", "強さ", 1.0, 40.0, 1.0)],
    },
    EffectInfo {
        key: "voronoi",
        label: "ボロノイ(モザイク)",
        params: &[p("voronoi_cells", "セル数", 10.0, 5000.0, 10.0)],
    },
    EffectInfo {
        key: "pixelate",
        label: "ピクセレート",
        params: &[p("pixelate_block", "ブロックサイズ", 2.0, 64.0, 1.0)],
    },
    EffectInfo {
        key: "grayscale",
        label: "グレースケール",
        params: &[],
    },
    EffectInfo {
        key: "sepia",
        label: "セピア",
        params: &[],
    },
    EffectInfo {
        key: "invert",
        label: "色反転",
        params: &[],
    },
    EffectInfo {
        key: "brightness_contrast",
        label: "明るさ・コントラスト",
        params: &[
            p("brightness", "明るさ", -100.0, 100.0, 1.0),
            p("contrast", "コントラスト", -100.0, 100.0, 1.0),
        ],
    },
    EffectInfo {
        key: "posterize",
        label: "ポスタライズ",
        params: &[p("posterize_levels", "レベル数", 2.0, 16.0, 1.0)],
    },
    EffectInfo {
        key: "vignette",
        label: "ビネット",
        params: &[p("vignette_strength", "強さ", 0.0, 100.0, 1.0)],
    },
    EffectInfo {
        key: "noise",
        label: "ノイズ",
        params: &[p("noise_amount", "量", 0.0, 100.0, 1.0)],
    },
    EffectInfo {
        key: "duotone",
        label: "デュオトーン",
        params: &[],
    },
    EffectInfo {
        key: "hue_rotate",
        label: "色相回転",
        params: &[p("hue_rotate_degrees", "角度", 0.0, 360.0, 1.0)],
    },
    EffectInfo {
        key: "edge_detect",
        label: "エッジ検出",
        params: &[],
    },
];

pub const DUOTONES: &[(&str, &str)] = &[
    ("blue_orange", "ブルー/オレンジ"),
    ("purple_pink", "パープル/ピンク"),
    ("teal_coral", "ティール/コーラル"),
    ("mono", "モノクロ"),
];

pub fn effect_info(kind: &str) -> &'static EffectInfo {
    EFFECTS
        .iter()
        .find(|e| e.key == kind)
        .unwrap_or(&EFFECTS[0])
}

/// The value of one of the effect's parameters.
pub fn param_value(effect: &BackgroundEffect, key: &str) -> f32 {
    match key {
        "blur_strength" => effect.blur_strength as f32,
        "voronoi_cells" => effect.voronoi_cells as f32,
        "pixelate_block" => effect.pixelate_block as f32,
        "brightness" => effect.brightness as f32,
        "contrast" => effect.contrast as f32,
        "posterize_levels" => effect.posterize_levels as f32,
        "vignette_strength" => effect.vignette_strength as f32,
        "noise_amount" => effect.noise_amount as f32,
        "hue_rotate_degrees" => effect.hue_rotate_degrees as f32,
        _ => 0.0,
    }
}

/// Sets one parameter, clamped to the range the screen offers. An unknown key changes nothing.
pub fn set_param(effect: &mut BackgroundEffect, key: &str, value: f32) {
    let Some(info) = EFFECTS.iter().flat_map(|e| e.params).find(|p| p.key == key) else {
        return;
    };
    let v = value.clamp(info.min, info.max);
    match key {
        "blur_strength" => effect.blur_strength = v as f64,
        "voronoi_cells" => effect.voronoi_cells = v.round() as u32,
        "pixelate_block" => effect.pixelate_block = v.round() as u32,
        "brightness" => effect.brightness = v as f64,
        "contrast" => effect.contrast = v as f64,
        "posterize_levels" => effect.posterize_levels = v.round() as u32,
        "vignette_strength" => effect.vignette_strength = v as f64,
        "noise_amount" => effect.noise_amount = v as f64,
        "hue_rotate_degrees" => effect.hue_rotate_degrees = v as f64,
        _ => {}
    }
}

fn params_of(effect: &BackgroundEffect) -> EffectParams {
    EffectParams {
        kind: effect.kind.clone(),
        blur_strength: effect.blur_strength as f32,
        voronoi_cells: effect.voronoi_cells,
        pixelate_block: effect.pixelate_block,
        brightness: effect.brightness as f32,
        contrast: effect.contrast as f32,
        posterize_levels: effect.posterize_levels,
        vignette_strength: effect.vignette_strength as f32,
        noise_amount: effect.noise_amount as f32,
        duotone_preset: effect.duotone_preset.clone(),
        hue_rotate_degrees: effect.hue_rotate_degrees as f32,
    }
}

/// What the cache would be made from: the picture (path, size, modification time) and the effect with all of its
/// parameters. Only the chosen effect's own parameters matter, so moving another effect's slider does not
/// invalidate it.
pub fn cache_key(source: &Path, effect: &BackgroundEffect) -> String {
    let meta = std::fs::metadata(source).ok();
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let modified = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let info = effect_info(&effect.kind);
    let params: Vec<String> = info
        .params
        .iter()
        .map(|p| format!("{}={}", p.key, param_value(effect, p.key)))
        .collect();
    let duotone = if effect.kind == "duotone" {
        effect.duotone_preset.as_str()
    } else {
        ""
    };
    format!(
        "{}|{len}|{modified}|{}|{}|{duotone}",
        source.display(),
        info.key,
        params.join(",")
    )
}

fn key_path(cache: &Path) -> PathBuf {
    cache.with_extension("key")
}

/// Whether the effect has been generated for the current picture and settings.
pub fn cache_is_current(vault_root: &Path) -> bool {
    let Some(source) = settings::load_background_image_path(vault_root) else {
        return false;
    };
    let effect = settings::load_background_effect(vault_root);
    let cache = settings::background_cache_path(vault_root);
    cache.is_file()
        && std::fs::read_to_string(key_path(&cache))
            .is_ok_and(|k| k == cache_key(Path::new(&source), &effect))
}

/// The file the window should show: the picture, or its generated effect when there is a current one. `None`
/// when no picture is set (or it no longer exists).
pub fn display_source(vault_root: &Path) -> Option<PathBuf> {
    let source = PathBuf::from(settings::load_background_image_path(vault_root)?);
    if !source.is_file() {
        return None;
    }
    let effect = settings::load_background_effect(vault_root);
    if effect.kind != "none" && cache_is_current(vault_root) {
        return Some(settings::background_cache_path(vault_root));
    }
    Some(source)
}

/// Applies the chosen effect to the chosen picture and stores the result. Slow for a large picture: run it off
/// the UI thread. Returns the file the window should now show.
pub fn generate(vault_root: &Path) -> Result<PathBuf, String> {
    let source =
        settings::load_background_image_path(vault_root).ok_or("背景画像が選ばれていません")?;
    let source = PathBuf::from(source);
    let effect = settings::load_background_effect(vault_root);
    let cache = settings::background_cache_path(vault_root);
    if effect.kind == "none" {
        let _ = std::fs::remove_file(&cache);
        let _ = std::fs::remove_file(key_path(&cache));
        return Ok(source);
    }
    background_effects::render_to_file(&source, &params_of(&effect), &cache)
        .map_err(|e| e.to_string())?;
    std::fs::write(key_path(&cache), cache_key(&source, &effect)).map_err(|e| e.to_string())?;
    Ok(cache)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault_with_picture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let pic = dir.path().join("wall.png");
        image::RgbaImage::from_pixel(40, 30, image::Rgba([200, 100, 50, 255]))
            .save(&pic)
            .unwrap();
        settings::save_background_image_path(dir.path(), &pic.to_string_lossy()).unwrap();
        (dir, pic)
    }

    fn with_effect(root: &Path, kind: &str) {
        let mut e = settings::load_background_effect(root);
        e.kind = kind.to_string();
        settings::save_background_effect(root, &e).unwrap();
    }

    #[test]
    fn every_effect_is_in_the_table_once_and_its_params_are_readable_and_writable() {
        let mut keys: Vec<_> = EFFECTS.iter().map(|e| e.key).collect();
        let n = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n);
        assert_eq!(EFFECTS[0].key, "none");
        let mut e = BackgroundEffect::default();
        for info in EFFECTS {
            for p in info.params {
                set_param(&mut e, p.key, p.min);
                assert_eq!(param_value(&e, p.key), p.min, "{}", p.key);
                set_param(&mut e, p.key, p.max + 1000.0);
                assert_eq!(param_value(&e, p.key), p.max, "{} clamps", p.key);
            }
        }
        set_param(&mut e, "not-a-param", 5.0);
        assert_eq!(effect_info("nonsense").key, "none");
    }

    #[test]
    fn the_picture_itself_is_shown_until_an_effect_has_been_generated() {
        let (dir, pic) = vault_with_picture();
        assert_eq!(display_source(dir.path()), Some(pic.clone()));
        with_effect(dir.path(), "sepia");
        assert_eq!(
            display_source(dir.path()),
            Some(pic),
            "chosen but not generated yet"
        );
        assert!(!cache_is_current(dir.path()));
    }

    #[test]
    fn a_generated_effect_is_shown_while_it_matches_and_not_after_a_change() {
        let (dir, pic) = vault_with_picture();
        with_effect(dir.path(), "invert");
        let shown = generate(dir.path()).unwrap();
        assert_eq!(shown, settings::background_cache_path(dir.path()));
        assert_eq!(display_source(dir.path()), Some(shown.clone()));
        // The result really is the effect applied to the picture.
        let out = image::open(&shown).unwrap().to_rgba8();
        assert_eq!(out.get_pixel(5, 5).0, [55, 155, 205, 255]);

        // Another effect chosen: the old result no longer matches.
        with_effect(dir.path(), "grayscale");
        assert!(!cache_is_current(dir.path()));
        assert_eq!(display_source(dir.path()), Some(pic.clone()));
        // Back to the generated one: it matches again.
        with_effect(dir.path(), "invert");
        assert!(cache_is_current(dir.path()));

        // A parameter of another effect does not matter; one of this effect does.
        let mut e = settings::load_background_effect(dir.path());
        e.blur_strength = 30.0;
        settings::save_background_effect(dir.path(), &e).unwrap();
        assert!(cache_is_current(dir.path()));
        with_effect(dir.path(), "blur");
        assert!(!cache_is_current(dir.path()));
    }

    #[test]
    fn choosing_another_picture_stops_showing_the_old_effect_result() {
        let (dir, _pic) = vault_with_picture();
        with_effect(dir.path(), "invert");
        generate(dir.path()).unwrap();
        let other = dir.path().join("other.png");
        image::RgbaImage::from_pixel(10, 10, image::Rgba([0, 0, 0, 255]))
            .save(&other)
            .unwrap();
        settings::save_background_image_path(dir.path(), &other.to_string_lossy()).unwrap();
        assert_eq!(display_source(dir.path()), Some(other));
    }

    #[test]
    fn generating_with_no_effect_removes_the_cache_and_no_picture_is_an_error() {
        let (dir, pic) = vault_with_picture();
        with_effect(dir.path(), "sepia");
        generate(dir.path()).unwrap();
        with_effect(dir.path(), "none");
        assert_eq!(generate(dir.path()).unwrap(), pic);
        assert!(!settings::background_cache_path(dir.path()).exists());
        settings::clear_background_image_path(dir.path()).unwrap();
        assert!(generate(dir.path()).is_err());
        assert_eq!(display_source(dir.path()), None);
    }

    #[test]
    fn a_picture_that_was_deleted_shows_nothing() {
        let (dir, pic) = vault_with_picture();
        std::fs::remove_file(pic).unwrap();
        assert_eq!(display_source(dir.path()), None);
    }
}
