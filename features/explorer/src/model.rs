//! The explorer's state: the directory being shown, its entries in grid or tree mode, the selection, history and
//! the file operations. No UI, no threads; the app binds it (`apps/desktop/src/explorer.rs`).
//!
//! Derived from Cettila `features/catalogs/explorer` (commit 21263ed; Cettila is archived, this is Mumeum's own).
//! In Cettila the tree and the grid were two separate models with their own current directory and selection;
//! here there is one state, so switching mode keeps the directory and the selection.

use std::collections::HashSet;

use mumeum_fs::entries::{self, DirEntryInfo};

use crate::nav::{self, Crumb, NavHistory};
use crate::tree::Tree;
use mumeum_selection::{self as selection, Selection};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Grid,
    Tree,
}

/// What activating (double-clicking) a row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activation {
    /// A directory was entered (grid) or expanded/collapsed (tree).
    Changed,
    /// A file: the caller opens it (in the editor, or externally).
    OpenFile(String),
    Nothing,
}

/// A keyboard move of the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

pub struct Explorer {
    /// The row the keyboard acts from: the last one clicked or moved to.
    cursor: Option<String>,
    boundary: Option<String>,
    current: String,
    mode: Mode,
    entries: Vec<DirEntryInfo>,
    tree: Tree,
    selection: Selection,
    history: NavHistory,
}

impl Explorer {
    /// Shows `root` and cannot leave it. `""` or `"/"` means unrestricted.
    pub fn new(root: &str) -> Self {
        let boundary = nav::boundary_from_root(root);
        let current = if root.is_empty() {
            "/".to_string()
        } else {
            root.to_string()
        };
        let mut e = Self {
            cursor: None,
            boundary,
            history: NavHistory::new(current.clone()),
            current,
            mode: Mode::Grid,
            entries: Vec::new(),
            tree: Tree::default(),
            selection: Selection::default(),
        };
        e.reload();
        e
    }

    /// Starts in `start` and can go anywhere (Cettila's plain explorer pane was unrestricted too: the vault is
    /// where it opens, not a wall).
    pub fn unrestricted(start: &str) -> Self {
        let mut e = Self::new("/");
        e.enter(start.to_string());
        e.history = NavHistory::new(start.to_string());
        e
    }

    pub fn current(&self) -> &str {
        &self.current
    }

    pub fn boundary(&self) -> Option<&str> {
        self.boundary.as_deref()
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    pub fn entries(&self) -> &[DirEntryInfo] {
        &self.entries
    }

    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn breadcrumbs(&self) -> Vec<Crumb> {
        nav::breadcrumbs(&self.current, self.boundary.as_deref())
    }

    pub fn can_go_up(&self) -> bool {
        nav::can_go_up_from(&self.current, self.boundary.as_deref())
    }

    pub fn can_go_back(&self) -> bool {
        self.history.can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.history.can_go_forward()
    }

    /// The rows in the order they are drawn, for the current mode.
    pub fn visible_paths(&self) -> Vec<String> {
        match self.mode {
            Mode::Grid => self.entries.iter().map(|e| e.path.clone()).collect(),
            Mode::Tree => self.tree.paths(),
        }
    }

    /// Whether the visible row `index` is a directory.
    pub fn is_dir_at(&self, index: usize) -> bool {
        match self.mode {
            Mode::Grid => self.entries.get(index).is_some_and(|e| e.is_dir),
            Mode::Tree => self.tree.rows.get(index).is_some_and(|r| r.entry.is_dir),
        }
    }

    fn path_at(&self, index: usize) -> Option<String> {
        self.visible_paths().into_iter().nth(index)
    }

    // ---- navigation ----

    fn within_boundary(&self, path: &str) -> bool {
        match &self.boundary {
            Some(root) => path == root || path.starts_with(&format!("{root}/")),
            None => true,
        }
    }

    /// Enters `path` if it is a directory inside the boundary. Returns whether it did.
    pub fn navigate_to(&mut self, path: &str) -> bool {
        if !self.within_boundary(path) || !std::path::Path::new(path).is_dir() {
            return false;
        }
        self.enter(path.to_string());
        self.history.push(self.current.clone());
        true
    }

    fn enter(&mut self, path: String) {
        self.current = path;
        self.selection.clear();
        self.cursor = None;
        self.tree = Tree::default();
        self.reload();
    }

    pub fn go_up(&mut self) -> bool {
        if !self.can_go_up() {
            return false;
        }
        match nav::parent_of(&self.current) {
            Some(parent) => self.navigate_to(&parent),
            None => false,
        }
    }

    pub fn go_back(&mut self) -> bool {
        match self.history.go_back() {
            Some(path) => {
                self.enter(path);
                true
            }
            None => false,
        }
    }

    pub fn go_forward(&mut self) -> bool {
        match self.history.go_forward() {
            Some(path) => {
                self.enter(path);
                true
            }
            None => false,
        }
    }

    /// Re-lists the current directory (and the expanded tree directories), keeping what is still selected.
    pub fn refresh(&mut self) {
        self.reload();
        let alive: HashSet<String> = self.all_known_paths();
        self.selection.retain(|p| alive.contains(p));
    }

    fn all_known_paths(&self) -> HashSet<String> {
        self.entries
            .iter()
            .map(|e| e.path.clone())
            .chain(self.tree.paths())
            .collect()
    }

    fn reload(&mut self) {
        self.entries = entries::list_dir(&self.current);
        let expanded = self.tree.expanded_dirs();
        self.tree.set_root(entries::list_dir(&self.current));
        for dir in expanded {
            if let Some(i) = self.tree.position(&dir) {
                self.tree.toggle(i, entries::list_dir);
            }
        }
    }

    /// A watched directory changed on disk. Returns the directories whose watchers can now be dropped.
    pub fn directory_changed(&mut self, dir: &str) -> Vec<String> {
        let mut unwatch = Vec::new();
        if dir == self.current {
            let before: HashSet<String> = self.tree.expanded_dirs().into_iter().collect();
            self.reload();
            let after: HashSet<String> = self.tree.expanded_dirs().into_iter().collect();
            unwatch.extend(before.difference(&after).cloned());
        } else if self
            .tree
            .refresh_dir(dir, entries::list_dir(dir), &entries::list_dir)
        {
            unwatch.extend(
                self.tree
                    .collapse_missing(|p| std::path::Path::new(p).exists()),
            );
        }
        let alive = self.all_known_paths();
        self.selection.retain(|p| alive.contains(p));
        unwatch
    }

    /// Every directory that should be watched: the current one and each expanded tree directory.
    pub fn watched_dirs(&self) -> Vec<String> {
        let mut dirs = vec![self.current.clone()];
        dirs.extend(self.tree.expanded_dirs());
        dirs
    }

    // ---- selection ----

    /// A click on visible row `index`: plain selects only it, Ctrl toggles it, Shift ranges from the anchor
    /// (with Ctrl as well, the range is added to the selection).
    pub fn click(&mut self, index: usize, ctrl: bool, shift: bool) {
        let Some(path) = self.path_at(index) else {
            return;
        };
        self.cursor = Some(path.clone());
        if shift {
            let order = self.visible_paths();
            self.selection.select_range(&order, &path, ctrl);
        } else if ctrl {
            self.selection.toggle(&path);
        } else {
            self.selection.select_only(&path);
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// The visible row the keyboard acts from (the cursor, else the first selected row).
    pub fn cursor_index(&self) -> Option<usize> {
        let order = self.visible_paths();
        self.cursor
            .as_deref()
            .and_then(|c| order.iter().position(|p| p == c))
            .or_else(|| order.iter().position(|p| self.selection.is_selected(p)))
    }

    /// Moves the cursor (arrow keys, Home, End) and selects the row it lands on; with `extend` (Shift) the
    /// selection grows from the anchor to it instead. `columns` is the grid's current column count. In the tree,
    /// Right expands a collapsed directory (else steps down) and Left collapses an expanded one (else goes to
    /// the parent row). Nothing selected yet: the first key lands on the first row.
    pub fn move_cursor(&mut self, mv: Move, columns: usize, extend: bool) {
        let order = self.visible_paths();
        if order.is_empty() {
            return;
        }
        let last = order.len() - 1;
        let Some(from) = self.cursor_index() else {
            self.land(0, extend);
            return;
        };
        let columns = columns.max(1);
        let target = match (self.mode, mv) {
            (_, Move::Home) => 0,
            (_, Move::End) => last,
            (Mode::Grid, Move::Left) => from.saturating_sub(1),
            (Mode::Grid, Move::Right) => (from + 1).min(last),
            (Mode::Grid, Move::Up) => {
                if from >= columns {
                    from - columns
                } else {
                    from
                }
            }
            (Mode::Grid, Move::Down) => {
                if from + columns <= last {
                    from + columns
                } else {
                    from
                }
            }
            (Mode::Tree, Move::Up) => from.saturating_sub(1),
            (Mode::Tree, Move::Down) => (from + 1).min(last),
            (Mode::Tree, Move::Right) => {
                let row = &self.tree.rows[from];
                if row.entry.is_dir && !row.expanded {
                    self.tree.toggle(from, entries::list_dir);
                    from
                } else {
                    (from + 1).min(last)
                }
            }
            (Mode::Tree, Move::Left) => {
                let row = &self.tree.rows[from];
                if row.entry.is_dir && row.expanded {
                    self.tree.toggle(from, entries::list_dir);
                    from
                } else {
                    let depth = row.depth;
                    (0..from)
                        .rev()
                        .find(|&i| self.tree.rows[i].depth < depth)
                        .unwrap_or(from)
                }
            }
        };
        self.land(target, extend);
    }

    fn land(&mut self, index: usize, extend: bool) {
        // The anchor stays where it was for a Shift move: `click` with shift ranges from it.
        self.click(index, false, extend);
    }

    pub fn select_all(&mut self) {
        for path in self.visible_paths() {
            self.selection.toggle_on(&path);
        }
    }

    pub fn begin_marquee(&mut self) {
        self.selection.begin_marquee();
    }

    /// Rubber-band selection in the grid (`x`/`y` in the grid's content coordinates).
    #[allow(clippy::too_many_arguments)]
    pub fn select_in_grid_rect(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        columns: i32,
        cell_w: f64,
        cell_h: f64,
        additive: bool,
    ) {
        let hits =
            selection::select_grid_in_rect(x, y, w, h, columns, cell_w, cell_h, self.entries.len());
        let paths: HashSet<String> = hits
            .into_iter()
            .map(|i| self.entries[i].path.clone())
            .collect();
        self.apply_marquee(paths, additive);
    }

    /// Rubber-band selection in the tree (rows of equal height).
    pub fn select_in_tree_span(&mut self, y: f64, h: f64, row_h: f64, additive: bool) {
        let rows = self.tree.paths();
        let hits = selection::select_rows_in_span(y, h, row_h, rows.len());
        let paths: HashSet<String> = hits.into_iter().map(|i| rows[i].clone()).collect();
        self.apply_marquee(paths, additive);
    }

    fn apply_marquee(&mut self, paths: HashSet<String>, additive: bool) {
        if additive {
            self.selection.union_with_marquee_base(paths);
        } else {
            self.selection.replace_with(paths);
        }
    }

    // ---- actions ----

    /// Double-click / Enter on visible row `index`.
    pub fn activate(&mut self, index: usize) -> Activation {
        let Some(path) = self.path_at(index) else {
            return Activation::Nothing;
        };
        if !self.is_dir_at(index) {
            return Activation::OpenFile(path);
        }
        match self.mode {
            Mode::Grid => {
                if self.navigate_to(&path) {
                    Activation::Changed
                } else {
                    Activation::Nothing
                }
            }
            Mode::Tree => {
                self.tree.toggle(index, entries::list_dir);
                Activation::Changed
            }
        }
    }

    /// Expands or collapses the tree row `index` (the disclosure arrow).
    pub fn toggle_expanded(&mut self, index: usize) -> bool {
        self.tree.toggle(index, entries::list_dir)
    }

    /// What a context-menu action on `clicked` applies to.
    pub fn targets(&self, clicked: &str) -> Vec<String> {
        self.selection.resolve_targets(clicked)
    }

    pub fn rename(&mut self, path: &str, new_name: &str) -> Result<String, String> {
        let new_path = entries::rename_entry(path, new_name)?;
        self.selection.clear();
        self.refresh();
        Ok(new_path)
    }

    /// Moves the paths to the OS trash. Returns one line per failure (empty when all worked).
    pub fn trash(&mut self, paths: &[String]) -> String {
        let errors = entries::move_to_trash_many(paths);
        self.selection.clear();
        self.refresh();
        errors
    }

    /// Moves entries into `target_dir` (drag-and-drop within the explorer). Returns how many moved.
    pub fn move_to(&mut self, paths: &[String], target_dir: &str) -> usize {
        let moved = entries::move_entries_to(paths, target_dir, self.boundary.as_deref());
        self.selection.clear();
        self.refresh();
        moved
    }

    pub fn copy_to(&mut self, paths: &[String], target_dir: &str) -> usize {
        let copied = entries::copy_entries_to(paths, target_dir, self.boundary.as_deref());
        self.refresh();
        copied
    }

    pub fn link_to(&mut self, paths: &[String], target_dir: &str) -> usize {
        let linked = entries::link_entries_to(paths, target_dir, self.boundary.as_deref());
        self.refresh();
        linked
    }
}

/// Whether a file name is an image the grid shows a thumbnail for.
pub fn is_image_name(name: &str) -> bool {
    const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "svg", "webp"];
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && IMAGE_EXTENSIONS.contains(&ext.to_lowercase().as_str())
    })
}

/// Opens `path` with the desktop's default application (`xdg-open`). Best effort: `spawn` only says whether the
/// process started, not whether it managed to open the file. Returns an error message, or "" on success.
pub fn open_externally(path: &str) -> String {
    match std::process::Command::new("xdg-open").arg(path).spawn() {
        Ok(_) => String::new(),
        Err(err) => format!("外部アプリで開けませんでした: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn s(p: &std::path::Path) -> String {
        p.to_string_lossy().into_owned()
    }

    /// vault/{a/{inner/{deep.txt}, f.txt}, b/, c.txt, d.txt}
    fn vault() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("a/inner")).unwrap();
        fs::create_dir(r.join("b")).unwrap();
        fs::write(r.join("a/f.txt"), "f").unwrap();
        fs::write(r.join("a/inner/deep.txt"), "d").unwrap();
        fs::write(r.join("c.txt"), "c").unwrap();
        fs::write(r.join("d.txt"), "d").unwrap();
        dir
    }

    fn names(e: &Explorer) -> Vec<String> {
        e.visible_paths()
            .iter()
            .map(|p| p.rsplit('/').next().unwrap().to_string())
            .collect()
    }

    #[test]
    fn image_names_are_recognised_by_extension_case_insensitively() {
        assert!(is_image_name("a.PNG") && is_image_name("photo.jpeg") && is_image_name("x.y.webp"));
        assert!(!is_image_name("notes.txt") && !is_image_name("png") && !is_image_name(".png"));
    }

    #[test]
    fn it_lists_the_root_directories_first() {
        let v = vault();
        let e = Explorer::new(&s(v.path()));
        assert_eq!(names(&e), vec!["a", "b", "c.txt", "d.txt"]);
        assert!(e.is_dir_at(0) && !e.is_dir_at(2));
        assert!(!e.can_go_up(), "the root is the boundary");
    }

    #[test]
    fn navigation_goes_in_up_back_and_forward_but_never_out_of_the_boundary() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        assert!(e.navigate_to(&s(&r.join("a"))));
        assert_eq!(names(&e), vec!["inner", "f.txt"]);
        assert!(e.can_go_up() && e.can_go_back());
        assert!(e.go_up());
        assert_eq!(e.current(), s(r));
        assert!(!e.go_up());
        assert!(e.go_back());
        assert_eq!(e.current(), s(&r.join("a")));
        assert!(e.go_forward());
        assert!(!e.navigate_to("/tmp"), "outside the boundary");
        assert!(
            !e.navigate_to(&s(&r.join("c.txt"))),
            "a file is not a directory"
        );
        let crumbs: Vec<_> = {
            e.go_back();
            e.navigate_to(&s(&r.join("a/inner")));
            e.breadcrumbs().into_iter().map(|c| c.label).collect()
        };
        assert_eq!(crumbs.len(), 3);
    }

    #[test]
    fn a_new_directory_starts_with_no_selection() {
        let v = vault();
        let mut e = Explorer::new(&s(v.path()));
        e.click(2, false, false);
        assert_eq!(e.selection().len(), 1);
        e.navigate_to(&s(&v.path().join("a")));
        assert!(e.selection().is_empty());
    }

    #[test]
    fn clicks_select_toggle_and_range_over_the_visible_order() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        e.click(1, false, false);
        e.click(3, false, true);
        assert_eq!(
            e.selection().paths(),
            vec![s(&r.join("b")), s(&r.join("c.txt")), s(&r.join("d.txt"))]
        );
        e.click(2, true, false);
        assert!(!e.selection().is_selected(&s(&r.join("c.txt"))));
        e.select_all();
        assert_eq!(e.selection().len(), 4);
    }

    #[test]
    fn tree_mode_expands_in_place_and_keeps_the_selection_across_a_mode_switch() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        e.click(2, false, false);
        e.set_mode(Mode::Tree);
        assert_eq!(e.selection().paths(), vec![s(&r.join("c.txt"))]);
        assert!(e.toggle_expanded(0));
        assert_eq!(
            names(&e),
            vec!["a", "inner", "f.txt", "b", "c.txt", "d.txt"]
        );
        assert_eq!(e.watched_dirs(), vec![s(r), s(&r.join("a"))]);
        // Activating an expanded directory collapses it; a file asks the caller to open it.
        assert_eq!(e.activate(0), Activation::Changed);
        assert_eq!(names(&e), vec!["a", "b", "c.txt", "d.txt"]);
        assert_eq!(e.activate(2), Activation::OpenFile(s(&r.join("c.txt"))));
    }

    #[test]
    fn activating_a_directory_in_grid_mode_enters_it() {
        let v = vault();
        let mut e = Explorer::new(&s(v.path()));
        assert_eq!(e.activate(0), Activation::Changed);
        assert_eq!(e.current(), s(&v.path().join("a")));
        assert_eq!(e.activate(99), Activation::Nothing);
    }

    #[test]
    fn arrow_keys_move_the_cursor_through_the_grid_by_columns_and_stop_at_the_edges() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        // a b / c.txt d.txt in 2 columns.
        e.move_cursor(Move::Down, 2, false);
        assert_eq!(
            e.selection().paths(),
            vec![s(&r.join("a"))],
            "the first key lands on the first row"
        );
        e.move_cursor(Move::Right, 2, false);
        assert_eq!(e.selection().paths(), vec![s(&r.join("b"))]);
        e.move_cursor(Move::Down, 2, false);
        assert_eq!(e.selection().paths(), vec![s(&r.join("d.txt"))]);
        e.move_cursor(Move::Down, 2, false);
        assert_eq!(
            e.selection().paths(),
            vec![s(&r.join("d.txt"))],
            "no row below"
        );
        e.move_cursor(Move::Left, 2, false);
        e.move_cursor(Move::Up, 2, false);
        assert_eq!(e.selection().paths(), vec![s(&r.join("a"))]);
        e.move_cursor(Move::End, 2, false);
        assert_eq!(e.selection().paths(), vec![s(&r.join("d.txt"))]);
        e.move_cursor(Move::Home, 2, false);
        assert_eq!(e.cursor_index(), Some(0));
    }

    #[test]
    fn shift_with_an_arrow_extends_the_selection_from_the_anchor() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        e.click(1, false, false);
        e.move_cursor(Move::Right, 4, true);
        e.move_cursor(Move::Right, 4, true);
        assert_eq!(
            e.selection().paths(),
            vec![s(&r.join("b")), s(&r.join("c.txt")), s(&r.join("d.txt"))]
        );
        e.move_cursor(Move::Left, 4, true);
        assert_eq!(
            e.selection().paths(),
            vec![s(&r.join("b")), s(&r.join("c.txt"))],
            "shrinks again"
        );
    }

    #[test]
    fn in_the_tree_right_expands_left_collapses_then_goes_to_the_parent() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        e.set_mode(Mode::Tree);
        e.click(0, false, false); // a
        e.move_cursor(Move::Right, 1, false);
        assert_eq!(
            names(&e),
            vec!["a", "inner", "f.txt", "b", "c.txt", "d.txt"],
            "expanded, cursor stays"
        );
        e.move_cursor(Move::Right, 1, false);
        assert_eq!(
            e.selection().paths(),
            vec![s(&r.join("a/inner"))],
            "already open: step down"
        );
        e.move_cursor(Move::Down, 1, false);
        e.move_cursor(Move::Left, 1, false);
        assert_eq!(
            e.selection().paths(),
            vec![s(&r.join("a"))],
            "a file goes to its parent row"
        );
        e.move_cursor(Move::Left, 1, false);
        assert_eq!(
            names(&e),
            vec!["a", "b", "c.txt", "d.txt"],
            "an open directory collapses"
        );
    }

    #[test]
    fn moving_in_an_empty_directory_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Explorer::new(&s(dir.path()));
        e.move_cursor(Move::Down, 3, false);
        assert!(e.selection().is_empty() && e.cursor_index().is_none());
    }

    #[test]
    fn rubber_band_selection_uses_the_grid_geometry_and_can_extend_the_selection() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        // 2 columns of 100x100: a b / c d.
        e.click(3, false, false);
        e.begin_marquee();
        e.select_in_grid_rect(10.0, 10.0, 50.0, 50.0, 2, 100.0, 100.0, true);
        assert_eq!(
            e.selection().paths(),
            vec![s(&r.join("a")), s(&r.join("d.txt"))]
        );
        e.select_in_grid_rect(10.0, 10.0, 150.0, 150.0, 2, 100.0, 100.0, false);
        assert_eq!(e.selection().len(), 4);
    }

    #[test]
    fn rename_and_trash_refresh_the_listing_and_report_errors() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        assert!(e.rename(&s(&r.join("c.txt")), "c2.txt").is_ok());
        assert_eq!(names(&e), vec!["a", "b", "c2.txt", "d.txt"]);
        assert!(e.rename(&s(&r.join("c2.txt")), "d.txt").is_err());
        // A path that no longer exists cannot be trashed; the error names it.
        let errors = e.trash(&[s(&r.join("gone.txt"))]);
        assert!(errors.starts_with("gone.txt"), "{errors}");
    }

    #[test]
    fn dropping_entries_on_a_directory_moves_them_and_the_selection_is_cleared() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        e.click(2, false, false);
        let moved = e.move_to(&[s(&r.join("c.txt"))], &s(&r.join("b")));
        assert_eq!(moved, 1);
        assert_eq!(names(&e), vec!["a", "b", "d.txt"]);
        assert!(e.selection().is_empty());
        assert!(r.join("b/c.txt").exists());
    }

    #[test]
    fn a_change_in_the_current_directory_relists_it_and_forgets_vanished_selections() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        e.click(3, false, false);
        fs::remove_file(r.join("d.txt")).unwrap();
        fs::write(r.join("new.txt"), "n").unwrap();
        e.directory_changed(&s(r));
        assert_eq!(names(&e), vec!["a", "b", "c.txt", "new.txt"]);
        assert!(e.selection().is_empty());
    }

    #[test]
    fn a_change_inside_an_expanded_directory_refreshes_only_that_part_of_the_tree() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::new(&s(r));
        e.set_mode(Mode::Tree);
        e.toggle_expanded(0);
        fs::write(r.join("a/g.txt"), "g").unwrap();
        e.directory_changed(&s(&r.join("a")));
        assert_eq!(
            names(&e),
            vec!["a", "inner", "f.txt", "g.txt", "b", "c.txt", "d.txt"]
        );
    }

    #[test]
    fn an_explorer_that_starts_in_the_vault_can_still_leave_it() {
        let v = vault();
        let r = v.path();
        let mut e = Explorer::unrestricted(&s(&r.join("a")));
        assert_eq!(e.current(), s(&r.join("a")));
        assert!(e.boundary().is_none() && e.can_go_up());
        assert!(!e.can_go_back(), "the start is the first history entry");
        assert!(e.go_up());
        assert_eq!(e.current(), s(r));
        assert!(e.go_up(), "above the vault too");
        assert!(e.can_go_back());
    }

    #[test]
    fn an_unrestricted_explorer_can_go_up_until_the_filesystem_root() {
        let v = vault();
        let mut e = Explorer::new("/");
        assert!(e.boundary().is_none());
        assert!(!e.can_go_up());
        assert!(e.navigate_to(&s(v.path())));
        assert!(e.can_go_up());
    }
}
