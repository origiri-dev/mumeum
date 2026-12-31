//! Manages the per-vault `mumeum-index` SQLite database and shared `ThumbnailCache`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use mumeum_index::{IndexDb, MediaItem, SearchFilter, ThumbnailCache, extract_dominant_colors};
use mumeum_preview::media::{self, MediaKind};
use rayon::prelude::*;
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::thumbs;

#[derive(Clone)]
pub struct IndexService {
    db: Arc<Mutex<Option<IndexDb>>>,
    vault_root: Arc<Mutex<Option<PathBuf>>>,
    cache: ThumbnailCache,
}

fn file_stat(path: &Path) -> Option<(u64, i64)> {
    let meta = fs::metadata(path).ok()?;
    let size = meta.len();
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some((size, mtime_secs))
}

fn collect_media_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if matches!(name_str.as_ref(), "target" | "node_modules") {
                continue;
            }
            collect_media_recursive(&path, out);
        } else if media::kind_of(&path) == Some(MediaKind::Image) {
            out.push(path);
        }
    }
}

impl IndexService {
    pub fn open_default() -> Self {
        let cache_dir = ThumbnailCache::default_cache_dir()
            .unwrap_or_else(|| std::env::temp_dir().join("mumeum-thumbnails"));
        Self {
            db: Arc::new(Mutex::new(None)),
            vault_root: Arc::new(Mutex::new(None)),
            cache: ThumbnailCache::new(cache_dir),
        }
    }

    pub fn open_vault(&self, root: Option<&Path>) {
        let next_db = root.and_then(|r| IndexDb::open_for_vault(r).ok());
        if let Ok(mut guard) = self.db.lock() {
            *guard = next_db;
        }
        if let Ok(mut vr) = self.vault_root.lock() {
            *vr = root.map(Path::to_path_buf);
        }
    }

    pub fn has_vault(&self) -> bool {
        self.db.lock().ok().is_some_and(|g| g.is_some())
    }

    /// Returns a downscaled tile buffer from the persistent thumbnail cache (generating and
    /// indexing metadata + dominant colors when a Vault is open).
    pub fn ensure_tile(&self, path: &Path) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
        let (size, mtime_secs) = file_stat(path)?;
        let (cached, maybe_img) = self.cache.get_or_generate(path, mtime_secs, size).ok()?;

        let needs_db = self
            .db
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(|db| db.needs_reindex(path, size, mtime_secs).ok()))
            .unwrap_or(false);

        if needs_db {
            let img = maybe_img.or_else(|| image::open(&cached.thumb_path).ok());
            let colors = img
                .as_ref()
                .map(|i| extract_dominant_colors(i, 5))
                .unwrap_or_default();
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase());
            if let Ok(mut guard) = self.db.lock()
                && let Some(db) = guard.as_mut()
            {
                let _ = db.upsert_scanned_file(
                    path,
                    size,
                    mtime_secs,
                    Some(cached.meta.width),
                    Some(cached.meta.height),
                    ext.as_deref(),
                    &colors,
                );
            }
        }

        thumbs::decode(&cached.thumb_path)
    }

    /// Recursively scans and indexes `vault_root` in the background.
    pub fn index_vault_async(
        &self,
        vault_root: PathBuf,
        on_done: impl Fn() + Send + 'static,
    ) {
        let db = self.db.clone();
        let cache = self.cache.clone();
        std::thread::spawn(move || {
            let mut paths = Vec::new();
            collect_media_recursive(&vault_root, &mut paths);
            let to_index: Vec<(PathBuf, u64, i64)> = paths
                .into_iter()
                .filter_map(|p| {
                    let (size, mtime) = file_stat(&p)?;
                    let needs = db
                        .lock()
                        .ok()
                        .and_then(|g| {
                            g.as_ref()
                                .and_then(|d| d.needs_reindex(&p, size, mtime).ok())
                        })
                        .unwrap_or(false);
                    needs.then_some((p, size, mtime))
                })
                .collect();

            to_index.into_par_iter().for_each(|(path, size, mtime)| {
                let Ok((cached, maybe_img)) = cache.get_or_generate(&path, mtime, size) else {
                    return;
                };
                let img = maybe_img.or_else(|| image::open(&cached.thumb_path).ok());
                let colors = img
                    .as_ref()
                    .map(|i| extract_dominant_colors(i, 5))
                    .unwrap_or_default();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase());
                if let Ok(mut guard) = db.lock()
                    && let Some(d) = guard.as_mut()
                {
                    let _ = d.upsert_scanned_file(
                        &path,
                        size,
                        mtime,
                        Some(cached.meta.width),
                        Some(cached.meta.height),
                        ext.as_deref(),
                        &colors,
                    );
                }
            });

            on_done();
        });
    }

    /// Indexes a flat list of file paths in the background (when a Vault is open).
    pub fn index_paths_async(
        &self,
        paths: Vec<PathBuf>,
        on_updated: impl Fn(PathBuf) + Send + Sync + 'static,
    ) {
        if !self.has_vault() {
            return;
        }
        let media_paths: Vec<(PathBuf, u64, i64)> = paths
            .into_iter()
            .filter(|p| media::kind_of(p) == Some(MediaKind::Image))
            .filter_map(|p| {
                let (size, mtime) = file_stat(&p)?;
                let needs = self
                    .db
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().and_then(|db| db.needs_reindex(&p, size, mtime).ok()))
                    .unwrap_or(false);
                needs.then_some((p, size, mtime))
            })
            .collect();

        if media_paths.is_empty() {
            return;
        }

        let db = self.db.clone();
        let cache = self.cache.clone();
        std::thread::spawn(move || {
            media_paths.into_par_iter().for_each(|(path, size, mtime)| {
                let Ok((cached, maybe_img)) = cache.get_or_generate(&path, mtime, size) else {
                    return;
                };
                let img = maybe_img.or_else(|| image::open(&cached.thumb_path).ok());
                let colors = img
                    .as_ref()
                    .map(|i| extract_dominant_colors(i, 5))
                    .unwrap_or_default();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase());
                if let Ok(mut guard) = db.lock()
                    && let Some(db) = guard.as_mut()
                {
                    let _ = db.upsert_scanned_file(
                        &path,
                        size,
                        mtime,
                        Some(cached.meta.width),
                        Some(cached.meta.height),
                        ext.as_deref(),
                        &colors,
                    );
                }
                on_updated(path);
            });
        });
    }

    pub fn query(&self, filter: &SearchFilter) -> Vec<MediaItem> {
        self.db
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(|db| db.query(filter).ok()))
            .unwrap_or_default()
    }

    pub fn get_item(&self, path: &Path) -> Option<MediaItem> {
        self.db
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(|db| db.get_item(path).ok().flatten()))
    }

    pub fn relocate(&self, old_path: &Path, new_path: &Path) {
        if let Ok(guard) = self.db.lock()
            && let Some(db) = guard.as_ref()
        {
            let _ = db.relocate_path(old_path, new_path);
        }
    }

    pub fn remove(&self, path: &Path) {
        if let Ok(guard) = self.db.lock()
            && let Some(db) = guard.as_ref()
        {
            let _ = db.remove_path(path);
        }
    }

    pub fn set_rating(&self, path: &Path, rating: u8) {
        if let Ok(guard) = self.db.lock()
            && let Some(db) = guard.as_ref()
        {
            let _ = db.set_rating(path, rating);
        }
    }

    pub fn add_tag(&self, path: &Path, tag: &str) {
        if let Ok(mut guard) = self.db.lock()
            && let Some(db) = guard.as_mut()
        {
            let _ = db.add_tag(path, tag);
        }
    }

    pub fn remove_tag(&self, path: &Path, tag: &str) {
        if let Ok(guard) = self.db.lock()
            && let Some(db) = guard.as_ref()
        {
            let _ = db.remove_tag(path, tag);
        }
    }

    pub fn set_url(&self, path: &Path, url: &str) {
        if let Ok(guard) = self.db.lock()
            && let Some(db) = guard.as_ref()
        {
            let _ = db.set_url(path, url);
        }
    }

    pub fn set_memo(&self, path: &Path, memo: &str) {
        if let Ok(guard) = self.db.lock()
            && let Some(db) = guard.as_ref()
        {
            let _ = db.set_memo(path, memo);
        }
    }
}
