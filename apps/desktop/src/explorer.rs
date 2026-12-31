//! Wires `mumeum-explorer` (directory listing, selection, file operations, thumbnails, and watchers) to `ExplorerState`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use mumeum_explorer::model::{self, Activation, Explorer, Mode, Move, is_image_name};
use mumeum_explorer::places::{self, Group};
use rayon::prelude::*;
use slint::private_unstable_api::re_exports::DataTransfer;
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

use crate::index_service::IndexService;
use crate::thumbs::{self, Decoded};
use crate::{
    AppWindow, CollectionItem, ExplorerCrumb, ExplorerPlace, ExplorerState, TreeNode,
    MenuItemEntry, MenuItemKind,
};

enum Pending {
    Rename(String),
    Trash(Vec<String>),
}

pub struct ExplorerBinding {
    explorer: RefCell<Explorer>,
    bookmark_root: PathBuf,
    index: IndexService,
    last_indexed_dir: RefCell<String>,
    watchers: RefCell<HashMap<String, notify::RecommendedWatcher>>,
    context_targets: RefCell<Vec<String>>,
    pending: RefCell<Option<Pending>>,
    thumbnails: RefCell<HashMap<String, Image>>,
    requested: RefCell<HashSet<String>>,
    visible: Cell<(usize, usize)>,
    app: slint::Weak<AppWindow>,
    on_open: Box<dyn Fn(PathBuf) -> bool>,
    on_select: Box<dyn Fn(Option<PathBuf>)>,
    on_indexed: Rc<dyn Fn(PathBuf)>,
}

thread_local! {
    static INSTANCE: RefCell<Weak<ExplorerBinding>> = const { RefCell::new(Weak::new()) };
}

fn menu_item(kind: &str, label: &str, enabled: bool) -> MenuItemEntry {
    let kind = match kind {
        "separator" => MenuItemKind::Separator,
        "toggle" => MenuItemKind::Toggle,
        "radio" => MenuItemKind::Radio,
        "submenu" => MenuItemKind::Submenu,
        _ => MenuItemKind::Action,
    };
    MenuItemEntry {
        kind,
        label: label.into(),
        icon: Image::default(),
        has_icon: false,
        enabled,
        checked: false,
        submenu: ModelRc::new(VecModel::default()),
    }
}

impl ExplorerBinding {
    pub fn install(
        app: &AppWindow,
        start_dir: PathBuf,
        bookmark_root: PathBuf,
        index: IndexService,
        on_open: impl Fn(PathBuf) -> bool + 'static,
        on_select: impl Fn(Option<PathBuf>) + 'static,
        on_indexed: impl Fn(PathBuf) + 'static,
    ) -> Rc<Self> {
        let this = Rc::new(Self {
            explorer: RefCell::new(Explorer::unrestricted(&start_dir.to_string_lossy())),
            bookmark_root,
            index,
            last_indexed_dir: RefCell::new(String::new()),
            watchers: RefCell::new(HashMap::new()),
            context_targets: RefCell::new(Vec::new()),
            pending: RefCell::new(None),
            thumbnails: RefCell::new(HashMap::new()),
            requested: RefCell::new(HashSet::new()),
            visible: Cell::new((0, 0)),
            app: app.as_weak(),
            on_open: Box::new(on_open),
            on_select: Box::new(on_select),
            on_indexed: Rc::new(on_indexed),
        });
        INSTANCE.with(|i| *i.borrow_mut() = Rc::downgrade(&this));

        let state = app.global::<ExplorerState>();
        state.set_has_root(true);
        state.set_cells(ModelRc::new(VecModel::default()));
        state.set_tree_rows(ModelRc::new(VecModel::default()));

        macro_rules! on {
            ($setter:ident, |$this:ident $(, $arg:ident)*| $body:block) => {{
                let $this = this.clone();
                state.$setter(move |$($arg),*| $body);
            }};
        }

        on!(on_press, |t, i| {
            t.with(|e| {
                let i = i.max(0) as usize;
                if let Some(p) = e.visible_paths().get(i)
                    && !e.selection().is_selected(p)
                {
                    e.click(i, false, false);
                }
            });
        });
        on!(on_drop_on_row, |t, i, action| {
            t.drop_on_row(i.max(0) as usize, &action);
        });
        on!(on_drop_on_path, |t, path, action| {
            t.drop_selection(&path, &action);
        });
        on!(on_key_action, |t, action, shift| {
            t.key_action(&action, shift);
        });
        on!(on_open_place, |t, path| {
            t.with(|e| {
                e.navigate_to(&path);
            });
        });
        on!(on_add_bookmark, |t| {
            t.add_bookmark();
        });
        on!(on_remove_bookmark, |t, path| {
            t.remove_bookmark(&path);
        });
        on!(on_go_up, |t| {
            t.with(|e| {
                e.go_up();
            });
        });
        on!(on_go_back, |t| {
            t.with(|e| {
                e.go_back();
            });
        });
        on!(on_go_forward, |t| {
            t.with(|e| {
                e.go_forward();
            });
        });
        on!(on_navigate, |t, path| {
            t.with(|e| {
                e.navigate_to(&path);
            });
        });
        on!(on_refresh, |t| {
            t.with(|e| e.refresh());
        });
        on!(on_set_mode, |t, mode| {
            t.with(|e| {
                e.set_mode(if mode == "tree" {
                    Mode::Tree
                } else {
                    Mode::Grid
                });
            });
        });
        on!(on_click, |t, i, ctrl, shift| {
            let idx = i.max(0) as usize;
            let clicked_path = t.with(|e| {
                e.click(idx, ctrl, shift);
                e.visible_paths().get(idx).cloned()
            });
            (t.on_select)(clicked_path.map(PathBuf::from));
        });
        on!(on_toggle_expanded, |t, i| {
            t.with(|e| {
                e.toggle_expanded(i.max(0) as usize);
            });
        });
        on!(on_background_click, |t| {
            t.with(|e| e.clear_selection());
            (t.on_select)(None);
        });
        on!(on_visible_range, |t, first, last| {
            t.visible.set((first.max(0) as usize, last.max(0) as usize));
            t.request_thumbnails();
        });
        on!(on_marquee_started, |t| {
            t.with(|e| e.begin_marquee());
        });
        on!(on_marquee_grid, |t, x, y, w, h, columns, cw, ch, additive| {
            t.with(|e| {
                e.select_in_grid_rect(
                    x as f64, y as f64, w as f64, h as f64, columns, cw as f64, ch as f64, additive,
                );
            });
        });
        on!(on_marquee_tree, |t, y, h, row_h, additive| {
            t.with(|e| e.select_in_tree_span(y as f64, h as f64, row_h as f64, additive));
        });
        on!(on_activate, |t, i| {
            t.activate(i.max(0) as usize);
        });
        on!(on_prepare_context, |t, i| {
            t.prepare_context(i.max(0) as usize);
        });
        on!(on_context_action, |t, _index, item| {
            t.context_action(item);
        });
        on!(on_confirm_rename, |t, name| {
            t.confirm_rename(&name);
        });
        on!(on_confirm_trash, |t| {
            t.confirm_trash();
        });
        on!(on_cancel_dialog, |t| {
            t.close_dialog();
        });
        {
            let weak = app.as_weak();
            state.on_dismiss_error(move || {
                if let Some(app) = weak.upgrade() {
                    app.global::<ExplorerState>().set_error(SharedString::new());
                }
            });
        }

        this.after_change();
        this
    }

    pub fn navigate_to(self: &Rc<Self>, path: &Path) {
        self.with(|e| {
            e.navigate_to(&path.to_string_lossy());
        });
    }

    fn with<R>(self: &Rc<Self>, f: impl FnOnce(&mut Explorer) -> R) -> R {
        let result = {
            let mut ex = self.explorer.borrow_mut();
            f(&mut ex)
        };
        self.after_change();
        result
    }

    fn after_change(self: &Rc<Self>) {
        self.sync_watchers();
        self.trigger_background_index();
        self.request_thumbnails();
        self.push();
    }

    fn trigger_background_index(self: &Rc<Self>) {
        let (dir, paths): (String, Vec<PathBuf>) = {
            let e = self.explorer.borrow();
            let dir = e.current().to_string();
            let paths = e
                .entries()
                .iter()
                .filter(|x| !x.is_dir)
                .map(|x| PathBuf::from(&x.path))
                .collect();
            (dir, paths)
        };
        {
            let mut last = self.last_indexed_dir.borrow_mut();
            if *last == dir {
                return;
            }
            *last = dir;
        }
        self.index.index_paths_async(paths, |indexed_path| {
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(this) = INSTANCE.with(|i| i.borrow().upgrade()) {
                    (this.on_indexed)(indexed_path);
                }
            });
        });
    }

    fn drop_on_row(self: &Rc<Self>, index: usize, action: &str) {
        let target = {
            let e = self.explorer.borrow();
            e.visible_paths()
                .get(index)
                .cloned()
                .filter(|_| e.is_dir_at(index))
        };
        if let Some(target) = target {
            self.drop_selection(&target, action);
        }
    }

    fn drop_selection(self: &Rc<Self>, target_dir: &str, action: &str) {
        let (done, paths) = {
            let mut e = self.explorer.borrow_mut();
            let paths = e.selection().paths();
            let done = match action {
                "copy" => e.copy_to(&paths, target_dir),
                "link" => e.link_to(&paths, target_dir),
                _ => e.move_to(&paths, target_dir),
            };
            (done, paths)
        };
        if done == 0 {
            self.set_error("Cannot move or copy items into this location.");
        } else if action == "move" {
            let target = Path::new(target_dir);
            for old in paths {
                let old_path = Path::new(&old);
                if let Some(name) = old_path.file_name() {
                    let new_path = target.join(name);
                    if new_path.exists() {
                        self.index.relocate(old_path, &new_path);
                    }
                }
            }
        }
        self.after_change();
    }

    fn add_bookmark(self: &Rc<Self>) {
        let current = self.explorer.borrow().current().to_string();
        if let Err(err) = places::add_bookmark(&self.bookmark_root, "", &current) {
            self.set_error(&format!("Failed to save bookmark: {err}"));
        }
        self.after_change();
    }

    fn remove_bookmark(self: &Rc<Self>, path: &str) {
        if let Err(err) = places::remove_bookmark(&self.bookmark_root, path) {
            self.set_error(&format!("Failed to remove bookmark: {err}"));
        }
        self.after_change();
    }

    fn request_thumbnails(self: &Rc<Self>) {
        let (first, last) = self.visible.get();
        let (images, window) = {
            let e = self.explorer.borrow();
            let entries = e.entries();
            let images: Vec<(usize, String)> = entries
                .iter()
                .enumerate()
                .filter(|(_, x)| !x.is_dir && is_image_name(&x.name))
                .map(|(i, x)| (i, x.path.clone()))
                .collect();
            (images, thumbs::tile_window(first, last, entries.len()))
        };

        {
            let keep: HashSet<&String> = images
                .iter()
                .filter(|(i, _)| window.keep.contains(i))
                .map(|(_, p)| p)
                .collect();
            self.thumbnails.borrow_mut().retain(|p, _| keep.contains(p));
            self.requested.borrow_mut().retain(|p| keep.contains(p));
        }

        let centre = (first + last) / 2;
        let mut wanted: Vec<(usize, String)> = {
            let mut requested = self.requested.borrow_mut();
            images
                .into_iter()
                .filter(|(i, _)| window.load.contains(i))
                .filter(|(_, p)| requested.insert(p.clone()))
                .collect()
        };
        if wanted.is_empty() {
            return;
        }
        wanted.sort_by_key(|(i, _)| i.abs_diff(centre));

        let index = self.index.clone();
        std::thread::spawn(move || {
            for batch in wanted.chunks(24) {
                let decoded: Vec<(String, Decoded)> = batch
                    .par_iter()
                    .map(|(_, p)| (p.clone(), index.ensure_tile(Path::new(p))))
                    .collect();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(this) = INSTANCE.with(|i| i.borrow().upgrade()) else {
                        return;
                    };
                    {
                        let mut thumbnails = this.thumbnails.borrow_mut();
                        let requested = this.requested.borrow();
                        for (path, img) in decoded {
                            if let (true, Some(buffer)) = (requested.contains(&path), img) {
                                thumbnails.insert(path, Image::from_rgba8(buffer));
                            }
                        }
                    }
                    this.push();
                });
            }
        });
    }

    fn activate(self: &Rc<Self>, index: usize) {
        let activation = self.explorer.borrow_mut().activate(index);
        self.after_change();
        if let Activation::OpenFile(path) = activation
            && !(self.on_open)(PathBuf::from(&path))
        {
            let err = model::open_externally(&path);
            if !err.is_empty() {
                self.set_error(&err);
            }
        }
    }

    fn prepare_context(self: &Rc<Self>, index: usize) {
        let targets = {
            let mut e = self.explorer.borrow_mut();
            let Some(path) = e.visible_paths().into_iter().nth(index) else {
                return;
            };
            if !e.selection().is_selected(&path) {
                e.click(index, false, false);
            }
            e.targets(&path)
        };
        let single = targets.len() == 1;
        let opens_here = targets
            .first()
            .is_some_and(|p| mumeum_preview::media::kind_of(Path::new(p)).is_some());
        let open_label = if single && opens_here {
            "Open"
        } else {
            "Open with Default App"
        };
        let items = vec![
            menu_item("item", open_label, single),
            menu_item("separator", "", true),
            menu_item("item", "Rename", single),
            menu_item(
                "item",
                if single {
                    "Move to Trash"
                } else {
                    "Move Selected to Trash"
                },
                true,
            ),
        ];
        *self.context_targets.borrow_mut() = targets;
        if let Some(app) = self.app.upgrade() {
            app.global::<ExplorerState>()
                .set_context_items(ModelRc::new(VecModel::from(items)));
        }
        self.after_change();
    }

    fn context_action(self: &Rc<Self>, item: i32) {
        let targets = self.context_targets.borrow().clone();
        if matches!(item, 0 | 2) && targets.len() != 1 {
            return;
        }
        match item {
            0 => {
                if let Some(path) = targets.first()
                    && !(self.on_open)(PathBuf::from(path))
                {
                    let err = model::open_externally(path);
                    if !err.is_empty() {
                        self.set_error(&err);
                    }
                }
            }
            2 => {
                if let Some(path) = targets.first().cloned() {
                    self.begin_rename(path);
                }
            }
            3 => self.begin_trash(targets),
            _ => {}
        }
    }

    fn begin_rename(&self, path: String) {
        let name = Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.ask("rename", &name, "", Pending::Rename(path));
    }

    fn begin_trash(&self, targets: Vec<String>) {
        if targets.is_empty() {
            return;
        }
        let message = if targets.len() == 1 {
            let name = Path::new(&targets[0])
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            format!("Move \"{name}\" to Trash?")
        } else {
            format!("Move {} selected items to Trash?", targets.len())
        };
        self.ask("trash", "", &message, Pending::Trash(targets));
    }

    fn key_action(self: &Rc<Self>, action: &str, shift: bool) {
        let columns = self
            .app
            .upgrade()
            .map(|a| a.global::<ExplorerState>().get_columns().max(1) as usize)
            .unwrap_or(1);
        let mv = match action {
            "left" => Some(Move::Left),
            "right" => Some(Move::Right),
            "up" => Some(Move::Up),
            "down" => Some(Move::Down),
            "home" => Some(Move::Home),
            "end" => Some(Move::End),
            _ => None,
        };
        if let Some(mv) = mv {
            self.with(|e| e.move_cursor(mv, columns, shift));
            return;
        }
        let selected = self.explorer.borrow().selection().paths();
        match action {
            "rename" => {
                if let [only] = selected.as_slice() {
                    self.begin_rename(only.clone());
                }
            }
            "trash" => self.begin_trash(selected),
            "open" => {
                let index = self.explorer.borrow().cursor_index();
                if let Some(i) = index {
                    self.activate(i);
                }
            }
            "select-all" => self.with(|e| e.select_all()),
            "clear" => self.with(|e| e.clear_selection()),
            "parent" => {
                self.with(|e| {
                    e.go_up();
                });
            }
            "back" => {
                self.with(|e| {
                    e.go_back();
                });
            }
            "forward" => {
                self.with(|e| {
                    e.go_forward();
                });
            }
            "refresh" => self.with(|e| e.refresh()),
            _ => {}
        }
    }

    fn ask(&self, dialog: &str, name: &str, message: &str, pending: Pending) {
        *self.pending.borrow_mut() = Some(pending);
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let s = app.global::<ExplorerState>();
        s.set_dialog_name(name.into());
        s.set_dialog_message(message.into());
        s.set_dialog_error(SharedString::new());
        s.set_pending_dialog(dialog.into());
    }

    fn close_dialog(&self) {
        *self.pending.borrow_mut() = None;
        if let Some(app) = self.app.upgrade() {
            app.global::<ExplorerState>()
                .set_pending_dialog(SharedString::new());
        }
    }

    fn confirm_rename(self: &Rc<Self>, new_name: &str) {
        let Some(Pending::Rename(path)) = self.pending.borrow_mut().take() else {
            return;
        };
        let result = self.explorer.borrow_mut().rename(&path, new_name);
        match result {
            Ok(new_path) => {
                self.index.relocate(Path::new(&path), Path::new(&new_path));
                self.close_dialog();
                self.after_change();
            }
            Err(message) => {
                *self.pending.borrow_mut() = Some(Pending::Rename(path));
                if let Some(app) = self.app.upgrade() {
                    app.global::<ExplorerState>()
                        .set_dialog_error(message.as_str().into());
                }
            }
        }
    }

    fn confirm_trash(self: &Rc<Self>) {
        let Some(Pending::Trash(paths)) = self.pending.borrow_mut().take() else {
            return;
        };
        let errors = self.explorer.borrow_mut().trash(&paths);
        for p in &paths {
            if !Path::new(p).exists() {
                self.index.remove(Path::new(p));
            }
        }
        self.close_dialog();
        if !errors.is_empty() {
            self.set_error(&errors);
        }
        self.after_change();
    }

    fn sync_watchers(self: &Rc<Self>) {
        let wanted: Vec<String> = self.explorer.borrow().watched_dirs();
        let mut watchers = self.watchers.borrow_mut();
        watchers.retain(|dir, _| wanted.contains(dir));
        for dir in wanted {
            if watchers.contains_key(&dir) {
                continue;
            }
            let changed = dir.clone();
            let watcher = mumeum_fs::watch::watch_directory(&dir, move || {
                let changed = changed.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(this) = INSTANCE.with(|i| i.borrow().upgrade()) {
                        this.directory_changed(&changed);
                    }
                });
            });
            if let Some(w) = watcher {
                watchers.insert(dir, w);
            }
        }
    }

    fn directory_changed(self: &Rc<Self>, dir: &str) {
        let unwatch = self.explorer.borrow_mut().directory_changed(dir);
        {
            let mut watchers = self.watchers.borrow_mut();
            for d in unwatch {
                watchers.remove(&d);
            }
        }
        self.after_change();
    }

    fn set_error(&self, message: &str) {
        if let Some(app) = self.app.upgrade() {
            app.global::<ExplorerState>().set_error(message.into());
        }
    }

    fn push(&self) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let ex = self.explorer.borrow();
        let current = ex.current();
        app.set_root_path(current.into());

        let state = app.global::<ExplorerState>();
        state.set_mode(match ex.mode() {
            Mode::Grid => "grid".into(),
            Mode::Tree => "tree".into(),
        });
        state.set_can_up(ex.can_go_up());
        state.set_can_back(ex.can_go_back());
        state.set_can_forward(ex.can_go_forward());

        let crumbs: Vec<ExplorerCrumb> = ex
            .breadcrumbs()
            .into_iter()
            .map(|c| ExplorerCrumb {
                label: c.label.into(),
                path: c.path.into(),
            })
            .collect();
        state.set_crumbs(ModelRc::new(VecModel::from(crumbs)));

        let places_list = places::all(&self.bookmark_root);
        let mut last_group: Option<Group> = None;
        let place_rows: Vec<ExplorerPlace> = places_list
            .into_iter()
            .map(|p| {
                let header = if last_group != Some(p.group) {
                    last_group = Some(p.group);
                    match p.group {
                        Group::Storage => "Storage",
                        Group::Places => "Places",
                        Group::Bookmark => "Bookmarks",
                    }
                } else {
                    ""
                };
                let group_id = match p.group {
                    Group::Storage => "storage",
                    Group::Places => "places",
                    Group::Bookmark => "bookmarks",
                };
                ExplorerPlace {
                    name: p.name.into(),
                    path: p.path.clone().into(),
                    header: header.into(),
                    group: group_id.into(),
                    can_remove: p.group == Group::Bookmark,
                    active: p.path == current,
                }
            })
            .collect();
        state.set_places(ModelRc::new(VecModel::from(place_rows)));

        let sel = ex.selection();
        let thumbnails = self.thumbnails.borrow();
        let entries = ex.entries();
        let cells: Vec<CollectionItem> = entries
            .iter()
            .map(|e| {
                let thumb = thumbnails.get(&e.path).cloned();
                let (badge, badge_color) = if e.is_broken_symlink {
                    ("!".into(), slint::Color::from_rgb_u8(220, 60, 60))
                } else if e.is_symlink {
                    ("↗".into(), slint::Color::from_rgb_u8(80, 140, 220))
                } else {
                    ("".into(), slint::Color::default())
                };
                CollectionItem {
                    id: e.path.as_str().into(),
                    label: e.name.as_str().into(),
                    is_container: e.is_dir,
                    can_drop: e.is_dir,
                    selected: sel.is_selected(&e.path),
                    has_thumbnail: thumb.is_some(),
                    thumbnail: thumb.unwrap_or_default(),
                    badge,
                    badge_color,
                    ..Default::default()
                }
            })
            .collect();
        state.set_count_text(format!("{} items", entries.len()).into());
        state.set_cells(ModelRc::new(VecModel::from(cells)));

        let tree_rows: Vec<TreeNode> = ex
            .tree()
            .rows
            .iter()
            .map(|r| {
                let badge = if r.entry.is_broken_symlink {
                    "!"
                } else if r.entry.is_symlink {
                    "↗"
                } else {
                    ""
                };
                TreeNode {
                    id: r.entry.path.as_str().into(),
                    label: r.entry.name.as_str().into(),
                    depth: r.depth as i32,
                    parent: -1,
                    is_folder: r.entry.is_dir,
                    expanded: r.expanded,
                    selected: sel.is_selected(&r.entry.path),
                    dimmed: r.entry.is_broken_symlink,
                    can_drop: r.entry.is_dir,
                    badge: badge.into(),
                    ..Default::default()
                }
            })
            .collect();
        state.set_tree_rows(ModelRc::new(VecModel::from(tree_rows)));

        let mut data = DataTransfer::default();
        data.set_file_paths(sel.paths().into_iter().map(PathBuf::from));
        state.set_drag_data(data);
    }
}
