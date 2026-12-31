//! Wires `mumeum-index` + `mumeum-selection` to `CollectionsState` (Eagle-style media gallery).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use mumeum_index::{MediaItem, SearchFilter};
use mumeum_selection::{Selection, select_grid_in_rect};
use rayon::prelude::*;
use slint::{Color, ComponentHandle, Image, ModelRc, VecModel};

use crate::index_service::IndexService;
use crate::thumbs::{self, Decoded};
use crate::{AppWindow, CollectionItem, CollectionsState, JustifiedRow, MasonryPlacement};

pub struct CollectionsBinding {
    vault_root: RefCell<Option<PathBuf>>,
    items: RefCell<Vec<MediaItem>>,
    filter: RefCell<SearchFilter>,
    filter_enabled: Cell<bool>,
    selection: RefCell<Selection>,
    thumbnails: RefCell<HashMap<String, Image>>,
    requested: RefCell<HashSet<String>>,
    visible: Cell<(usize, usize)>,
    justified_width: Cell<f32>,
    justified_target_h: Cell<f32>,
    masonry_width: Cell<f32>,
    masonry_col_w: Cell<f32>,
    masonry_view_top: Cell<f32>,
    masonry_view_h: Cell<f32>,
    masonry_show_labels: Cell<bool>,
    masonry_layout: RefCell<origiri::layout::MasonryLayout>,
    cell_model: Rc<VecModel<CollectionItem>>,
    row_model: Rc<VecModel<JustifiedRow>>,
    masonry_model: Rc<VecModel<MasonryPlacement>>,
    index: IndexService,
    app: slint::Weak<AppWindow>,
    on_select: Box<dyn Fn(Option<PathBuf>)>,
    on_open: Box<dyn Fn(PathBuf)>,
}

thread_local! {
    static INSTANCE: RefCell<Weak<CollectionsBinding>> = const { RefCell::new(Weak::new()) };
}

fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.trim().strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

impl CollectionsBinding {
    pub fn install(
        app: &AppWindow,
        index: IndexService,
        on_select: impl Fn(Option<PathBuf>) + 'static,
        on_open: impl Fn(PathBuf) + 'static,
    ) -> Rc<Self> {
        let cell_model = Rc::new(VecModel::default());
        let row_model = Rc::new(VecModel::default());
        let masonry_model = Rc::new(VecModel::default());
        let this = Rc::new(Self {
            vault_root: RefCell::new(None),
            items: RefCell::new(Vec::new()),
            filter: RefCell::new(SearchFilter::default()),
            filter_enabled: Cell::new(false),
            selection: RefCell::new(Selection::default()),
            thumbnails: RefCell::new(HashMap::new()),
            requested: RefCell::new(HashSet::new()),
            visible: Cell::new((0, 0)),
            justified_width: Cell::new(800.0),
            justified_target_h: Cell::new(160.0),
            masonry_width: Cell::new(800.0),
            masonry_col_w: Cell::new(160.0),
            masonry_view_top: Cell::new(0.0),
            masonry_view_h: Cell::new(600.0),
            masonry_show_labels: Cell::new(false),
            masonry_layout: RefCell::new(origiri::layout::MasonryLayout::default()),
            cell_model: cell_model.clone(),
            row_model: row_model.clone(),
            masonry_model: masonry_model.clone(),
            index,
            app: app.as_weak(),
            on_select: Box::new(on_select),
            on_open: Box::new(on_open),
        });
        INSTANCE.with(|i| *i.borrow_mut() = Rc::downgrade(&this));

        let s = app.global::<CollectionsState>();
        s.set_cells(ModelRc::from(cell_model));
        s.set_justified_rows(ModelRc::from(row_model));
        s.set_masonry_placements(ModelRc::from(masonry_model));

        macro_rules! on {
            ($setter:ident, |$this:ident $(, $arg:ident)*| $body:block) => {{
                let $this = this.clone();
                s.$setter(move |$($arg),*| $body);
            }};
        }

        on!(on_set_mode, |t, mode| {
            if let Some(app) = t.app.upgrade() {
                app.global::<CollectionsState>().set_mode(mode.clone());
            }
            if mode == "masonry" {
                t.repack_masonry();
            } else {
                t.repack_justified();
            }
        });
        on!(on_set_show_labels, |t, show| {
            t.masonry_show_labels.set(show);
            if let Some(app) = t.app.upgrade() {
                app.global::<CollectionsState>().set_show_labels(show);
            }
            t.repack_masonry();
        });
        on!(on_relayout_justified, |t, w, h| {
            if w > 1.0 {
                t.justified_width.set(w);
            }
            if h > 1.0 {
                t.justified_target_h.set(h);
            }
            t.repack_justified();
        });
        on!(on_relayout_masonry, |t, w, col_w| {
            if w > 1.0 {
                t.masonry_width.set(w);
            }
            if col_w > 1.0 {
                t.masonry_col_w.set(col_w);
            }
            t.repack_masonry();
        });
        on!(on_masonry_viewport_changed, |t, top, h| {
            t.masonry_view_top.set(top.max(0.0));
            if h > 1.0 {
                t.masonry_view_h.set(h);
            }
            t.update_masonry_window();
        });
        on!(on_toggle_filter_enabled, |t, on| {
            t.filter_enabled.set(on);
            if let Some(app) = t.app.upgrade() {
                app.global::<CollectionsState>().set_filter_enabled(on);
            }
            t.reload();
        });
        on!(on_query_changed, |t, q| {
            t.filter.borrow_mut().query = q.to_string();
            t.reload();
        });
        on!(on_set_min_rating, |t, r| {
            let min = if r <= 0 { None } else { Some(r.min(5) as u8) };
            t.filter.borrow_mut().min_rating = min;
            t.filter_enabled.set(true);
            if let Some(app) = t.app.upgrade() {
                let s = app.global::<CollectionsState>();
                s.set_min_rating(r.max(0));
                s.set_filter_enabled(true);
            }
            t.reload();
        });
        on!(on_toggle_uncategorized, |t| {
            let next = {
                let mut f = t.filter.borrow_mut();
                f.uncategorized_only = !f.uncategorized_only;
                f.uncategorized_only
            };
            t.filter_enabled.set(true);
            if let Some(app) = t.app.upgrade() {
                let s = app.global::<CollectionsState>();
                s.set_uncategorized_only(next);
                s.set_filter_enabled(true);
            }
            t.reload();
        });
        on!(on_clear_color_filter, |t| {
            t.filter.borrow_mut().color = None;
            if let Some(app) = t.app.upgrade() {
                app.global::<CollectionsState>()
                    .set_filter_color_hex("".into());
            }
            t.reload();
        });
        on!(on_refresh, |t| {
            t.rescan_vault();
        });
        on!(on_visible_range, |t, first, last| {
            t.visible.set((first.max(0) as usize, last.max(0) as usize));
            t.request_thumbnails();
        });
        on!(on_press, |t, i| {
            let idx = i.max(0) as usize;
            let paths = t.all_paths();
            if let Some(p) = paths.get(idx)
                && !t.selection.borrow().is_selected(p)
            {
                t.selection.borrow_mut().select_only(p);
                t.push();
            }
        });
        on!(on_click, |t, i, ctrl, shift| {
            let idx = i.max(0) as usize;
            let paths = t.all_paths();
            let clicked = paths.get(idx).cloned();
            if let Some(ref p) = clicked {
                let mut sel = t.selection.borrow_mut();
                if shift {
                    sel.select_range(&paths, p, ctrl);
                } else if ctrl {
                    sel.toggle(p);
                } else {
                    sel.select_only(p);
                }
                drop(sel);
                t.push();
            }
            (t.on_select)(clicked.map(PathBuf::from));
        });
        on!(on_open, |t, i| {
            let idx = i.max(0) as usize;
            if let Some(p) = t.items.borrow().get(idx).map(|x| PathBuf::from(&x.path)) {
                (t.on_open)(p);
            }
        });
        on!(on_background_click, |t| {
            t.selection.borrow_mut().clear();
            t.push();
            (t.on_select)(None);
        });
        on!(on_marquee_started, |t| {
            t.selection.borrow_mut().begin_marquee();
        });
        on!(on_marquee_grid, |t, x, y, w, h, cols, cw, ch, additive| {
            let paths = t.all_paths();
            let hits = select_grid_in_rect(
                x as f64,
                y as f64,
                w as f64,
                h as f64,
                cols,
                cw as f64,
                ch as f64,
                paths.len(),
            );
            let picked: HashSet<String> =
                hits.into_iter().filter_map(|i| paths.get(i).cloned()).collect();
            let mut sel = t.selection.borrow_mut();
            if additive {
                sel.union_with_marquee_base(picked);
            } else {
                sel.replace_with(picked);
            }
            drop(sel);
            t.push();
        });

        this
    }

    pub fn set_vault(self: &Rc<Self>, root: Option<PathBuf>) {
        *self.vault_root.borrow_mut() = root.clone();
        self.thumbnails.borrow_mut().clear();
        self.requested.borrow_mut().clear();
        self.selection.borrow_mut().clear();
        *self.filter.borrow_mut() = SearchFilter::default();
        self.filter_enabled.set(false);

        if let Some(app) = self.app.upgrade() {
            let s = app.global::<CollectionsState>();
            s.set_has_vault(root.is_some());
            s.set_filter_enabled(false);
            s.set_query("".into());
            s.set_min_rating(0);
            s.set_uncategorized_only(false);
            s.set_filter_color_hex("".into());
        }

        if let Some(vault_root) = root {
            self.reload();
            self.rescan_vault_path(vault_root);
        } else {
            self.items.borrow_mut().clear();
            self.push();
            self.repack_justified();
            self.repack_masonry();
        }
    }

    pub fn filter_by_hex(self: &Rc<Self>, hex: &str) {
        let Some((r, g, b)) = parse_hex_rgb(hex) else {
            return;
        };
        self.filter.borrow_mut().color = Some((r, g, b, 0.22));
        self.filter_enabled.set(true);
        if let Some(app) = self.app.upgrade() {
            let s = app.global::<CollectionsState>();
            s.set_filter_color(Color::from_rgb_u8(r, g, b));
            s.set_filter_color_hex(hex.into());
            s.set_filter_enabled(true);
        }
        self.reload();
    }

    pub fn reload(self: &Rc<Self>) {
        if self.vault_root.borrow().is_none() {
            return;
        }
        let f = if self.filter_enabled.get() {
            self.filter.borrow().clone()
        } else {
            SearchFilter {
                query: self.filter.borrow().query.clone(),
                ..Default::default()
            }
        };
        let results = self.index.query(&f);
        *self.items.borrow_mut() = results;
        self.request_thumbnails();
        self.push();
        self.repack_justified();
        self.repack_masonry();
    }

    fn rescan_vault(self: &Rc<Self>) {
        let Some(root) = self.vault_root.borrow().clone() else {
            return;
        };
        self.rescan_vault_path(root);
    }

    fn rescan_vault_path(self: &Rc<Self>, root: PathBuf) {
        if let Some(app) = self.app.upgrade() {
            app.global::<CollectionsState>().set_loading(true);
        }
        self.index.index_vault_async(root, || {
            let _ = slint::invoke_from_event_loop(|| {
                if let Some(this) = INSTANCE.with(|i| i.borrow().upgrade()) {
                    if let Some(app) = this.app.upgrade() {
                        app.global::<CollectionsState>().set_loading(false);
                    }
                    this.reload();
                }
            });
        });
    }

    fn all_paths(&self) -> Vec<String> {
        self.items.borrow().iter().map(|i| i.path.clone()).collect()
    }

    fn request_thumbnails(self: &Rc<Self>) {
        let (first, last) = self.visible.get();
        let paths = self.all_paths();
        let window = thumbs::tile_window(first, last, paths.len());

        let keep: HashSet<&String> = paths
            .iter()
            .enumerate()
            .filter(|(i, _)| window.keep.contains(i))
            .map(|(_, p)| p)
            .collect();
        self.thumbnails.borrow_mut().retain(|p, _| keep.contains(p));
        self.requested.borrow_mut().retain(|p| keep.contains(p));

        let centre = (first + last) / 2;
        let mut wanted: Vec<(usize, String)> = {
            let mut requested = self.requested.borrow_mut();
            paths
                .iter()
                .enumerate()
                .filter(|(i, _)| window.load.contains(i))
                .filter(|(_, p)| requested.insert((*p).clone()))
                .map(|(i, p)| (i, p.clone()))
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

    fn push(&self) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let items = self.items.borrow();
        let sel = self.selection.borrow();
        let thumbs = self.thumbnails.borrow();

        let cells: Vec<CollectionItem> = items
            .iter()
            .map(|item| {
                let name = Path::new(&item.path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| item.path.clone());
                let thumb = thumbs.get(&item.path).cloned();
                let aspect_ratio = match (item.width, item.height) {
                    (Some(w), Some(h)) if h > 0 => w as f32 / h as f32,
                    _ => 1.0,
                };
                CollectionItem {
                    id: item.path.as_str().into(),
                    label: name.into(),
                    has_thumbnail: thumb.is_some(),
                    thumbnail: thumb.unwrap_or_default(),
                    aspect_ratio,
                    selected: sel.is_selected(&item.path),
                    ..Default::default()
                }
            })
            .collect();

        let s = app.global::<CollectionsState>();
        s.set_count_text(format!("{} items", items.len()).into());
        drop(items);
        origiri::sync_vec_model!(self.cell_model, cells);
    }

    fn repack_justified(&self) {
        let items = self.items.borrow();
        let ars: Vec<f32> = items
            .iter()
            .map(|item| match (item.width, item.height) {
                (Some(w), Some(h)) if h > 0 => w as f32 / h as f32,
                _ => 1.0,
            })
            .collect();
        let packed = origiri::layout::pack_justified_rows(
            &ars,
            self.justified_width.get(),
            self.justified_target_h.get(),
            6.0,
        );
        let rows: Vec<JustifiedRow> = packed
            .into_iter()
            .map(|r| JustifiedRow {
                start_index: r.start_index as i32,
                count: r.count as i32,
                height: r.height,
            })
            .collect();
        origiri::sync_vec_model!(self.row_model, rows);
    }

    fn repack_masonry(self: &Rc<Self>) {
        let items = self.items.borrow();
        let ars: Vec<f32> = items
            .iter()
            .map(|item| match (item.width, item.height) {
                (Some(w), Some(h)) if h > 0 => w as f32 / h as f32,
                _ => 1.0,
            })
            .collect();
        drop(items);

        let layout = origiri::layout::pack_masonry_items(
            &ars,
            self.masonry_width.get(),
            self.masonry_col_w.get(),
            6.0,
            self.masonry_show_labels.get(),
            22.0,
        );
        let total_h = layout.total_height;
        *self.masonry_layout.borrow_mut() = layout;
        if let Some(app) = self.app.upgrade() {
            app.global::<CollectionsState>()
                .set_masonry_total_height(total_h);
        }
        self.update_masonry_window();
    }

    fn update_masonry_window(self: &Rc<Self>) {
        let win = self.masonry_layout.borrow().visible_window(
            self.masonry_view_top.get(),
            self.masonry_view_h.get(),
            320.0,
        );
        let mut min_idx = usize::MAX;
        let mut max_idx = 0usize;
        let placements: Vec<MasonryPlacement> = win
            .into_iter()
            .map(|p| {
                min_idx = min_idx.min(p.index);
                max_idx = max_idx.max(p.index);
                MasonryPlacement {
                    index: p.index as i32,
                    x: p.x,
                    y: p.y,
                    width: p.width,
                    height: p.height,
                }
            })
            .collect();
        origiri::sync_vec_model!(self.masonry_model, placements);
        if min_idx <= max_idx {
            self.visible.set((min_idx, max_idx));
            self.request_thumbnails();
        }
    }
}
