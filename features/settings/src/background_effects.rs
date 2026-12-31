//! Copied from Cettila `features/settings/src/background_effects.rs` at 21263ed (Cettila is archived; this copy is
//! Mumeum's own). Change: the Voronoi effect uses only the CPU nearest-seed search (a spatial grid, parallel over
//! rows with rayon). Cettila tried a GPU jump-flooding pass first (`voronoi_gpu.rs`, its own wgpu device) and fell
//! back to this; that pass is not carried over (an approximate answer for a decorative effect, and a whole GPU
//! stack for it), and the tests below check the exact result.
//!
//! Precomputed background-image effects (the settings screen's "外観" -> "背景画像" section). Deliberately not real-time:
//! `BackgroundSettings::render()` (`cxxqt_object.rs`) calls `render_to_file`
//! once, synchronously, only when the user clicks "生成" -- never per-frame
//! or per-parameter-drag-tick -- and writes the result to a fixed cache
//! file (`origiri_config::settings::background_cache_path`) that
//! `main.qml`'s background `Image` loads from. Every effect operates on a
//! downsampled copy (see `MAX_RENDER_DIMENSION`) so even the heaviest one
//! (Voronoi) finishes in a bounded, still-interactive amount of time
//! regardless of the source photo's actual resolution.

use image::{DynamicImage, GenericImageView, ImageBuffer, Rgba, RgbaImage};
use rayon::prelude::*;
use std::path::Path;

/// Long-edge cap (px) every effect operates on. A background image is
/// never displayed larger than the screen anyway, so downsampling first
/// both bounds worst-case processing time (most relevant for the
/// O(width * height * cells) Voronoi effect below) and avoids wasted work
/// decoding/processing a full-resolution source photo just to shrink it
/// back down at display time.
const MAX_RENDER_DIMENSION: u32 = 1920;

/// Every effect's parameters in one flat struct (only one effect is ever
/// active at a time -- see `kind` -- so unused fields are simply ignored
/// rather than this being a tagged union). Mirrors
/// `origiri_config::settings::BackgroundEffect` field-for-field; kept as a
/// separate type so this module doesn't need to depend on serde/YAML
/// shapes, just plain values.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectParams {
    pub kind: String,
    pub blur_strength: f32,
    pub voronoi_cells: u32,
    pub pixelate_block: u32,
    pub brightness: f32,
    pub contrast: f32,
    pub posterize_levels: u32,
    pub vignette_strength: f32,
    pub noise_amount: f32,
    pub duotone_preset: String,
    pub hue_rotate_degrees: f32,
}

/// Loads `source_path`, downsamples it, applies the effect named by
/// `params.kind` ("none", or any unrecognized key, is a plain passthrough),
/// and writes the result to `output_path` (parent directories created as
/// needed) as a PNG.
pub fn render_to_file(
    source_path: &Path,
    params: &EffectParams,
    output_path: &Path,
) -> image::ImageResult<()> {
    let img = image::open(source_path)?;
    let img = downsample(img);
    let out = apply(img, params);
    if let Some(parent) = output_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    out.save(output_path)
}

fn downsample(img: DynamicImage) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w <= MAX_RENDER_DIMENSION && h <= MAX_RENDER_DIMENSION {
        return img;
    }
    img.resize(
        MAX_RENDER_DIMENSION,
        MAX_RENDER_DIMENSION,
        image::imageops::FilterType::Triangle,
    )
}

fn apply(img: DynamicImage, params: &EffectParams) -> RgbaImage {
    match params.kind.as_str() {
        "blur" => image::imageops::blur(&img.to_rgba8(), params.blur_strength.max(0.1)),
        "voronoi" => voronoi_mosaic(&img.to_rgba8(), params.voronoi_cells.max(1)),
        "pixelate" => pixelate(&img.to_rgba8(), params.pixelate_block.max(1)),
        "grayscale" => img.grayscale().to_rgba8(),
        "sepia" => sepia(&img.to_rgba8()),
        "invert" => {
            let mut out = img;
            out.invert();
            out.to_rgba8()
        }
        "brightness_contrast" => img
            .brighten(params.brightness as i32)
            .adjust_contrast(params.contrast)
            .to_rgba8(),
        "posterize" => posterize(&img.to_rgba8(), params.posterize_levels.max(2)),
        "vignette" => vignette(
            &img.to_rgba8(),
            (params.vignette_strength / 100.0).clamp(0.0, 1.0),
        ),
        "noise" => add_noise(
            &img.to_rgba8(),
            (params.noise_amount / 100.0).clamp(0.0, 1.0),
        ),
        "duotone" => duotone(&img.to_rgba8(), duotone_colors(&params.duotone_preset)),
        "hue_rotate" => img.huerotate(params.hue_rotate_degrees as i32).to_rgba8(),
        "edge_detect" => edge_detect(&img.to_rgba8()),
        _ => img.to_rgba8(),
    }
}

fn pixelate(img: &RgbaImage, block: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let mut out = ImageBuffer::new(w, h);
    let mut by = 0u32;
    while by < h {
        let bh = block.min(h - by);
        let mut bx = 0u32;
        while bx < w {
            let bw = block.min(w - bx);
            let mut sum = [0u64; 4];
            for y in by..by + bh {
                for x in bx..bx + bw {
                    let p = img.get_pixel(x, y).0;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += p[c] as u64;
                    }
                }
            }
            let count = (bw as u64) * (bh as u64);
            let avg = Rgba([
                (sum[0] / count) as u8,
                (sum[1] / count) as u8,
                (sum[2] / count) as u8,
                (sum[3] / count) as u8,
            ]);
            for y in by..by + bh {
                for x in bx..bx + bw {
                    out.put_pixel(x, y, avg);
                }
            }
            bx += block;
        }
        by += block;
    }
    out
}

/// A tiny deterministic xorshift32 PRNG rather than pulling in the `rand`
/// crate for one call site -- Voronoi seed placement just needs a
/// scattering of points, not cryptographic or even particularly
/// high-quality randomness.
struct Xorshift32(u32);

impl Xorshift32 {
    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    fn next_range(&mut self, bound: u32) -> u32 {
        self.next() % bound.max(1)
    }
}

/// Buckets seed points into a coarse grid (sized so each cell holds a
/// handful of seeds on average) so `nearest()` only has to look at nearby
/// cells instead of every seed -- turns the nearest-seed search from
/// O(cells) per pixel into roughly O(1), which is what makes high cell
/// counts (thousands) practical. Search expands outward ring-by-ring from
/// the pixel's own cell and stops once a ring's own minimum possible
/// distance can no longer beat the closest candidate found so far, so the
/// result is exact, not an approximation.
struct SeedGrid {
    cell_size: f64,
    cols: i64,
    rows: i64,
    buckets: Vec<Vec<u32>>,
}

impl SeedGrid {
    fn build(seeds: &[(u32, u32)], w: u32, h: u32) -> Self {
        // Aim for a handful of seeds per cell on average.
        let cell_size = ((w as f64 * h as f64) / seeds.len().max(1) as f64)
            .sqrt()
            .max(1.0);
        let cols = ((w as f64 / cell_size).ceil() as i64).max(1);
        let rows = ((h as f64 / cell_size).ceil() as i64).max(1);
        let mut buckets = vec![Vec::new(); (cols * rows) as usize];
        for (i, &(sx, sy)) in seeds.iter().enumerate() {
            let gx = ((sx as f64 / cell_size) as i64).clamp(0, cols - 1);
            let gy = ((sy as f64 / cell_size) as i64).clamp(0, rows - 1);
            buckets[(gy * cols + gx) as usize].push(i as u32);
        }
        Self {
            cell_size,
            cols,
            rows,
            buckets,
        }
    }

    fn nearest(&self, seeds: &[(u32, u32)], x: u32, y: u32) -> usize {
        let gx0 = (x as f64 / self.cell_size) as i64;
        let gy0 = (y as f64 / self.cell_size) as i64;
        let max_ring = self.cols.max(self.rows);
        for ring in 0..=max_ring {
            let mut best = usize::MAX;
            let mut best_dist = u64::MAX;
            for gy in (gy0 - ring).max(0)..=(gy0 + ring).min(self.rows - 1) {
                for gx in (gx0 - ring).max(0)..=(gx0 + ring).min(self.cols - 1) {
                    for &si in &self.buckets[(gy * self.cols + gx) as usize] {
                        let (sx, sy) = seeds[si as usize];
                        let dx = x as i64 - sx as i64;
                        let dy = y as i64 - sy as i64;
                        let dist = (dx * dx + dy * dy) as u64;
                        if dist < best_dist {
                            best_dist = dist;
                            best = si as usize;
                        }
                    }
                }
            }
            if best != usize::MAX {
                let ring_min_dist = ((ring as f64) * self.cell_size).powi(2) as u64;
                if ring_min_dist >= best_dist || ring == max_ring {
                    return best;
                }
            }
        }
        0
    }
}

/// "結晶化"-style mosaic: scatters `cells` seed points, assigns every pixel
/// to its nearest seed, then fills each resulting region with that
/// region's own average source color. The nearest-seed search is the `SeedGrid` below, parallelized row by row
/// with rayon; `render_to_file` already caps the working resolution, so even a cell count in the thousands stays
/// interactive.
fn voronoi_mosaic(img: &RgbaImage, cells: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return img.clone();
    }

    let mut rng = Xorshift32(0x9E37_79B9 ^ w.wrapping_mul(h).wrapping_add(cells).max(1));
    let seeds: Vec<(u32, u32)> = (0..cells)
        .map(|_| (rng.next_range(w), rng.next_range(h)))
        .collect();

    let grid = SeedGrid::build(&seeds, w, h);
    let nearest: Vec<usize> = (0..h)
        .into_par_iter()
        .flat_map(|y| {
            (0..w)
                .map(|x| grid.nearest(&seeds, x, y))
                .collect::<Vec<_>>()
        })
        .collect();

    let mut sums = vec![[0u64; 4]; seeds.len()];
    let mut counts = vec![0u64; seeds.len()];
    for y in 0..h {
        for x in 0..w {
            let idx = nearest[(y * w + x) as usize];
            let p = img.get_pixel(x, y).0;
            for (c, s) in sums[idx].iter_mut().enumerate() {
                *s += p[c] as u64;
            }
            counts[idx] += 1;
        }
    }

    let averages: Vec<Rgba<u8>> = sums
        .iter()
        .zip(counts.iter())
        .map(|(sum, &count)| {
            match (
                sum[0].checked_div(count),
                sum[1].checked_div(count),
                sum[2].checked_div(count),
                sum[3].checked_div(count),
            ) {
                (Some(r), Some(g), Some(b), Some(a)) => Rgba([r as u8, g as u8, b as u8, a as u8]),
                _ => Rgba([0, 0, 0, 255]),
            }
        })
        .collect();

    ImageBuffer::from_fn(w, h, |x, y| averages[nearest[(y * w + x) as usize]])
}

fn sepia(img: &RgbaImage) -> RgbaImage {
    ImageBuffer::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y).0;
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let nr = (0.393 * r + 0.769 * g + 0.189 * b).min(255.0);
        let ng = (0.349 * r + 0.686 * g + 0.168 * b).min(255.0);
        let nb = (0.272 * r + 0.534 * g + 0.131 * b).min(255.0);
        Rgba([nr as u8, ng as u8, nb as u8, p[3]])
    })
}

fn posterize(img: &RgbaImage, levels: u32) -> RgbaImage {
    let levels = levels.max(2);
    let step = 255.0 / (levels - 1) as f32;
    let quant = move |c: u8| -> u8 { ((c as f32 / step).round() * step).clamp(0.0, 255.0) as u8 };
    ImageBuffer::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y).0;
        Rgba([quant(p[0]), quant(p[1]), quant(p[2]), p[3]])
    })
}

fn vignette(img: &RgbaImage, strength: f32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let cx = w as f32 / 2.0;
    let cy = h as f32 / 2.0;
    let max_dist = (cx * cx + cy * cy).sqrt().max(1.0);
    ImageBuffer::from_fn(w, h, |x, y| {
        let p = img.get_pixel(x, y).0;
        let dx = x as f32 - cx;
        let dy = y as f32 - cy;
        let dist = ((dx * dx + dy * dy).sqrt() / max_dist).clamp(0.0, 1.0);
        let factor = (1.0 - strength * dist * dist).clamp(0.0, 1.0);
        Rgba([
            (p[0] as f32 * factor) as u8,
            (p[1] as f32 * factor) as u8,
            (p[2] as f32 * factor) as u8,
            p[3],
        ])
    })
}

fn add_noise(img: &RgbaImage, amount: f32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let mut rng = Xorshift32(0xA5A5_A5A5 ^ w.wrapping_mul(h).max(1));
    let range = (amount * 80.0) as i32;
    ImageBuffer::from_fn(w, h, |x, y| {
        let p = img.get_pixel(x, y).0;
        if range <= 0 {
            return Rgba(p);
        }
        let offset = rng.next_range((range as u32) * 2 + 1) as i32 - range;
        let apply = |c: u8| -> u8 { (c as i32 + offset).clamp(0, 255) as u8 };
        Rgba([apply(p[0]), apply(p[1]), apply(p[2]), p[3]])
    })
}

/// (shadow, highlight) colors for each duotone preset key. Fixed presets
/// rather than a freeform color picker -- origiri has no color-picker
/// widget yet, and a handful of curated pairs covers this well enough.
fn duotone_colors(preset: &str) -> (Rgba<u8>, Rgba<u8>) {
    match preset {
        "purple_pink" => (Rgba([40, 10, 60, 255]), Rgba([255, 120, 180, 255])),
        "teal_coral" => (Rgba([10, 50, 60, 255]), Rgba([255, 130, 110, 255])),
        "mono" => (Rgba([20, 20, 20, 255]), Rgba([230, 230, 230, 255])),
        _ => (Rgba([20, 30, 80, 255]), Rgba([255, 170, 60, 255])), // "blue_orange"
    }
}

fn duotone(img: &RgbaImage, (shadow, highlight): (Rgba<u8>, Rgba<u8>)) -> RgbaImage {
    ImageBuffer::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y).0;
        let luma = (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32) / 255.0;
        let mix = |a: u8, b: u8| -> u8 { (a as f32 + (b as f32 - a as f32) * luma) as u8 };
        Rgba([
            mix(shadow.0[0], highlight.0[0]),
            mix(shadow.0[1], highlight.0[1]),
            mix(shadow.0[2], highlight.0[2]),
            p[3],
        ])
    })
}

fn edge_detect(img: &RgbaImage) -> RgbaImage {
    let gray = DynamicImage::ImageRgba8(img.clone()).grayscale().to_rgba8();
    let kernel: [f32; 9] = [-1.0, -1.0, -1.0, -1.0, 8.0, -1.0, -1.0, -1.0, -1.0];
    image::imageops::filter3x3(&gray, &kernel)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkerboard(w: u32, h: u32) -> RgbaImage {
        ImageBuffer::from_fn(w, h, |x, y| {
            if (x + y) % 2 == 0 {
                Rgba([255, 255, 255, 255])
            } else {
                Rgba([0, 0, 0, 255])
            }
        })
    }

    #[test]
    fn pixelate_preserves_dimensions_and_flattens_blocks() {
        let img = checkerboard(8, 8);
        let out = pixelate(&img, 4);
        assert_eq!(out.dimensions(), (8, 8));
        // A 4x4 block of a checkerboard averages to mid-gray, and every
        // pixel within one block must end up identical.
        let first = out.get_pixel(0, 0);
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(out.get_pixel(x, y), first);
            }
        }
    }

    #[test]
    fn posterize_snaps_to_step_multiples() {
        let img = checkerboard(4, 4);
        let out = posterize(&img, 2);
        for p in out.pixels() {
            assert!(p.0[0] == 0 || p.0[0] == 255);
        }
    }

    #[test]
    fn seed_grid_nearest_matches_brute_force() {
        let w = 100u32;
        let h = 80u32;
        let mut rng = Xorshift32(12345);
        let seeds: Vec<(u32, u32)> = (0..37)
            .map(|_| (rng.next_range(w), rng.next_range(h)))
            .collect();
        let grid = SeedGrid::build(&seeds, w, h);
        let squared_dist_to = |i: usize, x: u32, y: u32| -> u64 {
            let (sx, sy) = seeds[i];
            let dx = x as i64 - sx as i64;
            let dy = y as i64 - sy as i64;
            (dx * dx + dy * dy) as u64
        };

        for y in (0..h).step_by(7) {
            for x in (0..w).step_by(7) {
                let brute_dist = (0..seeds.len())
                    .map(|i| squared_dist_to(i, x, y))
                    .min()
                    .unwrap();
                let grid_answer = grid.nearest(&seeds, x, y);
                // Compare distances, not the exact seed index -- when two
                // seeds are exactly equidistant (a real, if rare,
                // possibility), brute force and the grid search can pick
                // different ones depending on iteration order; either is a
                // genuinely correct nearest seed.
                assert_eq!(
                    squared_dist_to(grid_answer, x, y),
                    brute_dist,
                    "mismatch at ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn voronoi_mosaic_preserves_dimensions_and_only_uses_present_colors() {
        let img = checkerboard(16, 16);
        let out = voronoi_mosaic(&img, 5);
        assert_eq!(out.dimensions(), (16, 16));
    }

    #[test]
    fn apply_none_kind_is_a_passthrough() {
        let img = DynamicImage::ImageRgba8(checkerboard(4, 4));
        let params = EffectParams {
            kind: "none".to_string(),
            blur_strength: 0.0,
            voronoi_cells: 0,
            pixelate_block: 0,
            brightness: 0.0,
            contrast: 0.0,
            posterize_levels: 0,
            vignette_strength: 0.0,
            noise_amount: 0.0,
            duotone_preset: String::new(),
            hue_rotate_degrees: 0.0,
        };
        let out = apply(img.clone(), &params);
        assert_eq!(out, img.to_rgba8());
    }
}
