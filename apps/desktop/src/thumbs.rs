//! Tile thumbnail decoding and visible-window calculation for the explorer grid.

use std::ops::Range;
use std::path::Path;

use slint::{Rgba8Pixel, SharedPixelBuffer};

pub const TILE_IMAGE_EDGE: u32 = 192;

pub type Decoded = Option<SharedPixelBuffer<Rgba8Pixel>>;

pub struct TileWindow {
    pub load: Range<usize>,
    pub keep: Range<usize>,
}

/// Computes which tile indices to decode now (`load`) and which to keep in memory (`keep`).
pub fn tile_window(first: usize, last: usize, len: usize) -> TileWindow {
    if len == 0 || first > last {
        return TileWindow {
            load: 0..0,
            keep: 0..0,
        };
    }
    let last = last.min(len - 1);
    let span = (last - first + 1).max(1);
    let load_margin = span * 2;
    let keep_margin = span * 6;
    TileWindow {
        load: first.saturating_sub(load_margin)..(last + 1 + load_margin).min(len),
        keep: first.saturating_sub(keep_margin)..(last + 1 + keep_margin).min(len),
    }
}

/// Decodes an image and scales it down so its longest edge is at most `TILE_IMAGE_EDGE`.
pub fn decode(path: &Path) -> Decoded {
    decode_to(path, TILE_IMAGE_EDGE)
}

/// Decodes an image and scales it down so its longest edge is at most `edge`.
pub fn decode_to(path: &Path, edge: u32) -> Decoded {
    let img = image::open(path).ok()?;
    let img = if img.width().max(img.height()) > edge {
        img.resize(edge, edge, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    ))
}
