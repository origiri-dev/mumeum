//! The bookmarks sidebar's entries: the user's folders (home, Documents, ...), the places their desktop lists
//! (`user-places.xbel`), and the bookmarks added in Mumeum (kept in the vault's settings file).
//!
//! Derived from Cettila `features/catalogs/explorer` (`xbel.rs` and `BookmarksModel`, commit 21263ed); Cettila is
//! archived, this copy is Mumeum's own. Changes: plain data instead of a Qt list model, and the sidebar's rows
//! are built here so they can be tested.

use std::path::Path;

use origiri_config::settings::{self, BookmarkEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// Home and the standard user folders.
    Storage,
    /// The desktop's own bookmarks (GTK/Nautilus `user-places.xbel`); read-only.
    Places,
    /// Added in Mumeum.
    Bookmark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    pub path: String,
    pub group: Group,
}

impl Place {
    pub fn can_remove(&self) -> bool {
        self.group == Group::Bookmark
    }
}

/// Home, Desktop, Documents, Downloads, Pictures, Videos, Music (whichever this system defines).
pub fn storage_places() -> Vec<Place> {
    let Some(dirs) = directories::UserDirs::new() else {
        return Vec::new();
    };
    let mut places = vec![Place {
        name: "ホーム".into(),
        path: dirs.home_dir().to_string_lossy().into_owned(),
        group: Group::Storage,
    }];
    let named: [(&str, Option<&Path>); 6] = [
        ("デスクトップ", dirs.desktop_dir()),
        ("ドキュメント", dirs.document_dir()),
        ("ダウンロード", dirs.download_dir()),
        ("ピクチャ", dirs.picture_dir()),
        ("ビデオ", dirs.video_dir()),
        ("ミュージック", dirs.audio_dir()),
    ];
    for (name, dir) in named {
        if let Some(dir) = dir {
            places.push(Place {
                name: name.into(),
                path: dir.to_string_lossy().into_owned(),
                group: Group::Storage,
            });
        }
    }
    places
}

/// The desktop's bookmarks. Linux only (other platforms have no such file).
pub fn desktop_places() -> Vec<Place> {
    #[cfg(target_os = "linux")]
    {
        let Some(dirs) = directories::BaseDirs::new() else {
            return Vec::new();
        };
        let Ok(content) = std::fs::read_to_string(dirs.data_dir().join("user-places.xbel")) else {
            return Vec::new();
        };
        parse_xbel(&content)
            .into_iter()
            .map(|(name, path)| Place {
                name,
                path,
                group: Group::Places,
            })
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

/// Every `<bookmark href="file://…"><title>…</title></bookmark>`. Entries that are not local folders (`trash:///`,
/// `network:`, …) are skipped, and so is one whose path is not UTF-8.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_xbel(content: &str) -> Vec<(String, String)> {
    let Ok(doc) = roxmltree::Document::parse(content) else {
        return Vec::new();
    };
    doc.descendants()
        .filter(|n| n.has_tag_name("bookmark"))
        .filter_map(|n| {
            let path = percent_decode(n.attribute("href")?.strip_prefix("file://")?)?;
            let title = n
                .children()
                .find(|c| c.has_tag_name("title"))
                .and_then(|c| c.text())
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    path.rsplit('/')
                        .find(|p| !p.is_empty())
                        .unwrap_or(&path)
                        .to_string()
                });
            Some((title, path))
        })
        .collect()
}

/// Byte-level percent-decoding (GTK encodes the path's bytes; decoding bytes rather than slicing the string
/// avoids cutting a UTF-8 character in half on bad input).
fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// The vault's bookmarks.
pub fn bookmarks(vault_root: &Path) -> Vec<Place> {
    settings::load_bookmarks(vault_root)
        .into_iter()
        .map(|b| Place {
            name: b.name,
            path: b.path,
            group: Group::Bookmark,
        })
        .collect()
}

/// Every place, in the order the sidebar shows them.
pub fn all(vault_root: &Path) -> Vec<Place> {
    let mut places = storage_places();
    places.extend(desktop_places());
    places.extend(bookmarks(vault_root));
    places
}

/// Adds a bookmark for `path` (named after the folder when `name` is empty). A path that is already bookmarked is
/// not added twice.
pub fn add_bookmark(vault_root: &Path, name: &str, path: &str) -> std::io::Result<()> {
    let mut list = settings::load_bookmarks(vault_root);
    if list.iter().any(|b| b.path == path) {
        return Ok(());
    }
    let name = if name.trim().is_empty() {
        Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string())
    } else {
        name.trim().to_string()
    };
    list.push(BookmarkEntry {
        name,
        path: path.to_string(),
    });
    settings::save_bookmarks(vault_root, &list)
}

pub fn remove_bookmark(vault_root: &Path, path: &str) -> std::io::Result<()> {
    let mut list = settings::load_bookmarks(vault_root);
    list.retain(|b| b.path != path);
    settings::save_bookmarks(vault_root, &list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xbel_keeps_local_folders_decodes_paths_and_falls_back_to_the_folder_name() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xbel version="1.0">
  <bookmark href="file:///home/user/My%20Notes"><title>Notes</title></bookmark>
  <bookmark href="file:///home/user/NoTitle"></bookmark>
  <bookmark href="file:///home/user/%E3%83%9E%E3%82%A4"><title>日本語</title></bookmark>
  <bookmark href="trash:///"><title>Trash</title></bookmark>
</xbel>"#;
        assert_eq!(
            parse_xbel(xml),
            vec![
                ("Notes".to_string(), "/home/user/My Notes".to_string()),
                ("NoTitle".to_string(), "/home/user/NoTitle".to_string()),
                ("日本語".to_string(), "/home/user/マイ".to_string()),
            ]
        );
    }

    #[test]
    fn broken_xbel_and_bad_escapes_give_nothing_or_are_left_as_they_are() {
        assert!(parse_xbel("<not xml").is_empty());
        assert_eq!(percent_decode("a%zzb").as_deref(), Some("a%zzb"));
        assert_eq!(percent_decode("%FF"), None, "not UTF-8");
    }

    #[test]
    fn home_comes_first_among_the_storage_places() {
        if let Some(first) = storage_places().first() {
            assert_eq!(first.name, "ホーム");
            assert!(!first.can_remove());
        }
    }

    #[test]
    fn bookmarks_are_added_once_named_after_the_folder_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let v = dir.path();
        add_bookmark(v, "", "/data/photos").unwrap();
        add_bookmark(v, "  Work ", "/data/work").unwrap();
        add_bookmark(v, "again", "/data/photos").unwrap();
        let list = bookmarks(v);
        let shape: Vec<_> = list
            .iter()
            .map(|p| (p.name.as_str(), p.path.as_str()))
            .collect();
        assert_eq!(
            shape,
            vec![("photos", "/data/photos"), ("Work", "/data/work")]
        );
        assert!(
            list.iter()
                .all(|p| p.group == Group::Bookmark && p.can_remove())
        );
        remove_bookmark(v, "/data/photos").unwrap();
        assert_eq!(bookmarks(v).len(), 1);
        remove_bookmark(v, "/nope").unwrap();
        assert_eq!(bookmarks(v).len(), 1);
    }

    #[test]
    fn all_lists_storage_then_desktop_then_bookmarks() {
        let dir = tempfile::tempdir().unwrap();
        add_bookmark(dir.path(), "B", "/b").unwrap();
        let places = all(dir.path());
        assert_eq!(
            places.last().map(|p| (p.name.as_str(), p.group)),
            Some(("B", Group::Bookmark))
        );
        let groups: Vec<_> = places.iter().map(|p| p.group).collect();
        let first_bookmark = groups.iter().position(|g| *g == Group::Bookmark).unwrap();
        assert!(
            groups[..first_bookmark]
                .iter()
                .all(|g| *g != Group::Bookmark)
        );
    }
}
