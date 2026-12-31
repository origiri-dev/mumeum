//! The tree mode's rows: a flat list of the visible entries, with the children of expanded directories spliced in
//! after their parent. Derived from Cettila `features/catalogs/explorer/src/cxxqt_object.rs` (`TreeRow`,
//! `subtree_end`, `toggle_expanded`; commit 21263ed); Cettila is archived, this copy is Mumeum's own.
//! Differences: the model does not list directories itself (the caller passes the entries in), so it has no
//! threads and is plain data.

use mumeum_fs::entries::DirEntryInfo;

pub struct TreeRow {
    pub entry: DirEntryInfo,
    pub depth: i32,
    pub expanded: bool,
}

#[derive(Default)]
pub struct Tree {
    pub rows: Vec<TreeRow>,
}

impl Tree {
    /// Replaces every row with the children of the root directory (nothing expanded).
    pub fn set_root(&mut self, entries: Vec<DirEntryInfo>) {
        self.rows = entries
            .into_iter()
            .map(|entry| TreeRow {
                entry,
                depth: 0,
                expanded: false,
            })
            .collect();
    }

    pub fn paths(&self) -> Vec<String> {
        self.rows.iter().map(|r| r.entry.path.clone()).collect()
    }

    pub fn position(&self, path: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.entry.path == path)
    }

    /// Every directory currently expanded (each needs to be watched).
    pub fn expanded_dirs(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|r| r.expanded)
            .map(|r| r.entry.path.clone())
            .collect()
    }

    /// One past the last row of `index`'s subtree (the rows after it that are deeper).
    fn subtree_end(&self, index: usize) -> usize {
        let depth = self.rows[index].depth;
        self.rows[index + 1..]
            .iter()
            .position(|r| r.depth <= depth)
            .map(|offset| index + 1 + offset)
            .unwrap_or(self.rows.len())
    }

    /// Expands or collapses the directory at `index`. `list` lists a directory's children (called only when
    /// expanding). Returns false if the row is not a directory.
    pub fn toggle(&mut self, index: usize, list: impl FnOnce(&str) -> Vec<DirEntryInfo>) -> bool {
        let Some(row) = self.rows.get(index) else {
            return false;
        };
        if !row.entry.is_dir {
            return false;
        }
        if row.expanded {
            let end = self.subtree_end(index);
            self.rows.drain(index + 1..end);
            self.rows[index].expanded = false;
        } else {
            let depth = row.depth;
            let children = list(&row.entry.path);
            self.rows[index].expanded = true;
            self.insert_children(index, depth, children);
        }
        true
    }

    fn insert_children(&mut self, index: usize, depth: i32, children: Vec<DirEntryInfo>) {
        for (offset, entry) in children.into_iter().enumerate() {
            self.rows.insert(
                index + 1 + offset,
                TreeRow {
                    entry,
                    depth: depth + 1,
                    expanded: false,
                },
            );
        }
    }

    /// Re-lists the expanded directory `path` after a filesystem change, keeping the expanded state of the
    /// subdirectories that are still there. Returns false if `path` is not an expanded directory in the tree.
    pub fn refresh_dir(
        &mut self,
        path: &str,
        entries: Vec<DirEntryInfo>,
        list: &dyn Fn(&str) -> Vec<DirEntryInfo>,
    ) -> bool {
        let Some(index) = self.position(path) else {
            return false;
        };
        if !self.rows[index].expanded {
            return false;
        }
        let depth = self.rows[index].depth;
        let previously_expanded: Vec<String> = {
            let end = self.subtree_end(index);
            self.rows[index + 1..end]
                .iter()
                .filter(|r| r.expanded)
                .map(|r| r.entry.path.clone())
                .collect()
        };
        let end = self.subtree_end(index);
        self.rows.drain(index + 1..end);
        self.insert_children(index, depth, entries);
        // Re-expand what was open and still exists, deepest last so positions stay valid.
        for dir in previously_expanded {
            if let Some(i) = self.position(&dir)
                && self.rows[i].entry.is_dir
                && !self.rows[i].expanded
            {
                let d = self.rows[i].depth;
                let children = list(&dir);
                self.rows[i].expanded = true;
                self.insert_children(i, d, children);
            }
        }
        true
    }

    /// Drops rows that are no longer under an expanded ancestor after `path` was removed/renamed etc. Returns
    /// the directories whose watchers can be dropped.
    pub fn collapse_missing(&mut self, exists: impl Fn(&str) -> bool) -> Vec<String> {
        let mut dropped = Vec::new();
        let mut i = 0;
        while i < self.rows.len() {
            if self.rows[i].depth > 0 && !exists(&self.rows[i].entry.path) {
                let end = self.subtree_end(i);
                dropped.extend(
                    self.rows
                        .drain(i..end)
                        .filter(|r| r.expanded)
                        .map(|r| r.entry.path),
                );
            } else {
                i += 1;
            }
        }
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, is_dir: bool) -> DirEntryInfo {
        DirEntryInfo {
            name: path.rsplit('/').next().unwrap().to_string(),
            path: path.to_string(),
            is_dir,
            is_symlink: false,
            is_broken_symlink: false,
        }
    }

    fn listing(dir: &str) -> Vec<DirEntryInfo> {
        match dir {
            "/r/a" => vec![entry("/r/a/x", true), entry("/r/a/f.txt", false)],
            "/r/a/x" => vec![entry("/r/a/x/deep.txt", false)],
            _ => Vec::new(),
        }
    }

    fn tree() -> Tree {
        let mut t = Tree::default();
        t.set_root(vec![entry("/r/a", true), entry("/r/b.txt", false)]);
        t
    }

    fn shape(t: &Tree) -> Vec<(String, i32, bool)> {
        t.rows
            .iter()
            .map(|r| (r.entry.path.clone(), r.depth, r.expanded))
            .collect()
    }

    #[test]
    fn expanding_splices_the_children_in_after_the_parent_and_collapsing_removes_the_whole_subtree()
    {
        let mut t = tree();
        assert!(t.toggle(0, listing));
        assert_eq!(t.paths(), vec!["/r/a", "/r/a/x", "/r/a/f.txt", "/r/b.txt"]);
        assert_eq!(t.rows[1].depth, 1);
        assert!(t.toggle(1, listing));
        assert_eq!(
            t.paths(),
            vec![
                "/r/a",
                "/r/a/x",
                "/r/a/x/deep.txt",
                "/r/a/f.txt",
                "/r/b.txt"
            ]
        );
        assert_eq!(t.expanded_dirs(), vec!["/r/a", "/r/a/x"]);
        // Collapsing the top one drops the nested expansion too.
        assert!(t.toggle(0, listing));
        assert_eq!(t.paths(), vec!["/r/a", "/r/b.txt"]);
        assert!(t.expanded_dirs().is_empty());
    }

    #[test]
    fn a_file_row_does_not_toggle() {
        let mut t = tree();
        assert!(!t.toggle(1, listing));
        assert!(!t.toggle(9, listing));
    }

    #[test]
    fn refreshing_an_expanded_directory_keeps_open_subdirectories_open() {
        let mut t = tree();
        t.toggle(0, listing);
        t.toggle(1, listing);
        // A new file appeared in /r/a.
        let mut fresh = listing("/r/a");
        fresh.push(entry("/r/a/new.txt", false));
        assert!(t.refresh_dir("/r/a", fresh, &listing));
        assert_eq!(
            shape(&t),
            vec![
                ("/r/a".into(), 0, true),
                ("/r/a/x".into(), 1, true),
                ("/r/a/x/deep.txt".into(), 2, false),
                ("/r/a/f.txt".into(), 1, false),
                ("/r/a/new.txt".into(), 1, false),
                ("/r/b.txt".into(), 0, false),
            ]
        );
        assert!(!t.refresh_dir("/r/b.txt", Vec::new(), &listing));
    }

    #[test]
    fn a_subdirectory_that_vanished_is_not_reopened() {
        let mut t = tree();
        t.toggle(0, listing);
        t.toggle(1, listing);
        let only_file = vec![entry("/r/a/f.txt", false)];
        assert!(t.refresh_dir("/r/a", only_file, &listing));
        assert_eq!(t.paths(), vec!["/r/a", "/r/a/f.txt", "/r/b.txt"]);
    }

    #[test]
    fn collapse_missing_removes_vanished_rows_with_their_subtrees_and_reports_watchers_to_drop() {
        let mut t = tree();
        t.toggle(0, listing);
        t.toggle(1, listing);
        let dropped = t.collapse_missing(|p| !p.starts_with("/r/a/x"));
        assert_eq!(t.paths(), vec!["/r/a", "/r/a/f.txt", "/r/b.txt"]);
        assert_eq!(dropped, vec!["/r/a/x"]);
    }
}
