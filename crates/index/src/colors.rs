//! Dominant color palette extraction and perceptual color distance helpers.

use std::collections::HashMap;

use image::{DynamicImage, imageops::FilterType};
use serde::{Deserialize, Serialize};

/// A dominant color swatch extracted from an image.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorSwatch {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// Share of opaque pixels in this cluster (`0.0..=1.0`).
    pub ratio: f32,
}

/// Extracts up to `max_colors` dominant colors from `img` using fast 4-bit-per-channel
/// quantization on a downscaled copy, ignoring mostly transparent pixels.
pub fn extract_dominant_colors(img: &DynamicImage, max_colors: usize) -> Vec<ColorSwatch> {
    if max_colors == 0 {
        return Vec::new();
    }
    let small = if img.width().max(img.height()) > 64 {
        img.resize(64, 64, FilterType::Triangle)
    } else {
        img.clone()
    };
    let rgba = small.to_rgba8();

    // Key: 12-bit quantized RGB (4 bits per channel). Value: (count, sum_r, sum_g, sum_b).
    let mut buckets: HashMap<u16, (u64, u64, u64, u64)> = HashMap::new();
    let mut total_opaque = 0u64;

    for px in rgba.pixels() {
        if px[3] < 128 {
            continue;
        }
        total_opaque += 1;
        let key =
            (((px[0] as u16) >> 4) << 8) | (((px[1] as u16) >> 4) << 4) | ((px[2] as u16) >> 4);
        let entry = buckets.entry(key).or_insert((0, 0, 0, 0));
        entry.0 += 1;
        entry.1 += px[0] as u64;
        entry.2 += px[1] as u64;
        entry.3 += px[2] as u64;
    }

    if total_opaque == 0 {
        return Vec::new();
    }

    let mut clusters: Vec<(u64, u8, u8, u8)> = buckets
        .into_values()
        .map(|(count, sr, sg, sb)| {
            (
                count,
                (sr / count) as u8,
                (sg / count) as u8,
                (sb / count) as u8,
            )
        })
        .collect();
    clusters.sort_by(|a, b| b.0.cmp(&a.0));

    // Merge clusters that are visually very close so the palette shows distinct hues.
    let mut selected: Vec<(u64, u8, u8, u8)> = Vec::new();
    for (count, r, g, b) in clusters {
        if let Some(existing) = selected
            .iter_mut()
            .find(|(_, er, eg, eb)| color_distance((r, g, b), (*er, *eg, *eb)) < 0.14)
        {
            existing.0 += count;
            continue;
        }
        selected.push((count, r, g, b));
        if selected.len() >= max_colors {
            break;
        }
    }

    selected
        .into_iter()
        .map(|(count, r, g, b)| ColorSwatch {
            r,
            g,
            b,
            ratio: (count as f32 / total_opaque as f32).clamp(0.0, 1.0),
        })
        .collect()
}

/// Normalized perceptual RGB distance (`0.0` = identical, `1.0` = black vs white).
pub fn color_distance(a: (u8, u8, u8), b: (u8, u8, u8)) -> f32 {
    let rmean = (a.0 as f32 + b.0 as f32) * 0.5;
    let dr = a.0 as f32 - b.0 as f32;
    let dg = a.1 as f32 - b.1 as f32;
    let db = a.2 as f32 - b.2 as f32;
    let wr = 2.0 + rmean / 256.0;
    let wg = 4.0;
    let wb = 2.0 + (255.0 - rmean) / 256.0;
    let max_sq = wr * 255.0 * 255.0 + wg * 255.0 * 255.0 + wb * 255.0 * 255.0;
    ((wr * dr * dr + wg * dg * dg + wb * db * db) / max_sq).sqrt()
}
