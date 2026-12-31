use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use mumeum_explorer::model::{self, Activation, Explorer, Mode, Move};
use mumeum_explorer::places::{self, Group};
use mumeum_preview::media::{self, MediaKind};
use origiri_theme::{ColorScheme, ThemeSettings};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

slint::include_modules!();

origiri_appearance::bind_tokens!(Theme = Tokens);

fn open_preview(app: &AppWindow, path: &Path) {
    let Some(kind) = media::kind_of(path) else {
        return;
    };
    let state = app.global::<PreviewState>();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    state.set_has_file(true);
    state.set_file_name(name.into());
    state.set_error("".into());
    state.set_mode("preview".into());

    match kind {
        MediaKind::Video => {
            state.set_kind("video".into());
            state.set_has_picture(false);
            state.set_picture(Image::default());
            state.set_info(media::describe(path).into());
            state.set_loading(false);
        }
        MediaKind::Image => {
            state.set_kind("image".into());
            state.set_loading(true);
            match image::open(path) {
                Ok(img) => {
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
                    buf.make_mut_bytes().copy_from_slice(&rgba);
                    state.set_picture(Image::from_rgba8(buf));
                    state.set_has_picture(true);
                    state.set_info(media::describe(path).into());
                }
                Err(err) => {
                    state.set_has_picture(false);
                    state.set_picture(Image::default());
                    state.set_info("".into());
                    state.set_error(format!("Failed to load image: {err}").into());
                }
            }
            state.set_loading(false);
        }
    }
}

fn sync_explorer(app: &AppWindow, explorer: &Explorer) {
    let state = app.global::<ExplorerState>();
    let current = explorer.current();
    app.set_root_path(current.into());
    state.set_has_root(true);
    state.set_mode(match explorer.mode() {
        Mode::Grid => "grid".into(),
        Mode::Tree => "tree".into(),
    });
    state.set_can_up(explorer.can_go_up());
    state.set_can_back(explorer.can_go_back());
    state.set_can_forward(explorer.can_go_forward());

    let crumbs: Vec<ExplorerCrumb> = explorer
        .breadcrumbs()
        .into_iter()
        .map(|c| ExplorerCrumb {
            label: c.label.into(),
            path: c.path.into(),
        })
        .collect();
    state.set_crumbs(ModelRc::new(VecModel::from(crumbs)));

    let places_list = places::all(Path::new(current));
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
            ExplorerPlace {
                name: p.name.into(),
                path: p.path.clone().into(),
                header: header.into(),
                can_remove: p.group == Group::Bookmark,
                active: p.path == current,
            }
        })
        .collect();
    state.set_places(ModelRc::new(VecModel::from(place_rows)));

    let sel = explorer.selection();
    let entries = explorer.entries();
    let cells: Vec<FileGridCell> = entries
        .iter()
        .map(|e| {
            let selected = sel.is_selected(&e.path);
            FileGridCell {
                name: e.name.clone().into(),
                path: e.path.clone().into(),
                is_dir: e.is_dir,
                selected,
                is_symlink: e.is_symlink,
                is_broken_symlink: e.is_broken_symlink,
                thumbnail: Image::default(),
                has_thumbnail: false,
            }
        })
        .collect();
    state.set_count_text(format!("{} items", entries.len()).into());
    state.set_cells(ModelRc::new(VecModel::from(cells)));

    let tree_rows: Vec<ExplorerTreeRow> = explorer
        .tree()
        .rows
        .iter()
        .map(|r| ExplorerTreeRow {
            path: r.entry.path.clone().into(),
            name: r.entry.name.clone().into(),
            depth: r.depth as i32,
            is_dir: r.entry.is_dir,
            expanded: r.expanded,
            selected: sel.is_selected(&r.entry.path),
            is_symlink: r.entry.is_symlink,
            is_broken_symlink: r.entry.is_broken_symlink,
        })
        .collect();
    state.set_tree_rows(ModelRc::new(VecModel::from(tree_rows)));
}

fn main() -> Result<(), slint::PlatformError> {
    origiri_config::identity::set_app_identity("dev", "mumeum", "mumeum", ".mumeum");

    let start_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/"));

    let app = AppWindow::new()?;
    let appearance = origiri_appearance::Appearance::<Theme>::new(ThemeSettings::default());
    appearance.attach(&app);
    app.set_dark_theme(appearance.resolved().color_scheme == ColorScheme::Dark);

    let explorer = Rc::new(RefCell::new(Explorer::unrestricted(
        &start_dir.to_string_lossy(),
    )));
    sync_explorer(&app, &explorer.borrow());

    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        app.on_pick_folder(move || {
            if let Some(dir) = rfd::FileDialog::new().pick_folder()
                && let Some(app) = app_weak.upgrade()
            {
                let mut ex = explorer.borrow_mut();
                ex.navigate_to(&dir.to_string_lossy());
                sync_explorer(&app, &ex);
            }
        });
    }

    let es = app.global::<ExplorerState>();
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_open_place(move |path| {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                if ex.navigate_to(path.as_str()) {
                    sync_explorer(&app, &ex);
                }
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_go_up(move || {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                if ex.go_up() {
                    sync_explorer(&app, &ex);
                }
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_go_back(move || {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                if ex.go_back() {
                    sync_explorer(&app, &ex);
                }
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_go_forward(move || {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                if ex.go_forward() {
                    sync_explorer(&app, &ex);
                }
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_navigate(move |path| {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                if ex.navigate_to(path.as_str()) {
                    sync_explorer(&app, &ex);
                }
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_refresh(move || {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                ex.refresh();
                sync_explorer(&app, &ex);
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_set_mode(move |mode| {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                ex.set_mode(if mode == "tree" { Mode::Tree } else { Mode::Grid });
                sync_explorer(&app, &ex);
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_click(move |index, ctrl, shift| {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                let idx = index.max(0) as usize;
                ex.click(idx, ctrl, shift);
                if let Some(path) = ex.visible_paths().get(idx).cloned() {
                    let p = PathBuf::from(&path);
                    if media::kind_of(&p).is_some() {
                        open_preview(&app, &p);
                    }
                }
                sync_explorer(&app, &ex);
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_activate(move |index| {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                let idx = index.max(0) as usize;
                match ex.activate(idx) {
                    Activation::Changed => sync_explorer(&app, &ex),
                    Activation::OpenFile(path) => {
                        let p = PathBuf::from(&path);
                        if media::kind_of(&p).is_some() {
                            open_preview(&app, &p);
                        } else {
                            let err = model::open_externally(&path);
                            if !err.is_empty() {
                                app.global::<ExplorerState>().set_error(err.into());
                            }
                        }
                    }
                    Activation::Nothing => {}
                }
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_toggle_expanded(move |index| {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                if ex.toggle_expanded(index.max(0) as usize) {
                    sync_explorer(&app, &ex);
                }
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_background_click(move || {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                ex.clear_selection();
                sync_explorer(&app, &ex);
            }
        });
    }
    {
        let app_weak = app.as_weak();
        let explorer = explorer.clone();
        es.on_key_action(move |action, shift| {
            if let Some(app) = app_weak.upgrade() {
                let mut ex = explorer.borrow_mut();
                let cols = app.global::<ExplorerState>().get_columns().max(1) as usize;
                match action.as_str() {
                    "left" => ex.move_cursor(Move::Left, cols, shift),
                    "right" => ex.move_cursor(Move::Right, cols, shift),
                    "up" => ex.move_cursor(Move::Up, cols, shift),
                    "down" => ex.move_cursor(Move::Down, cols, shift),
                    "home" => ex.move_cursor(Move::Home, cols, shift),
                    "end" => ex.move_cursor(Move::End, cols, shift),
                    "select-all" => ex.select_all(),
                    "clear" => ex.clear_selection(),
                    "parent" => {
                        ex.go_up();
                    }
                    "back" => {
                        ex.go_back();
                    }
                    "forward" => {
                        ex.go_forward();
                    }
                    "refresh" => ex.refresh(),
                    _ => {}
                }
                sync_explorer(&app, &ex);
            }
        });
    }
    {
        let app_weak = app.as_weak();
        es.on_dismiss_error(move || {
            if let Some(app) = app_weak.upgrade() {
                app.global::<ExplorerState>().set_error("".into());
            }
        });
    }

    let ps = app.global::<PreviewState>();
    {
        let app_weak = app.as_weak();
        ps.on_pick(move || {
            let exts = media::picker_extensions();
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Media", &exts)
                .pick_file()
                && let Some(app) = app_weak.upgrade()
            {
                open_preview(&app, &path);
            }
        });
    }
    {
        let app_weak = app.as_weak();
        ps.on_dismiss_error(move || {
            if let Some(app) = app_weak.upgrade() {
                app.global::<PreviewState>().set_error("".into());
            }
        });
    }

    let _keep = appearance;
    app.run()
}
