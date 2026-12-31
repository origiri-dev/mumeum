//! Persistent on-disk thumbnail cache keyed by source `(path, mtime, size)`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use image::{DynamicImage, GenericImageView, imageops::FilterType};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_THUMB_EDGE: u32 = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThumbMeta {
    pub width: u32,
    pub height: u32,
    /// `"png"` (when source has alpha) or `"jpg"`.
    pub format: String,
}

#[derive(Debug, Clone)]
pub struct CachedThumb {
    pub thumb_path: PathBuf,
    pub meta: ThumbMeta,
}

/// Manages a persistent thumbnail directory on disk with atomic writes.
#[derive(Debug, Clone)]
pub struct ThumbnailCache {
    root: PathBuf,
}

impl ThumbnailCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn default_cache_dir() -> Option<PathBuf> {
        directories::ProjectDirs::from("dev", "mumeum", "mumeum")
            .map(|d| d.cache_dir().join("thumbnails"))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn entry_dir(&self, source: &Path, mtime_secs: i64, size: u64) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(source.to_string_lossy().as_bytes());
        hasher.update(b":");
        hasher.update(mtime_secs.to_le_bytes());
        hasher.update(b":");
        hasher.update(size.to_le_bytes());
        let hex = format!("{:x}", hasher.finalize());
        self.root.join(&hex[..2]).join(&hex)
    }

    /// Returns an existing cached thumbnail if present and valid.
    pub fn get(&self, source: &Path, mtime_secs: i64, size: u64) -> Option<CachedThumb> {
        let dir = self.entry_dir(source, mtime_secs, size);
        let meta_bytes = fs::read(dir.join("meta.json")).ok()?;
        let meta: ThumbMeta = serde_json::from_slice(&meta_bytes).ok()?;
        let thumb_path = dir.join(format!("thumb.{}", meta.format));
        if thumb_path.is_file() {
            Some(CachedThumb { thumb_path, meta })
        } else {
            None
        }
    }

    /// Returns a cached thumbnail, or generates and persists one from `source` if missing.
    /// Also returns the decoded source image when generation occurred so callers (e.g. color
    /// extraction) can reuse it without decoding twice.
    pub fn get_or_generate(
        &self,
        source: &Path,
        mtime_secs: i64,
        size: u64,
    ) -> io::Result<(CachedThumb, Option<DynamicImage>)> {
        if let Some(existing) = self.get(source, mtime_secs, size) {
            return Ok((existing, None));
        }
        let img = image::open(source)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("decode error: {e}")))?;
        let (width, height) = img.dimensions();
        let has_alpha = img.color().has_alpha();
        let format = if has_alpha { "png" } else { "jpg" }.to_string();

        let thumb = if width.max(height) > MAX_THUMB_EDGE {
            img.resize(MAX_THUMB_EDGE, MAX_THUMB_EDGE, FilterType::Triangle)
        } else {
            img.clone()
        };

        let dir = self.entry_dir(source, mtime_secs, size);
        fs::create_dir_all(&dir)?;

        let thumb_path = dir.join(format!("thumb.{format}"));
        let tmp_thumb = dir.join(format!("thumb.{format}.tmp"));
        if has_alpha {
            thumb.save_with_format(&tmp_thumb, image::ImageFormat::Png)
        } else {
            thumb
                .to_rgb8()
                .save_with_format(&tmp_thumb, image::ImageFormat::Jpeg)
        }
        .map_err(|e| io::Error::other(format!("save thumb error: {e}")))?;
        fs::rename(&tmp_thumb, &thumb_path)?;

        let meta = ThumbMeta {
            width,
            height,
            format,
        };
        let tmp_meta = dir.join("meta.json.tmp");
        let meta_path = dir.join("meta.json");
        fs::write(&tmp_meta, serde_json::to_vec(&meta)?)?;
        fs::rename(&tmp_meta, &meta_path)?;

        Ok((CachedThumb { thumb_path, meta }, Some(img)))
    }
}
