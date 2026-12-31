//! Wires `mumeum-preview` to `PreviewState` with background-thread image decoding.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use mumeum_preview::media::{self, MediaKind};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use crate::{AppWindow, PreviewState};

const MAX_EDGE: u32 = 4096;

pub struct PreviewBinding {
    file: RefCell<Option<(PathBuf, MediaKind)>>,
    generation: Cell<u64>,
    app: slint::Weak<AppWindow>,
}

thread_local! {
    static INSTANCE: RefCell<Weak<PreviewBinding>> = const { RefCell::new(Weak::new()) };
}

impl PreviewBinding {
    pub fn install(app: &AppWindow) -> Rc<Self> {
        let this = Rc::new(Self {
            file: RefCell::new(None),
            generation: Cell::new(0),
            app: app.as_weak(),
        });
        INSTANCE.with(|i| *i.borrow_mut() = Rc::downgrade(&this));
        let state = app.global::<PreviewState>();
        {
            let this = this.clone();
            state.on_pick(move || {
                let extensions = media::picker_extensions();
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Media", &extensions)
                    .pick_file()
                {
                    this.open(path);
                }
            });
        }
        {
            let weak = app.as_weak();
            state.on_dismiss_error(move || {
                if let Some(app) = weak.upgrade() {
                    app.global::<PreviewState>().set_error("".into());
                }
            });
        }
        this
    }

    pub fn open(&self, path: PathBuf) {
        let Some(kind) = media::kind_of(&path) else {
            return;
        };
        let gen_id = self.generation.get().wrapping_add(1);
        self.generation.set(gen_id);
        *self.file.borrow_mut() = Some((path.clone(), kind));

        let Some(app) = self.app.upgrade() else {
            return;
        };
        let state = app.global::<PreviewState>();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        state.set_has_file(true);
        state.set_file_name(name.into());
        state.set_info(media::describe(&path).into());
        state.set_error("".into());
        state.set_mode("preview".into());

        match kind {
            MediaKind::Video => {
                state.set_kind("video".into());
                state.set_has_picture(false);
                state.set_picture(Image::default());
                state.set_loading(false);
            }
            MediaKind::Image => {
                state.set_kind("image".into());
                state.set_has_picture(false);
                state.set_picture(Image::default());
                state.set_loading(true);
                std::thread::spawn(move || {
                    let result = decode_preview(&path);
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(this) = INSTANCE.with(|i| i.borrow().upgrade()) else {
                            return;
                        };
                        if this.generation.get() != gen_id {
                            return;
                        }
                        let Some(app) = this.app.upgrade() else {
                            return;
                        };
                        let state = app.global::<PreviewState>();
                        state.set_loading(false);
                        match result {
                            Ok((buf, w, h)) => {
                                state.set_picture(Image::from_rgba8(buf));
                                state.set_has_picture(true);
                                state.set_info(format!("{w} × {h} · {}", media::describe(&path)).into());
                            }
                            Err(err) => {
                                state.set_error(err.into());
                            }
                        }
                    });
                });
            }
        }
    }
}

fn decode_preview(path: &PathBuf) -> Result<(SharedPixelBuffer<Rgba8Pixel>, u32, u32), String> {
    let img = image::open(path).map_err(|e| format!("Failed to load image: {e}"))?;
    let orig_w = img.width();
    let orig_h = img.height();
    let img = if orig_w.max(orig_h) > MAX_EDGE {
        img.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let buf = SharedPixelBuffer::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height());
    Ok((buf, orig_w, orig_h))
}
