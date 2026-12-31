//! SQLite metadata store for indexed local media files, tags, and dominant colors.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};

use crate::colors::{ColorSwatch, color_distance};
use crate::{MediaItem, SearchFilter};

pub struct IndexDb {
    conn: Connection,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl IndexDb {
    pub fn default_db_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("dev", "mumeum", "mumeum")
            .map(|d| d.data_local_dir().join("index.sqlite"))
    }

    /// Opens the per-vault metadata database at `<vault_root>/.mumeum/index.sqlite`.
    pub fn open_for_vault(vault_root: &Path) -> rusqlite::Result<Self> {
        Self::open(&vault_root.join(".mumeum").join("index.sqlite"))
    }

    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> rusqlite::Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                path TEXT UNIQUE NOT NULL,
                size INTEGER NOT NULL,
                mtime_secs INTEGER NOT NULL,
                width INTEGER,
                height INTEGER,
                format TEXT,
                rating INTEGER NOT NULL DEFAULT 0,
                memo TEXT NOT NULL DEFAULT '',
                url TEXT NOT NULL DEFAULT '',
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_items_path ON items(path);
            CREATE INDEX IF NOT EXISTS idx_items_rating ON items(rating);

            CREATE TABLE IF NOT EXISTS tags (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT UNIQUE NOT NULL
            );

            CREATE TABLE IF NOT EXISTS item_tags (
                item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                tag_id INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
                PRIMARY KEY (item_id, tag_id)
            );
            CREATE INDEX IF NOT EXISTS idx_item_tags_tag ON item_tags(tag_id);

            CREATE TABLE IF NOT EXISTS item_colors (
                item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                rank INTEGER NOT NULL,
                r INTEGER NOT NULL,
                g INTEGER NOT NULL,
                b INTEGER NOT NULL,
                ratio REAL NOT NULL,
                PRIMARY KEY (item_id, rank)
            );
            ",
        )?;
        Ok(Self { conn })
    }

    /// Returns `true` if `path` is missing from the index or its `(size, mtime_secs)` changed.
    pub fn needs_reindex(&self, path: &Path, size: u64, mtime_secs: i64) -> rusqlite::Result<bool> {
        let row: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT size, mtime_secs FROM items WHERE path = ?1",
                params![path_str(path)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(match row {
            Some((s, m)) => s != size as i64 || m != mtime_secs,
            None => true,
        })
    }

    /// Inserts or updates file metadata and dominant colors, preserving user annotations
    /// (`rating`, `memo`, `url`, `tags`) when the row already exists.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_scanned_file(
        &mut self,
        path: &Path,
        size: u64,
        mtime_secs: i64,
        width: Option<u32>,
        height: Option<u32>,
        format: Option<&str>,
        colors: &[ColorSwatch],
    ) -> rusqlite::Result<i64> {
        let p = path_str(path);
        let now = now_secs();
        let tx = self.conn.transaction()?;
        tx.execute(
            "
            INSERT INTO items (path, size, mtime_secs, width, height, format, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(path) DO UPDATE SET
                size = excluded.size,
                mtime_secs = excluded.mtime_secs,
                width = COALESCE(excluded.width, items.width),
                height = COALESCE(excluded.height, items.height),
                format = COALESCE(excluded.format, items.format),
                updated_at = excluded.updated_at
            ",
            params![
                p,
                size as i64,
                mtime_secs,
                width.map(|v| v as i64),
                height.map(|v| v as i64),
                format,
                now
            ],
        )?;
        let item_id: i64 =
            tx.query_row("SELECT id FROM items WHERE path = ?1", params![p], |r| {
                r.get(0)
            })?;

        tx.execute("DELETE FROM item_colors WHERE item_id = ?1", params![item_id])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO item_colors (item_id, rank, r, g, b, ratio) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for (rank, c) in colors.iter().enumerate() {
                stmt.execute(params![
                    item_id,
                    rank as i64,
                    c.r as i64,
                    c.g as i64,
                    c.b as i64,
                    c.ratio as f64
                ])?;
            }
        }
        tx.commit()?;
        Ok(item_id)
    }

    fn ensure_item_id(&self, path: &Path) -> rusqlite::Result<i64> {
        let p = path_str(path);
        if let Some(id) = self
            .conn
            .query_row("SELECT id FROM items WHERE path = ?1", params![p], |r| {
                r.get(0)
            })
            .optional()?
        {
            return Ok(id);
        }
        self.conn.execute(
            "INSERT INTO items (path, size, mtime_secs, updated_at) VALUES (?1, 0, 0, ?2)",
            params![p, now_secs()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Updates a stored item's path on rename or move, keeping all annotations and colors intact.
    pub fn relocate_path(&self, old_path: &Path, new_path: &Path) -> rusqlite::Result<bool> {
        let changed = self.conn.execute(
            "UPDATE items SET path = ?1, updated_at = ?2 WHERE path = ?3",
            params![path_str(new_path), now_secs(), path_str(old_path)],
        )?;
        Ok(changed > 0)
    }

    pub fn remove_path(&self, path: &Path) -> rusqlite::Result<bool> {
        let changed = self.conn.execute(
            "DELETE FROM items WHERE path = ?1",
            params![path_str(path)],
        )?;
        Ok(changed > 0)
    }

    pub fn set_rating(&self, path: &Path, rating: u8) -> rusqlite::Result<()> {
        let id = self.ensure_item_id(path)?;
        let clamped = rating.min(5) as i64;
        self.conn.execute(
            "UPDATE items SET rating = ?1, updated_at = ?2 WHERE id = ?3",
            params![clamped, now_secs(), id],
        )?;
        Ok(())
    }

    pub fn set_memo(&self, path: &Path, memo: &str) -> rusqlite::Result<()> {
        let id = self.ensure_item_id(path)?;
        self.conn.execute(
            "UPDATE items SET memo = ?1, updated_at = ?2 WHERE id = ?3",
            params![memo, now_secs(), id],
        )?;
        Ok(())
    }

    pub fn set_url(&self, path: &Path, url: &str) -> rusqlite::Result<()> {
        let id = self.ensure_item_id(path)?;
        self.conn.execute(
            "UPDATE items SET url = ?1, updated_at = ?2 WHERE id = ?3",
            params![url, now_secs(), id],
        )?;
        Ok(())
    }

    pub fn add_tag(&mut self, path: &Path, tag: &str) -> rusqlite::Result<()> {
        let tag = tag.trim();
        if tag.is_empty() {
            return Ok(());
        }
        let item_id = self.ensure_item_id(path)?;
        let tx = self.conn.transaction()?;
        tx.execute("INSERT OR IGNORE INTO tags (name) VALUES (?1)", params![tag])?;
        let tag_id: i64 =
            tx.query_row("SELECT id FROM tags WHERE name = ?1", params![tag], |r| {
                r.get(0)
            })?;
        tx.execute(
            "INSERT OR IGNORE INTO item_tags (item_id, tag_id) VALUES (?1, ?2)",
            params![item_id, tag_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_tag(&self, path: &Path, tag: &str) -> rusqlite::Result<()> {
        let Some(item_id): Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM items WHERE path = ?1",
                params![path_str(path)],
                |r| r.get(0),
            )
            .optional()?
        else {
            return Ok(());
        };
        self.conn.execute(
            "DELETE FROM item_tags WHERE item_id = ?1 AND tag_id IN (SELECT id FROM tags WHERE name = ?2)",
            params![item_id, tag.trim()],
        )?;
        Ok(())
    }

    pub fn all_tags(&self) -> rusqlite::Result<Vec<(String, usize)>> {
        let mut stmt = self.conn.prepare(
            "
            SELECT t.name, COUNT(it.item_id) AS cnt
            FROM tags t
            JOIN item_tags it ON it.tag_id = t.id
            GROUP BY t.id
            ORDER BY cnt DESC, t.name ASC
            ",
        )?;
        let rows = stmt.query_map([], |r| {
            let name: String = r.get(0)?;
            let count: i64 = r.get(1)?;
            Ok((name, count.max(0) as usize))
        })?;
        rows.collect()
    }

    pub fn get_item(&self, path: &Path) -> rusqlite::Result<Option<MediaItem>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, path, size, mtime_secs, width, height, format, rating, memo, url FROM items WHERE path = ?1",
                params![path_str(path)],
                |r| {
                    Ok(MediaItem {
                        id: r.get(0)?,
                        path: r.get(1)?,
                        size: r.get::<_, i64>(2)?.max(0) as u64,
                        mtime_secs: r.get(3)?,
                        width: r.get::<_, Option<i64>>(4)?.map(|v| v.max(0) as u32),
                        height: r.get::<_, Option<i64>>(5)?.map(|v| v.max(0) as u32),
                        format: r.get(6)?,
                        rating: r.get::<_, i64>(7)?.clamp(0, 5) as u8,
                        memo: r.get(8)?,
                        url: r.get(9)?,
                        tags: Vec::new(),
                        colors: Vec::new(),
                    })
                },
            )
            .optional()?;
        let Some(mut item) = row else {
            return Ok(None);
        };
        let mut tags_map = self.load_tags_map()?;
        let mut colors_map = self.load_colors_map()?;
        item.tags = tags_map.remove(&item.id).unwrap_or_default();
        item.colors = colors_map.remove(&item.id).unwrap_or_default();
        Ok(Some(item))
    }

    pub fn query(&self, filter: &SearchFilter) -> rusqlite::Result<Vec<MediaItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, path, size, mtime_secs, width, height, format, rating, memo, url
             FROM items
             ORDER BY path ASC",
        )?;
        let raw_items: Vec<MediaItem> = stmt
            .query_map([], |r| {
                Ok(MediaItem {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    size: r.get::<_, i64>(2)?.max(0) as u64,
                    mtime_secs: r.get(3)?,
                    width: r.get::<_, Option<i64>>(4)?.map(|v| v.max(0) as u32),
                    height: r.get::<_, Option<i64>>(5)?.map(|v| v.max(0) as u32),
                    format: r.get(6)?,
                    rating: r.get::<_, i64>(7)?.clamp(0, 5) as u8,
                    memo: r.get(8)?,
                    url: r.get(9)?,
                    tags: Vec::new(),
                    colors: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut tags_map = self.load_tags_map()?;
        let mut colors_map = self.load_colors_map()?;

        let query_lower = filter.query.trim().to_lowercase();
        let exts: Vec<String> = filter
            .extensions
            .iter()
            .map(|e| e.trim_start_matches('.').to_lowercase())
            .collect();

        let mut results = Vec::new();
        for mut item in raw_items {
            item.tags = tags_map.remove(&item.id).unwrap_or_default();
            item.colors = colors_map.remove(&item.id).unwrap_or_default();

            if let Some(ref prefix) = filter.dir_prefix
                && !item.path.starts_with(prefix)
            {
                continue;
            }
            if let Some(min_r) = filter.min_rating
                && item.rating < min_r
            {
                continue;
            }
            if !exts.is_empty() {
                let ext = Path::new(&item.path)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_lowercase())
                    .unwrap_or_default();
                if !exts.contains(&ext) {
                    continue;
                }
            }
            if filter.uncategorized_only && !item.tags.is_empty() {
                continue;
            }
            if !filter.tags.is_empty()
                && !filter
                    .tags
                    .iter()
                    .all(|req| item.tags.iter().any(|t| t == req))
            {
                continue;
            }
            if !query_lower.is_empty() {
                let hit = item.path.to_lowercase().contains(&query_lower)
                    || item.memo.to_lowercase().contains(&query_lower)
                    || item.url.to_lowercase().contains(&query_lower)
                    || item
                        .tags
                        .iter()
                        .any(|t| t.to_lowercase().contains(&query_lower));
                if !hit {
                    continue;
                }
            }
            if let Some((tr, tg, tb, max_dist)) = filter.color {
                let matches_color = item
                    .colors
                    .iter()
                    .any(|c| color_distance((c.r, c.g, c.b), (tr, tg, tb)) <= max_dist);
                if !matches_color {
                    continue;
                }
            }
            results.push(item);
        }

        Ok(results)
    }

    pub fn count_all(&self) -> rusqlite::Result<usize> {
        let cnt: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))?;
        Ok(cnt.max(0) as usize)
    }

    pub fn count_uncategorized(&self) -> rusqlite::Result<usize> {
        let cnt: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM items i WHERE NOT EXISTS (SELECT 1 FROM item_tags it WHERE it.item_id = i.id)",
            [],
            |r| r.get(0),
        )?;
        Ok(cnt.max(0) as usize)
    }

    fn load_tags_map(&self) -> rusqlite::Result<HashMap<i64, Vec<String>>> {
        let mut stmt = self.conn.prepare(
            "SELECT it.item_id, t.name FROM item_tags it JOIN tags t ON t.id = it.tag_id ORDER BY t.name ASC",
        )?;
        let mut map: HashMap<i64, Vec<String>> = HashMap::new();
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (id, tag) = row?;
            map.entry(id).or_default().push(tag);
        }
        Ok(map)
    }

    fn load_colors_map(&self) -> rusqlite::Result<HashMap<i64, Vec<ColorSwatch>>> {
        let mut stmt = self.conn.prepare(
            "SELECT item_id, r, g, b, ratio FROM item_colors ORDER BY item_id ASC, rank ASC",
        )?;
        let mut map: HashMap<i64, Vec<ColorSwatch>> = HashMap::new();
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                ColorSwatch {
                    r: r.get::<_, i64>(1)?.clamp(0, 255) as u8,
                    g: r.get::<_, i64>(2)?.clamp(0, 255) as u8,
                    b: r.get::<_, i64>(3)?.clamp(0, 255) as u8,
                    ratio: r.get::<_, f64>(4)? as f32,
                },
            ))
        })?;
        for row in rows {
            let (id, swatch) = row?;
            map.entry(id).or_default().push(swatch);
        }
        Ok(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colors::extract_dominant_colors;
    use crate::thumbs::ThumbnailCache;
    use image::{DynamicImage, Rgba, RgbaImage};

    #[test]
    fn upsert_annotations_relocate_and_query() {
        let mut db = IndexDb::open_in_memory().unwrap();
        let p1 = Path::new("/library/hero.png");
        let p2 = Path::new("/library/bg.jpg");

        let colors_red = vec![ColorSwatch {
            r: 220,
            g: 30,
            b: 30,
            ratio: 0.9,
        }];
        let colors_blue = vec![ColorSwatch {
            r: 20,
            g: 60,
            b: 230,
            ratio: 0.8,
        }];

        db.upsert_scanned_file(p1, 1024, 100, Some(1920), Some(1080), Some("png"), &colors_red)
            .unwrap();
        db.upsert_scanned_file(p2, 2048, 200, Some(800), Some(600), Some("jpg"), &colors_blue)
            .unwrap();

        db.set_rating(p1, 5).unwrap();
        db.set_memo(p1, "Character reference").unwrap();
        db.set_url(p1, "https://example.com/art").unwrap();
        db.add_tag(p1, "character").unwrap();
        db.add_tag(p1, "concept").unwrap();
        db.add_tag(p2, "background").unwrap();

        // Re-scanning keeps user annotations.
        db.upsert_scanned_file(p1, 1024, 100, Some(1920), Some(1080), Some("png"), &colors_red)
            .unwrap();
        let item = db.get_item(p1).unwrap().unwrap();
        assert_eq!(item.rating, 5);
        assert_eq!(item.memo, "Character reference");
        assert_eq!(item.tags, vec!["character", "concept"]);

        // Relocate preserves tags, rating, memo, and colors.
        let p1_moved = Path::new("/library/archive/hero_v2.png");
        assert!(db.relocate_path(p1, p1_moved).unwrap());
        assert!(db.get_item(p1).unwrap().is_none());
        let moved = db.get_item(p1_moved).unwrap().unwrap();
        assert_eq!(moved.rating, 5);
        assert_eq!(moved.tags, vec!["character", "concept"]);

        // Filter by color (near red).
        let red_hits = db
            .query(&SearchFilter {
                color: Some((230, 25, 25, 0.2)),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(red_hits.len(), 1);
        assert_eq!(red_hits[0].path, "/library/archive/hero_v2.png");

        // Filter by tag and min rating.
        let tag_hits = db
            .query(&SearchFilter {
                tags: vec!["character".into()],
                min_rating: Some(4),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(tag_hits.len(), 1);
    }

    #[test]
    fn dominant_colors_and_persistent_thumbnail_cache_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("sample.png");
        let mut img = RgbaImage::from_pixel(64, 64, Rgba([240, 40, 40, 255]));
        for y in 0..32 {
            for x in 0..64 {
                img.put_pixel(x, y, Rgba([30, 120, 230, 255]));
            }
        }
        DynamicImage::ImageRgba8(img).save(&src).unwrap();

        let cache = ThumbnailCache::new(dir.path().join("cache"));
        let (thumb, decoded) = cache.get_or_generate(&src, 12345, 500).unwrap();
        assert_eq!(thumb.meta.width, 64);
        assert_eq!(thumb.meta.height, 64);
        assert!(thumb.thumb_path.is_file());

        let swatches = extract_dominant_colors(&decoded.unwrap(), 4);
        assert!(swatches.len() >= 2);

        // Second lookup hits the on-disk cache without re-decoding.
        let (cached, none_img) = cache.get_or_generate(&src, 12345, 500).unwrap();
        assert!(none_img.is_none());
        assert_eq!(cached.thumb_path, thumb.thumb_path);
    }
}
