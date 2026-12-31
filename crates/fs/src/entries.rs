//! Copied from origiri `src/fs_entries.rs` (origiri-frameworks, the Qt crate; Cettila is archived and this copy is
//! Mumeum's own). Changes: `default_root` is gone (Mumeum knows its vault itself) and so are `icon_name` and the
//! freedesktop icon names (Mumeum draws its own icons); tests added.
//!
//! Directory listing and the file operations behind the explorer (rename, trash, move, copy, link).

use std::path::Path;

pub struct DirEntryInfo {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    /// Whether this entry is itself a symlink (its *own* file type, not the
    /// target's -- a symlink pointing at a directory still has this true).
    pub is_symlink: bool,
    /// True for a symlink whose target can't be resolved (dangling, or a
    /// permission/loop error following it). Always false for non-symlinks.
    pub is_broken_symlink: bool,
}

/// Returns the entries directly under `path`, dotfiles excluded, sorted
/// directories-first then by name. Returns an empty Vec (never panics) for a
/// directory that can't be read (e.g. permission denied).
pub fn list_dir(path: &str) -> Vec<DirEntryInfo> {
    let Ok(read_dir) = std::fs::read_dir(path) else {
        return Vec::new();
    };

    let mut entries: Vec<DirEntryInfo> = read_dir
        .filter_map(|entry| entry.ok())
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let file_type = entry.file_type().ok()?;
            let is_symlink = file_type.is_symlink();
            let entry_path = entry.path();
            // A symlink's own file_type() never reports is_dir() (it's the
            // link's type, not the target's), so navigability/icon must
            // come from following it explicitly via metadata() (unlike
            // symlink_metadata(), this follows the link). A dangling target
            // (or e.g. a permission error/symlink loop) is treated as a
            // broken link rather than a plain file.
            let (is_dir, is_broken_symlink) = if is_symlink {
                match std::fs::metadata(&entry_path) {
                    Ok(target_meta) => (target_meta.is_dir(), false),
                    Err(_) => (false, true),
                }
            } else {
                (file_type.is_dir(), false)
            };
            let path = entry_path.to_string_lossy().into_owned();
            Some(DirEntryInfo {
                name,
                path,
                is_dir,
                is_symlink,
                is_broken_symlink,
            })
        })
        .collect();

    entries.sort_by(|a, b| {
        (!a.is_dir, a.name.to_lowercase()).cmp(&(!b.is_dir, b.name.to_lowercase()))
    });
    entries
}

/// Like `list_dir`, but drops any non-directory entry whose extension
/// isn't in `extensions` when `Some` (directories always pass through
/// regardless, so hierarchy navigation still works) -- `None` means
/// unfiltered, identical to plain `list_dir`. Used by
/// cettila-view-explorer's `ExplorerGridModel`/`ExplorerTreeModel`, which
/// are configurable (via their `configure()` qinvokable) to act as either
/// the plain, unfiltered Explorer pane or a filtered file picker.
pub fn list_dir_filtered(path: &str, extensions: Option<&[String]>) -> Vec<DirEntryInfo> {
    let entries = list_dir(path);
    let Some(extensions) = extensions else {
        return entries;
    };
    entries
        .into_iter()
        .filter(|entry| entry.is_dir || matches_extension(&entry.name, extensions))
        .collect()
}

fn matches_extension(name: &str, extensions: &[String]) -> bool {
    let extension = name.rsplit('.').next().unwrap_or("").to_lowercase();
    extensions.contains(&extension)
}

/// Parses a comma-separated extension list (e.g. `"png,jpg,jpeg"`) into
/// the `Some(Vec<String>)` shape `list_dir_filtered` expects -- an empty
/// (or all-whitespace) string means "no filter" (`None`), matching
/// Explorer's own default unfiltered behavior when nothing is configured.
/// Each entry is trimmed and lowercased so callers don't need to normalize
/// case themselves.
pub fn parse_extension_filter(raw: &str) -> Option<Vec<String>> {
    let extensions: Vec<String> = raw
        .split(',')
        .map(|part| part.trim().to_lowercase())
        .filter(|part| !part.is_empty())
        .collect();
    if extensions.is_empty() {
        None
    } else {
        Some(extensions)
    }
}

/// Renames `path` to `new_name`, kept in the same parent directory --
/// unlike `move_entries_to`/`copy_entries_to` below (a different
/// directory, either silently skipped or auto-disambiguated on a name
/// collision, since those act on a whole batch where one bad entry
/// shouldn't block the rest), a rename acts on exactly one path the user
/// is actively waiting on, so a failure is reported back as an `Err`
/// message instead of being silently skipped. Returns the new full path
/// on success.
pub fn rename_entry(path: &str, new_name: &str) -> Result<String, String> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err("名前を入力してください".to_string());
    }
    if new_name.contains('/') {
        return Err("名前に \"/\" は使えません".to_string());
    }
    let source = Path::new(path);
    let Some(parent) = source.parent() else {
        return Err("名前を変更できません".to_string());
    };
    let destination = parent.join(new_name);
    if destination == source {
        // Renaming to the exact same name -- a no-op, not an error (the
        // caller's own RenameDialog.qml already skips calling this at all
        // when the typed name matches the original, but this stays
        // correct even if some other future caller doesn't do that
        // check).
        return Ok(destination.to_string_lossy().into_owned());
    }
    if destination.exists() {
        return Err("同じ名前の項目が既に存在します".to_string());
    }
    std::fs::rename(source, &destination)
        .map_err(|err| format!("名前を変更できませんでした: {err}"))?;
    Ok(destination.to_string_lossy().into_owned())
}

/// Moves a single entry to the OS trash/recycle bin (via the `trash`
/// crate on desktop) rather than permanently deleting it.
/// On mobile platforms (Android, iOS) where no system trash service exists,
/// safely falls back to deleting the file or directory directly.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn move_to_trash(path: &str) -> Result<(), String> {
    trash::delete(path).map_err(|err| format!("ゴミ箱に移動できませんでした: {err}"))
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn move_to_trash(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    let res = if p.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    };
    res.map_err(|err| format!("削除できませんでした: {err}"))
}

/// Batch form of `move_to_trash` above, for a multi-selection context-menu
/// action -- unlike `move_entries_to`/`copy_entries_to`/`link_entries_to`
/// (silent best-effort, built for drag-and-drop), this is a direct,
/// user-initiated batch delete, so it reports back every failure instead
/// of silently skipping it. Returns an empty string if every path
/// succeeded, otherwise a newline-joined `"<name>: <error>"` line per
/// failure (successes are not rolled back).
pub fn move_to_trash_many(paths: &[String]) -> String {
    let mut errors = Vec::new();
    for path in paths {
        if let Err(err) = move_to_trash(path) {
            let name = Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            errors.push(format!("{name}: {err}"));
        }
    }
    errors.join("\n")
}

/// Moves every entry in `paths` into `target_dir` via a plain rename,
/// returning how many actually moved. Used by cettila-view-explorer's
/// drag-and-drop (both internal drag-move and, incidentally, any drop
/// whose dragged paths happen to already be inside `root_boundary` -- see
/// the calling qinvokable's own doc comment for why this boundary check is
/// the actual safety net, not anything on the QML/mime-data side).
/// `root_boundary` is the caller's own configured boundary -- `None` means
/// unrestricted (the plain Explorer pane's own default: it has no vault
/// sandbox of its own to enforce here), `Some(root)` is whatever a
/// file-picker instance configured via `configure()` was narrowed to, if
/// anything.
///
/// Silently skips (does not error) any path that:
/// - isn't inside `root_boundary`, when one is set (defends against an
///   incidental external drag-in being treated as a move of a file that
///   was never inside the caller's own configured boundary to begin with)
/// - is already directly inside `target_dir` (no-op move)
/// - is `target_dir` itself, or an ancestor of it (moving a directory
///   into its own descendant)
/// - fails for any other reason (permission, cross-filesystem rename,
///   name collision at the destination, ...) -- best-effort only in this
///   first pass, no error reporting back to the caller yet.
pub fn move_entries_to(paths: &[String], target_dir: &str, root_boundary: Option<&str>) -> usize {
    let mut moved = 0;

    for path in paths {
        if let Some(root) = root_boundary
            && path != root
            && !path.starts_with(&format!("{root}/"))
        {
            continue;
        }
        let source = Path::new(path);
        let Some(parent) = source.parent() else {
            continue;
        };
        if parent.to_string_lossy() == target_dir {
            continue;
        }
        if path == target_dir || format!("{target_dir}/").starts_with(&format!("{path}/")) {
            continue;
        }
        let Some(name) = source.file_name() else {
            continue;
        };
        let destination = Path::new(target_dir).join(name);
        if destination.exists() {
            continue;
        }
        if std::fs::rename(source, &destination).is_ok() {
            moved += 1;
        }
    }

    moved
}

/// Returns whether `path` is `root_boundary` itself or somewhere below it
/// -- same boundary check `move_entries_to` inlines for each source path,
/// factored out here since `copy_entries_to`/`link_entries_to` only ever
/// need to apply it to `target_dir`. Always true when `root_boundary` is
/// `None` (unrestricted).
fn is_within(path: &str, root_boundary: Option<&str>) -> bool {
    match root_boundary {
        Some(root) => path == root || path.starts_with(&format!("{root}/")),
        None => true,
    }
}

/// `target_dir/name`, or `target_dir/name (2)`, `target_dir/name (3)`, ...
/// if that already exists -- unlike `move_entries_to`'s plain skip-on-
/// collision, `copy_entries_to`/`link_entries_to` must handle "copy this
/// right back into the folder it came from" (a legitimate duplicate-in-
/// place action), which always collides with the original by name.
fn unique_destination(target_dir: &str, name: &std::ffi::OsStr) -> std::path::PathBuf {
    let target_dir = Path::new(target_dir);
    let first = target_dir.join(name);
    if !first.exists() {
        return first;
    }
    let name = name.to_string_lossy();
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
        _ => (name.as_ref(), None),
    };
    for n in 2.. {
        let candidate_name = match ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = target_dir.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
}

fn copy_recursive(source: &Path, destination: &Path) -> std::io::Result<()> {
    if source.is_dir() {
        std::fs::create_dir(destination)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &destination.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(source, destination).map(|_| ())
    }
}

/// Copies every entry in `paths` into `target_dir` (recursively, for
/// directories), returning how many actually copied. Unlike
/// `move_entries_to`, `paths` themselves are **not** bounded to
/// `root_boundary` -- only `target_dir` is (drop targets are always a row
/// from this instance's own listing, already guaranteed inside its
/// boundary, but checked here too as defense-in-depth) -- so this is what
/// makes dragging a file in from outside the app (an OS file manager)
/// actually work: the source can be anywhere the user has read access to.
/// A name collision at the destination is resolved via
/// `unique_destination` rather than skipped, since duplicating an entry
/// back into the folder it came from is a legitimate use (unlike a move,
/// which has no sensible "duplicate" reading). Still skips a source that
/// doesn't exist, or copying a directory into itself/its own descendant.
pub fn copy_entries_to(paths: &[String], target_dir: &str, root_boundary: Option<&str>) -> usize {
    if !is_within(target_dir, root_boundary) {
        return 0;
    }
    let mut copied = 0;
    for path in paths {
        let source = Path::new(path);
        if !source.exists() {
            continue;
        }
        if path == target_dir || format!("{target_dir}/").starts_with(&format!("{path}/")) {
            continue;
        }
        let Some(name) = source.file_name() else {
            continue;
        };
        let destination = unique_destination(target_dir, name);
        if copy_recursive(source, &destination).is_ok() {
            copied += 1;
        }
    }
    copied
}

fn create_symlink(source: &Path, destination: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, destination)
    }
    #[cfg(windows)]
    {
        if source.is_dir() {
            std::os::windows::fs::symlink_dir(source, destination)
        } else {
            std::os::windows::fs::symlink_file(source, destination)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (source, destination);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "symlinks are not supported on this platform",
        ))
    }
}

/// Creates a symlink inside `target_dir` for every entry in `paths`,
/// pointing at that entry's own path, returning how many actually linked.
/// Same source-unrestricted/target-bounded/unique-name-on-collision shape
/// as `copy_entries_to` -- see its own doc comment.
pub fn link_entries_to(paths: &[String], target_dir: &str, root_boundary: Option<&str>) -> usize {
    if !is_within(target_dir, root_boundary) {
        return 0;
    }
    let mut linked = 0;
    for path in paths {
        let source = Path::new(path);
        if !source.exists() {
            continue;
        }
        let Some(name) = source.file_name() else {
            continue;
        };
        let destination = unique_destination(target_dir, name);
        if create_symlink(source, &destination).is_ok() {
            linked += 1;
        }
    }
    linked
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    fn names(entries: &[DirEntryInfo]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn listing_puts_directories_first_sorts_case_insensitively_and_hides_dotfiles() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir(r.join("zeta")).unwrap();
        fs::create_dir(r.join("Alpha")).unwrap();
        fs::create_dir(r.join(".git")).unwrap();
        fs::write(r.join("b.txt"), "").unwrap();
        fs::write(r.join("A.txt"), "").unwrap();
        fs::write(r.join(".env"), "").unwrap();
        let entries = list_dir(&s(r));
        assert_eq!(names(&entries), vec!["Alpha", "zeta", "A.txt", "b.txt"]);
        assert!(entries[0].is_dir && !entries[2].is_dir);
    }

    #[test]
    fn an_unreadable_directory_lists_as_empty() {
        assert!(list_dir("/definitely/not/here").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_report_their_targets_kind_and_a_dangling_one_is_broken() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir(r.join("real")).unwrap();
        std::os::unix::fs::symlink(r.join("real"), r.join("to-dir")).unwrap();
        std::os::unix::fs::symlink(r.join("nope"), r.join("dangling")).unwrap();
        let entries = list_dir(&s(r));
        let get = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        assert!(
            get("to-dir").is_symlink && get("to-dir").is_dir && !get("to-dir").is_broken_symlink
        );
        assert!(
            get("dangling").is_symlink
                && get("dangling").is_broken_symlink
                && !get("dangling").is_dir
        );
    }

    #[test]
    fn the_extension_filter_keeps_directories_and_matching_files() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir(r.join("d")).unwrap();
        fs::write(r.join("a.PNG"), "").unwrap();
        fs::write(r.join("b.txt"), "").unwrap();
        let filter = parse_extension_filter(" png, JPG ,,");
        assert_eq!(filter, Some(vec!["png".to_string(), "jpg".to_string()]));
        assert_eq!(
            names(&list_dir_filtered(&s(r), filter.as_deref())),
            vec!["d", "a.PNG"]
        );
        assert_eq!(parse_extension_filter("  , "), None);
    }

    #[test]
    fn rename_keeps_the_directory_and_reports_problems_as_errors() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::write(r.join("a.txt"), "x").unwrap();
        fs::write(r.join("taken.txt"), "y").unwrap();
        let new = rename_entry(&s(&r.join("a.txt")), "  b.txt ").unwrap();
        assert_eq!(new, s(&r.join("b.txt")));
        assert!(r.join("b.txt").exists() && !r.join("a.txt").exists());
        assert!(rename_entry(&s(&r.join("b.txt")), "taken.txt").is_err());
        assert!(rename_entry(&s(&r.join("b.txt")), "").is_err());
        assert!(rename_entry(&s(&r.join("b.txt")), "x/y").is_err());
        // Same name: a no-op, not an error.
        assert!(rename_entry(&s(&r.join("b.txt")), "b.txt").is_ok());
    }

    #[test]
    fn move_skips_no_ops_collisions_and_moving_a_directory_into_itself() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("a/inner")).unwrap();
        fs::create_dir(r.join("dest")).unwrap();
        fs::write(r.join("f.txt"), "1").unwrap();
        fs::write(r.join("dest/f.txt"), "2").unwrap();
        fs::write(r.join("g.txt"), "3").unwrap();
        let dest = s(&r.join("dest"));
        let moved = move_entries_to(
            &[
                s(&r.join("f.txt")),
                s(&r.join("g.txt")),
                s(&r.join("a")),
                s(&r.join("dest/f.txt")),
            ],
            &dest,
            None,
        );
        assert_eq!(
            moved, 2,
            "g.txt and the directory a; f.txt collides and dest/f.txt is already there"
        );
        assert!(
            r.join("dest/g.txt").exists()
                && r.join("dest/a/inner").exists()
                && r.join("f.txt").exists()
        );
        // Into its own descendant.
        assert_eq!(
            move_entries_to(&[s(&r.join("dest"))], &s(&r.join("dest/a")), None),
            0
        );
    }

    #[test]
    fn move_outside_the_boundary_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("vault/sub")).unwrap();
        fs::write(r.join("outside.txt"), "").unwrap();
        let moved = move_entries_to(
            &[s(&r.join("outside.txt"))],
            &s(&r.join("vault/sub")),
            Some(&s(&r.join("vault"))),
        );
        assert_eq!(moved, 0);
        assert!(r.join("outside.txt").exists());
    }

    #[test]
    fn copy_makes_unique_names_copies_directories_and_respects_the_target_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("d/nested")).unwrap();
        fs::write(r.join("d/nested/x.txt"), "x").unwrap();
        fs::write(r.join("a.txt"), "a").unwrap();
        let root = s(r);
        assert_eq!(copy_entries_to(&[s(&r.join("a.txt"))], &root, None), 1);
        assert_eq!(copy_entries_to(&[s(&r.join("a.txt"))], &root, None), 1);
        assert!(r.join("a (2).txt").exists() && r.join("a (3).txt").exists());
        assert_eq!(copy_entries_to(&[s(&r.join("d"))], &root, None), 1);
        assert_eq!(
            fs::read_to_string(r.join("d (2)/nested/x.txt")).unwrap(),
            "x"
        );
        // A directory into its own descendant, and a target outside the boundary.
        assert_eq!(
            copy_entries_to(&[s(&r.join("d"))], &s(&r.join("d/nested")), None),
            0
        );
        assert_eq!(
            copy_entries_to(&[s(&r.join("a.txt"))], &root, Some(&s(&r.join("d")))),
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn link_creates_symlinks_with_unique_names() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::write(r.join("a.txt"), "a").unwrap();
        fs::create_dir(r.join("links")).unwrap();
        let links = s(&r.join("links"));
        assert_eq!(link_entries_to(&[s(&r.join("a.txt"))], &links, None), 1);
        assert_eq!(link_entries_to(&[s(&r.join("a.txt"))], &links, None), 1);
        assert!(
            fs::symlink_metadata(r.join("links/a.txt"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(r.join("links/a (2).txt").exists());
    }
}
