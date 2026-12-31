//! In-place media metadata index (SQLite) and persistent thumbnail cache for Mumeum.

pub mod colors;
pub mod db;
pub mod thumbs;

use serde::{Deserialize, Serialize};

pub use colors::{ColorSwatch, color_distance, extract_dominant_colors};
pub use db::IndexDb;
pub use thumbs::{CachedThumb, ThumbMeta, ThumbnailCache};

/// Indexed metadata and user annotations for a local media file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaItem {
    pub id: i64,
    pub path: String,
    pub size: u64,
    pub mtime_secs: i64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: Option<String>,
    /// 0 (unrated) ..= 5.
    pub rating: u8,
    pub memo: String,
    pub url: String,
    pub tags: Vec<String>,
    pub colors: Vec<ColorSwatch>,
}

/// Query criteria for filtering indexed media items.
#[derive(Debug, Clone, Default)]
pub struct SearchFilter {
    /// Substring match against path, memo, url, or tags (case-insensitive).
    pub query: String,
    /// Optional directory prefix to restrict results to.
    pub dir_prefix: Option<String>,
    /// Allowed lowercase extensions without dot (e.g. `["png", "webp"]`).
    pub extensions: Vec<String>,
    /// Minimum star rating (1..=5).
    pub min_rating: Option<u8>,
    /// Required tags (all must be present).
    pub tags: Vec<String>,
    /// When true, only items with zero tags are returned.
    pub uncategorized_only: bool,
    /// Target RGB color and maximum normalized distance (`0.0..=1.0`, typical `~0.25`).
    pub color: Option<(u8, u8, u8, f32)>,
}
