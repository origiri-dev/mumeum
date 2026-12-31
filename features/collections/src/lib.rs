//! Media collection scanning, indexing, and filtering backed by `mumeum-index`.

use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use mumeum_index::{IndexDb, MediaItem, SearchFilter, extract_dominant_colors};

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "webp"];
const MEDIA_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "bmp", "gif", "webp", "svg", "mp4", "m4v", "mov", "mkv", "webm", "avi",
    "tmt", "md", "txt",
];

/// Parses a `#RRGGBB` hex color string into `(r, g, b)`.
pub fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.trim().strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

fn is_supported_media(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_lowercase();
    MEDIA_EXTENSIONS.contains(&lower.as_str())
}

fn is_decodable_image(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_lowercase();
    IMAGE_EXTENSIONS.contains(&lower.as_str())
}

fn file_mtime_size(meta: &fs::Metadata) -> (u64, i64) {
    let size = meta.len();
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    (size, mtime_secs)
}

/// UI-agnostic media collection catalog backed by `mumeum_index::IndexDb`.
pub struct CollectionCatalog {
    db: IndexDb,
}

impl CollectionCatalog {
    pub fn open_for_vault(vault_root: &Path) -> rusqlite::Result<Self> {
        Ok(Self {
            db: IndexDb::open_for_vault(vault_root)?,
        })
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        Ok(Self {
            db: IndexDb::open_in_memory()?,
        })
    }

    /// Indexes a single file if missing or modified; returns `true` if indexed.
    pub fn index_file(&mut self, path: &Path) -> rusqlite::Result<bool> {
        if !is_supported_media(path) {
            return Ok(false);
        }
        let Ok(meta) = fs::metadata(path) else {
            return Ok(false);
        };
        if !meta.is_file() {
            return Ok(false);
        }
        let (size, mtime_secs) = file_mtime_size(&meta);
        if !self.db.needs_reindex(path, size, mtime_secs)? {
            return Ok(false);
        }

        let format = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase());

        let (width, height, colors) = if is_decodable_image(path) {
            match image::open(path) {
                Ok(img) => {
                    let w = img.width();
                    let h = img.height();
                    let swatches = extract_dominant_colors(&img, 5);
                    (Some(w), Some(h), swatches)
                }
                Err(_) => (None, None, Vec::new()),
            }
        } else {
            (None, None, Vec::new())
        };

        self.db.upsert_scanned_file(
            path,
            size,
            mtime_secs,
            width,
            height,
            format.as_deref(),
            &colors,
        )?;
        Ok(true)
    }

    /// Recursively scans `root` (skipping dotfiles/hidden directories) and indexes supported files.
    pub fn scan_dir(&mut self, root: &Path) -> usize {
        let mut count = 0;
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(read_dir) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in read_dir.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with('.') {
                    continue;
                }
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if self.index_file(&path).unwrap_or(false) {
                    count += 1;
                }
            }
        }
        count
    }

    pub fn query(&self, filter: &SearchFilter) -> rusqlite::Result<Vec<MediaItem>> {
        self.db.query(filter)
    }

    pub fn get_item(&self, path: &Path) -> rusqlite::Result<Option<MediaItem>> {
        self.db.get_item(path)
    }

    pub fn set_rating(&self, path: &Path, rating: u8) -> rusqlite::Result<()> {
        self.db.set_rating(path, rating)
    }

    pub fn add_tag(&mut self, path: &Path, tag: &str) -> rusqlite::Result<()> {
        self.db.add_tag(path, tag)
    }

    pub fn remove_tag(&self, path: &Path, tag: &str) -> rusqlite::Result<()> {
        self.db.remove_tag(path, tag)
    }

    pub fn all_tags(&self) -> rusqlite::Result<Vec<(String, usize)>> {
        self.db.all_tags()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn parse_hex_rgb_accepts_valid_and_rejects_invalid() {
        assert_eq!(parse_hex_rgb("#d43838"), Some((0xd4, 0x38, 0x38)));
        assert_eq!(parse_hex_rgb("d43838"), None);
        assert_eq!(parse_hex_rgb("#fff"), None);
    }

    #[test]
    fn scan_dir_indexes_images_and_queries_by_rating_and_tag() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("photos");
        fs::create_dir_all(&sub).unwrap();
        let img_path = sub.join("red.png");
        let buf: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(8, 8, Rgba([220, 40, 40, 255]));
        buf.save(&img_path).unwrap();

        let mut catalog = CollectionCatalog::open_in_memory().unwrap();
        assert_eq!(catalog.scan_dir(dir.path()), 1);
        // Second scan skips unchanged file.
        assert_eq!(catalog.scan_dir(dir.path()), 0);

        catalog.set_rating(&img_path, 4).unwrap();
        catalog.add_tag(&img_path, "favorite").unwrap();

        let rated = catalog
            .query(&SearchFilter {
                min_rating: Some(4),
                tags: vec!["favorite".to_string()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rated.len(), 1);
        assert_eq!(rated[0].width, Some(8));
        assert_eq!(rated[0].rating, 4);
    }
}
