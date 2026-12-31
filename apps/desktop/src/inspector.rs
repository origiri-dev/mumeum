//! Wires `mumeum-index` metadata and annotations to `InspectorState`.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};

use crate::index_service::IndexService;
use crate::{AppWindow, InspectorColor, InspectorState};

pub struct InspectorBinding {
    current: RefCell<Option<PathBuf>>,
    index: IndexService,
    app: slint::Weak<AppWindow>,
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

impl InspectorBinding {
    pub fn install(app: &AppWindow, index: IndexService) -> Rc<Self> {
        let this = Rc::new(Self {
            current: RefCell::new(None),
            index,
            app: app.as_weak(),
        });

        let state = app.global::<InspectorState>();
        {
            let this = this.clone();
            state.on_set_rating(move |rating| {
                let Some(path) = this.current.borrow().clone() else {
                    return;
                };
                this.index.set_rating(&path, rating.max(0) as u8);
                this.refresh();
            });
        }
        {
            let this = this.clone();
            state.on_add_tag(move |tag| {
                let Some(path) = this.current.borrow().clone() else {
                    return;
                };
                this.index.add_tag(&path, tag.as_str());
                this.refresh();
            });
        }
        {
            let this = this.clone();
            state.on_remove_tag(move |tag| {
                let Some(path) = this.current.borrow().clone() else {
                    return;
                };
                this.index.remove_tag(&path, tag.as_str());
                this.refresh();
            });
        }
        {
            let this = this.clone();
            state.on_set_url(move |url| {
                if let Some(path) = this.current.borrow().clone() {
                    this.index.set_url(&path, url.as_str());
                }
            });
        }
        {
            let this = this.clone();
            state.on_set_memo(move |memo| {
                if let Some(path) = this.current.borrow().clone() {
                    this.index.set_memo(&path, memo.as_str());
                }
            });
        }

        this
    }

    pub fn inspect(&self, path: PathBuf) {
        if path.is_dir() {
            return;
        }
        *self.current.borrow_mut() = Some(path);
        self.refresh();
    }

    pub fn refresh_if_current(&self, path: &Path) {
        let matches = self
            .current
            .borrow()
            .as_ref()
            .is_some_and(|cur| cur == path);
        if matches {
            self.refresh();
        }
    }

    pub fn clear(&self) {
        *self.current.borrow_mut() = None;
        if let Some(app) = self.app.upgrade() {
            app.global::<InspectorState>().set_has_item(false);
        }
    }

    fn refresh(&self) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let Some(path) = self.current.borrow().clone() else {
            app.global::<InspectorState>().set_has_item(false);
            return;
        };

        let s = app.global::<InspectorState>();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        s.set_has_item(true);
        s.set_file_name(name.into());
        s.set_path(path.to_string_lossy().as_ref().into());

        if let Some(item) = self.index.get_item(&path) {
            let dims = match (item.width, item.height) {
                (Some(w), Some(h)) => format!("{w} × {h}"),
                _ => String::new(),
            };
            s.set_dimensions(dims.into());
            s.set_file_size(format_bytes(item.size).into());
            s.set_format(
                item.format
                    .map(|f| f.to_uppercase())
                    .unwrap_or_default()
                    .into(),
            );
            s.set_rating(item.rating as i32);
            s.set_url(item.url.into());
            s.set_memo(item.memo.into());

            let tags: Vec<SharedString> = item.tags.into_iter().map(SharedString::from).collect();
            s.set_tags(ModelRc::new(VecModel::from(tags)));

            let colors: Vec<InspectorColor> = item
                .colors
                .into_iter()
                .map(|c| InspectorColor {
                    color: Color::from_rgb_u8(c.r, c.g, c.b),
                    hex: format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b).into(),
                    ratio: c.ratio,
                })
                .collect();
            s.set_colors(ModelRc::new(VecModel::from(colors)));
        } else {
            let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_uppercase())
                .unwrap_or_default();
            s.set_dimensions("".into());
            s.set_file_size(format_bytes(size).into());
            s.set_format(ext.into());
            s.set_rating(0);
            s.set_url("".into());
            s.set_memo("".into());
            s.set_tags(ModelRc::new(VecModel::default()));
            s.set_colors(ModelRc::new(VecModel::default()));
        }
    }
}
