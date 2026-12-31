pub mod remote;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, mpsc::{self, Sender}};
use std::thread;

use mumeum_collections::{CollectionCatalog, parse_hex_rgb};
use mumeum_explorer::model::{Activation, Explorer};
use mumeum_index::{SearchFilter, ThumbnailCache};
use mumeum_preview::media::{self, MediaKind};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use tomet_auth::{AuthScope, ExposeSecret, SecretStore, SecretString};

use crate::remote::{
    MobileSecretStore, RemoteEvent, RemoteWorker, WebDavProfile, dir_size_bytes, disk_cache_path,
    load_saved_profile, save_profile,
};

thread_local! {
    static REMOTE_EVENT_HANDLER: RefCell<Option<Box<dyn FnMut(RemoteEvent)>>> = RefCell::new(None);
    static THUMB_EVENT_HANDLER: RefCell<Option<Box<dyn FnMut(String, u32, u32, Vec<u8>)>>> = RefCell::new(None);
    static SCAN_EVENT_HANDLER: RefCell<Option<Box<dyn FnMut(usize)>>> = RefCell::new(None);
    static PREVIEW_EVENT_HANDLER: RefCell<Option<Box<dyn FnMut(PreviewPayload)>>> = RefCell::new(None);
}

static INSETS_APP_WEAK: Mutex<Option<slint::Weak<AppWindow>>> = Mutex::new(None);

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "C" fn Java_com_mumeum_mobile_MainActivity_nativeOnInsetsChanged(
    _env: *mut std::ffi::c_void,
    _cls: *mut std::ffi::c_void,
    top_dp: f32,
    bottom_dp: f32,
    ime_dp: f32,
) {
    if let Ok(guard) = INSETS_APP_WEAK.lock()
        && let Some(weak) = guard.as_ref().cloned()
    {
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(app) = weak.upgrade() {
                app.set_native_inset_top(top_dp);
                app.set_native_inset_bottom(bottom_dp);
                app.set_native_keyboard(ime_dp);
            }
        });
    }
}

slint::include_modules!();

enum PreviewContent {
    Image { w: u32, h: u32, rgba: Vec<u8> },
    Text(String),
}

struct PreviewPayload {
    path: String,
    name: String,
    meta: String,
    content: PreviewContent,
}

enum PreviewCmd {
    LocalFile { path: PathBuf, name: String },
    Bytes { path: String, name: String, data: Vec<u8> },
}

struct PreviewWorker {
    tx: Sender<PreviewCmd>,
}

impl PreviewWorker {
    fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<PreviewCmd>();
        thread::spawn(move || {
            while let Ok(cmd) = rx.recv() {
                let (path_str, name, bytes) = match cmd {
                    PreviewCmd::LocalFile { path, name } => {
                        let Ok(bytes) = std::fs::read(&path) else {
                            continue;
                        };
                        (path.to_string_lossy().into_owned(), name, bytes)
                    }
                    PreviewCmd::Bytes { path, name, data } => (path, name, data),
                };

                let size_str = media::format_size(bytes.len() as u64);
                let payload = if let Ok(img) = image::load_from_memory(&bytes) {
                    let orig_w = img.width();
                    let orig_h = img.height();
                    let resized = if orig_w.max(orig_h) > 2048 {
                        img.thumbnail(2048, 2048)
                    } else {
                        img
                    };
                    let rgba = resized.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    PreviewPayload {
                        path: path_str,
                        name,
                        meta: format!("{orig_w} × {orig_h} · {size_str}"),
                        content: PreviewContent::Image {
                            w,
                            h,
                            rgba: rgba.into_raw(),
                        },
                    }
                } else {
                    PreviewPayload {
                        path: path_str,
                        name,
                        meta: size_str,
                        content: PreviewContent::Text(String::from_utf8_lossy(&bytes).into_owned()),
                    }
                };

                let _ = slint::invoke_from_event_loop(move || {
                    PREVIEW_EVENT_HANDLER.with(|slot| {
                        if let Some(handler) = slot.borrow_mut().as_mut() {
                            handler(payload);
                        }
                    });
                });
            }
        });
        Self { tx }
    }

    fn open_local(&self, path: PathBuf, name: String) {
        let _ = self.tx.send(PreviewCmd::LocalFile { path, name });
    }

    fn open_bytes(&self, path: String, name: String, data: Vec<u8>) {
        let _ = self.tx.send(PreviewCmd::Bytes { path, name, data });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceMode {
    Local,
    Remote,
}

#[derive(Clone)]
struct ThumbJob {
    key: String,
    path: PathBuf,
    index: usize,
    generation: u64,
}

struct ThumbQueueState {
    generation: u64,
    visible_range: (usize, usize),
    pending: Vec<ThumbJob>,
}

/// Priority thumbnail worker that processes only jobs inside the current viewport
/// (closest to center first) and drops stale or off-screen jobs before decoding.
struct ThumbWorker {
    shared: Arc<(Mutex<ThumbQueueState>, Condvar)>,
}

impl ThumbWorker {
    fn spawn(thumbs_dir: PathBuf) -> Self {
        let shared = Arc::new((
            Mutex::new(ThumbQueueState {
                generation: 0,
                visible_range: (0, 24),
                pending: Vec::new(),
            }),
            Condvar::new(),
        ));
        let worker_shared = shared.clone();
        thread::spawn(move || {
            let cache = ThumbnailCache::new(thumbs_dir);
            let (lock, cvar) = &*worker_shared;
            loop {
                let job = {
                    let mut state = lock.lock().expect("thumb queue lock");
                    loop {
                        let current_gen = state.generation;
                        let (vis_start, vis_end) = state.visible_range;
                        state
                            .pending
                            .retain(|j| j.generation == current_gen && j.index >= vis_start && j.index < vis_end);
                        if !state.pending.is_empty() {
                            let center = (vis_start + vis_end) / 2;
                            let best_idx = state
                                .pending
                                .iter()
                                .enumerate()
                                .min_by_key(|(_, j)| j.index.abs_diff(center))
                                .map(|(i, _)| i)
                                .unwrap();
                            break state.pending.swap_remove(best_idx);
                        }
                        state = cvar.wait(state).expect("thumb queue condvar");
                    }
                };

                if let Some((w, h, rgba)) = decode_thumbnail_rgba(&cache, &job.path) {
                    let key = job.key;
                    let _ = slint::invoke_from_event_loop(move || {
                        THUMB_EVENT_HANDLER.with(|slot| {
                            if let Some(handler) = slot.borrow_mut().as_mut() {
                                handler(key, w, h, rgba);
                            }
                        });
                    });
                }
            }
        });
        Self { shared }
    }

    fn reset_generation(&self, visible_range: (usize, usize)) -> u64 {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().expect("thumb queue lock");
        state.generation = state.generation.wrapping_add(1);
        state.visible_range = visible_range;
        state.pending.clear();
        cvar.notify_one();
        state.generation
    }

    fn update_visible_and_enqueue(
        &self,
        visible_range: (usize, usize),
        jobs: Vec<(String, PathBuf, usize)>,
    ) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().expect("thumb queue lock");
        state.visible_range = visible_range;
        let current_gen = state.generation;
        for (key, path, index) in jobs {
            if !state
                .pending
                .iter()
                .any(|j| j.generation == current_gen && j.key == key)
            {
                state.pending.push(ThumbJob {
                    key,
                    path,
                    index,
                    generation: current_gen,
                });
            }
        }
        cvar.notify_one();
    }
}

struct Session {
    mode: SourceMode,
    root_dir: PathBuf,
    data_dir: PathBuf,
    explorer: Explorer,
    catalog: CollectionCatalog,
    worker: RemoteWorker,
    thumb_worker: ThumbWorker,
    preview_worker: PreviewWorker,
    remote_connected: bool,
    has_tomet_index: bool,
    remote_dir: String,
    remote_entries: Vec<tomet_remote::RemoteDirEntry>,
    entry_indices: HashMap<String, usize>,
    collection_indices: HashMap<String, usize>,
    thumbs: HashMap<String, Image>,
    current_file: Option<String>,
    pending_action_path: Option<String>,
}

fn color(c: origiri_theme::Rgba) -> slint::Color {
    slint::Color::from_argb_u8(c.a, c.r, c.g, c.b)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct AppearanceSettings {
    theme_mode: i32,
    material_variant: i32,
    seed_hex: String,
    use_wallpaper_seed: bool,
    ui_scale_index: i32,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme_mode: 0,
            material_variant: 0,
            seed_hex: "#6750A4".to_string(),
            use_wallpaper_seed: cfg!(target_os = "android"),
            ui_scale_index: 1,
        }
    }
}

fn load_appearance(path: &Path) -> AppearanceSettings {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_appearance(path: &Path, settings: &AppearanceSettings) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(settings) {
        let _ = std::fs::write(path, bytes);
    }
}

fn ui_scale_for_index(idx: i32) -> f32 {
    match idx {
        0 => 0.85,
        2 => 1.15,
        3 => 1.3,
        _ => 1.0,
    }
}

fn apply_theme(app: &AppWindow, appearance: &AppearanceSettings) {
    let env = origiri_theme::Environment::default();
    let color_scheme = match appearance.theme_mode {
        1 => origiri_theme::ColorScheme::Light,
        2 => origiri_theme::ColorScheme::Dark,
        _ => {
            if cfg!(target_os = "android") {
                if origiri_android::system_ui::is_system_dark_theme() {
                    origiri_theme::ColorScheme::Dark
                } else {
                    origiri_theme::ColorScheme::Light
                }
            } else {
                env.system.color_scheme
            }
        }
    };
    let variant = match appearance.material_variant {
        1 => origiri_theme::MaterialVariant::Expressive,
        2 => origiri_theme::MaterialVariant::Vivid,
        3 => origiri_theme::MaterialVariant::Monochrome,
        _ => origiri_theme::MaterialVariant::TonalSpot,
    };
    let (r, g, b) = if appearance.use_wallpaper_seed {
        origiri_android::system_ui::wallpaper_seed_color().map(|argb| {
            (
                ((argb >> 16) & 0xff) as u8,
                ((argb >> 8) & 0xff) as u8,
                (argb & 0xff) as u8,
            )
        })
    } else {
        None
    }
    .or_else(|| parse_hex_rgb(&appearance.seed_hex))
    .unwrap_or((0x67, 0x50, 0xa4));

    let mut look = origiri_theme::MaterialLook::default();
    look.seed.r = r;
    look.seed.g = g;
    look.seed.b = b;
    look.color_scheme = color_scheme;
    look.variant = variant;

    let settings = origiri_theme::ThemeSettings {
        look: origiri_theme::Look::Fixed(origiri_theme::Coloring::Material(look)),
        ..Default::default()
    };
    let theme = origiri_theme::resolve(&settings, &env);
    origiri_mobile::push_mobile_color_tokens!(
        app.global::<ThemeColors>(),
        app.global::<Theme>(),
        theme.colors,
        color
    );
    app.global::<Metrics>()
        .set_ui_scale(ui_scale_for_index(appearance.ui_scale_index));
    let bar_theme = if theme.colors.background.r < 128 {
        origiri_android::system_ui::SystemBarTheme::Dark
    } else {
        origiri_android::system_ui::SystemBarTheme::Light
    };
    origiri_android::system_ui::set_system_bar_theme(bar_theme);
}

fn decode_thumbnail_rgba(thumb_cache: &ThumbnailCache, path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    if let Ok(meta) = std::fs::metadata(path) {
        let mtime_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Ok((cached, maybe_img)) = thumb_cache.get_or_generate(path, mtime_secs, meta.len()) {
            let dyn_img = maybe_img.or_else(|| image::open(&cached.thumb_path).ok());
            if let Some(img) = dyn_img {
                let thumb = img.thumbnail(160, 160).to_rgba8();
                let (w, h) = thumb.dimensions();
                return Some((w, h, thumb.into_raw()));
            }
        }
    }
    let img = image::open(path).ok()?;
    let thumb = img.thumbnail(160, 160).to_rgba8();
    let (w, h) = thumb.dimensions();
    Some((w, h, thumb.into_raw()))
}

fn cached_thumb_only(s: &Session, key: &str) -> (Image, bool) {
    if let Some(cached) = s.thumbs.get(key) {
        (cached.clone(), true)
    } else {
        (Image::default(), false)
    }
}

/// Requests thumbnails only for `[start..end)` in the active model, prioritizing visible items.
fn request_thumbs_for_range(s: &mut Session, paths: &[String], start: usize, end: usize) {
    let cache_dir = s.data_dir.join("cache");
    let end = end.min(paths.len());
    let start = start.min(end);
    let mut local_jobs = Vec::new();
    let mut remote_jobs = Vec::new();
    for (offset, key) in paths[start..end].iter().enumerate() {
        let idx = start + offset;
        if s.thumbs.contains_key(key) {
            continue;
        }
        if media::kind_of(Path::new(key)) != Some(MediaKind::Image) {
            continue;
        }
        match s.mode {
            SourceMode::Local => {
                local_jobs.push((key.clone(), PathBuf::from(key), idx));
            }
            SourceMode::Remote => {
                let disk = disk_cache_path(&cache_dir, key);
                if disk.exists() {
                    local_jobs.push((key.clone(), disk, idx));
                } else {
                    remote_jobs.push((key.clone(), idx));
                }
            }
        }
    }
    if matches!(s.mode, SourceMode::Remote) {
        s.worker
            .update_prefetch_visible((start, end), remote_jobs, post_remote_event);
    }
    s.thumb_worker
        .update_visible_and_enqueue((start, end), local_jobs);
}

fn patch_model_at(model: &ModelRc<MobileEntry>, idx: usize, img: &Image, cached_flag: bool) {
    if let Some(mut row) = model.row_data(idx) {
        row.thumbnail = img.clone();
        row.has_thumbnail = true;
        if cached_flag {
            row.cached = true;
        }
        model.set_row_data(idx, row);
    }
}

fn update_cache_stats(app: &AppWindow, s: &Session) {
    let bytes =
        dir_size_bytes(&s.data_dir.join("cache")) + dir_size_bytes(&s.data_dir.join("thumbs"));
    app.set_cache_size_text(media::format_size(bytes).into());
}

fn sync_collections(app: &AppWindow, s: &mut Session) {
    let filter_idx = app.get_collection_filter();
    let raw_query = app.get_collection_query().to_string();
    let mut filter = SearchFilter::default();

    let trimmed = raw_query.trim();
    if let Some((r, g, b)) = parse_hex_rgb(trimmed) {
        filter.color = Some((r, g, b, 0.28));
    } else if !trimmed.is_empty() {
        filter.query = trimmed.to_string();
    }

    match filter_idx {
        1 => {
            filter.extensions = vec![
                "png".into(),
                "jpg".into(),
                "jpeg".into(),
                "webp".into(),
                "gif".into(),
                "bmp".into(),
            ];
        }
        2 => {
            filter.min_rating = Some(1);
        }
        3 => {
            filter.extensions = vec!["tmt".into(), "md".into(), "txt".into()];
        }
        _ => {}
    }

    let items = s.catalog.query(&filter).unwrap_or_default();
    app.set_collection_count_text(format!("{} items", items.len()).into());

    s.collection_indices.clear();
    let mut collection_rows = Vec::with_capacity(items.len());
    for (idx, item) in items.into_iter().enumerate() {
        let p = Path::new(&item.path);
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| item.path.clone());
        let kind = match media::kind_of(p) {
            Some(MediaKind::Image) => "image",
            Some(MediaKind::Video) => "video",
            None => "text",
        };
        let (thumbnail, has_thumbnail) = if kind == "image" {
            cached_thumb_only(s, &item.path)
        } else {
            (Image::default(), false)
        };
        let subtitle = match (item.width, item.height) {
            (Some(w), Some(h)) => format!("{w} × {h} · {}", media::format_size(item.size)),
            _ => media::format_size(item.size),
        };
        s.collection_indices.insert(item.path.clone(), idx);
        collection_rows.push(MobileEntry {
            name: name.into(),
            subtitle: subtitle.into(),
            path: item.path.into(),
            is_dir: false,
            cached: true,
            kind: kind.into(),
            rating: item.rating as i32,
            thumbnail,
            has_thumbnail,
        });
    }

    app.set_collection_entries(ModelRc::new(VecModel::from(collection_rows)));
}

fn sync_entries(app: &AppWindow, s: &mut Session) {
    s.thumb_worker.reset_generation((0, 24));
    s.worker.reset_prefetch_generation((0, 24));
    s.entry_indices.clear();
    let mut rows = Vec::new();
    let mut visible_paths = Vec::new();
    let cache_dir = s.data_dir.join("cache");

    let rated_map: HashMap<String, i32> = s
        .catalog
        .query(&SearchFilter {
            min_rating: Some(1),
            ..Default::default()
        })
        .unwrap_or_default()
        .into_iter()
        .map(|i| (i.path, i.rating as i32))
        .collect();

    match s.mode {
        SourceMode::Local => {
            let local_entries: Vec<(String, String, bool)> = s
                .explorer
                .entries()
                .iter()
                .map(|e| (e.name.clone(), e.path.clone(), e.is_dir))
                .collect();
            for (idx, (name, path, is_dir)) in local_entries.into_iter().enumerate() {
                let p = Path::new(&path);
                let kind = if is_dir {
                    "dir"
                } else {
                    match media::kind_of(p) {
                        Some(MediaKind::Image) => "image",
                        Some(MediaKind::Video) => "video",
                        None => "text",
                    }
                };
                let (thumbnail, has_thumbnail) = if is_dir || kind != "image" {
                    (Image::default(), false)
                } else {
                    cached_thumb_only(s, &path)
                };
                let subtitle = if is_dir {
                    "Folder".to_string()
                } else if kind == "image" {
                    "Image".to_string()
                } else if kind == "video" {
                    "Video".to_string()
                } else {
                    "Document".to_string()
                };
                let rating = if is_dir {
                    0
                } else {
                    rated_map.get(&path).copied().unwrap_or(0)
                };
                s.entry_indices.insert(path.clone(), idx);
                visible_paths.push(path.clone());
                rows.push(MobileEntry {
                    name: name.into(),
                    subtitle: subtitle.into(),
                    path: path.into(),
                    is_dir,
                    cached: true,
                    kind: kind.into(),
                    rating,
                    thumbnail,
                    has_thumbnail,
                });
            }
            app.set_current_path(s.explorer.current().into());
            app.set_can_go_up(s.explorer.can_go_up());
            app.set_source_label("Local".into());
        }
        SourceMode::Remote => {
            let remote_entries = s.remote_entries.clone();
            for (idx, e) in remote_entries.into_iter().enumerate() {
                let disk = disk_cache_path(&cache_dir, &e.path);
                let cached = !e.is_dir && disk.exists();
                let kind = if e.is_dir {
                    "dir"
                } else {
                    match media::kind_of(Path::new(&e.path)) {
                        Some(MediaKind::Image) => "image",
                        Some(MediaKind::Video) => "video",
                        None => "text",
                    }
                };
                let (thumbnail, has_thumbnail) = if cached && kind == "image" {
                    cached_thumb_only(s, &e.path)
                } else {
                    (Image::default(), false)
                };
                let subtitle = if e.is_dir {
                    "Remote Folder".to_string()
                } else if cached {
                    "Cached".to_string()
                } else {
                    "On-demand".to_string()
                };
                let rating = if cached {
                    rated_map
                        .get(&disk.to_string_lossy().into_owned())
                        .copied()
                        .unwrap_or(0)
                } else {
                    0
                };
                s.entry_indices.insert(e.path.clone(), idx);
                visible_paths.push(e.path.clone());
                rows.push(MobileEntry {
                    name: e.name.into(),
                    subtitle: subtitle.into(),
                    path: e.path.into(),
                    is_dir: e.is_dir,
                    cached,
                    kind: kind.into(),
                    rating,
                    thumbnail,
                    has_thumbnail,
                });
            }
            let display_path = if s.remote_dir.is_empty() {
                "/".to_string()
            } else {
                format!("/{}", s.remote_dir)
            };
            app.set_current_path(display_path.into());
            app.set_can_go_up(!s.remote_dir.is_empty());
            let index_badge = if s.has_tomet_index {
                "WebDAV (Indexed)"
            } else {
                "WebDAV"
            };
            app.set_source_label(index_badge.into());
        }
    }

    app.set_entries(ModelRc::new(VecModel::from(rows)));
    update_cache_stats(app, s);
    request_thumbs_for_range(s, &visible_paths, 0, 24);
}

fn spawn_background_scan(data_dir: PathBuf, scan_root: PathBuf) {
    thread::spawn(move || {
        if let Ok(mut cat) = CollectionCatalog::open_for_vault(&data_dir) {
            let added = cat.scan_dir(&scan_root);
            let _ = slint::invoke_from_event_loop(move || {
                SCAN_EVENT_HANDLER.with(|slot| {
                    if let Some(handler) = slot.borrow_mut().as_mut() {
                        handler(added);
                    }
                });
            });
        }
    });
}

fn begin_preview_loading(app: &AppWindow, name: &str) {
    app.set_preview_title(name.into());
    app.set_preview_meta("Loading...".into());
    app.set_preview_is_image(false);
    app.set_preview_text("".into());
    app.set_loading(true);
    app.set_preview_open(true);
}

fn post_remote_event(ev: RemoteEvent) {
    let _ = slint::invoke_from_event_loop(move || {
        REMOTE_EVENT_HANDLER.with(|slot| {
            if let Some(handler) = slot.borrow_mut().as_mut() {
                handler(ev);
            }
        });
    });
}

fn handle_remote_event(app: &AppWindow, session: &Rc<RefCell<Session>>, ev: RemoteEvent) {
    let mut s = session.borrow_mut();
    match ev {
        RemoteEvent::Connected {
            has_tomet_index,
            root_entries,
        } => {
            app.set_loading(false);
            s.remote_connected = true;
            s.has_tomet_index = has_tomet_index;
            s.remote_dir.clear();
            s.remote_entries = root_entries;
            s.mode = SourceMode::Remote;
            app.set_webdav_connected(true);
            app.set_active_tab(0);
            app.set_status_message(
                if has_tomet_index {
                    "Connected (WebDAV + .tomet/index)"
                } else {
                    "Connected (WebDAV)"
                }
                .into(),
            );
            sync_entries(app, &mut s);
            sync_collections(app, &mut s);
        }
        RemoteEvent::DirListed { dir, entries } => {
            app.set_loading(false);
            s.remote_dir = dir;
            s.remote_entries = entries;
            app.set_status_message("".into());
            sync_entries(app, &mut s);
        }
        RemoteEvent::ThumbPrefetched { path } => {
            let disk = disk_cache_path(&s.data_dir.join("cache"), &path);
            let _ = s.catalog.index_file(&disk);
            if let Some(&idx) = s.entry_indices.get(&path) {
                s.thumb_worker
                    .update_visible_and_enqueue((idx, idx + 1), vec![(path, disk, idx)]);
            }
            update_cache_stats(app, &s);
        }
        RemoteEvent::FileFetched { path, name, data } => {
            let disk = disk_cache_path(&s.data_dir.join("cache"), &path);
            let _ = s.catalog.index_file(&disk);
            s.current_file = Some(path.clone());
            begin_preview_loading(app, &name);
            s.preview_worker.open_bytes(path, name, data);
            app.set_status_message("".into());
            update_cache_stats(app, &s);
        }
        RemoteEvent::FileSaved { path, created, dir } => {
            app.set_loading(false);
            app.set_status_message(
                if created {
                    format!("Created {path}")
                } else {
                    "Saved to WebDAV".to_string()
                }
                .into(),
            );
            if created {
                app.set_loading(true);
                s.worker.list_dir(dir, post_remote_event);
            }
        }
        RemoteEvent::FileDeleted { dir } => {
            app.set_loading(false);
            app.set_status_message("Deleted".into());
            app.set_loading(true);
            s.worker.list_dir(dir, post_remote_event);
        }
        RemoteEvent::Disconnected => {
            app.set_loading(false);
            s.remote_connected = false;
            s.has_tomet_index = false;
            s.remote_entries.clear();
            s.remote_dir.clear();
            s.mode = SourceMode::Local;
            app.set_webdav_connected(false);
            app.set_status_message("Disconnected".into());
            sync_entries(app, &mut s);
            sync_collections(app, &mut s);
        }
        RemoteEvent::Error(msg) => {
            app.set_loading(false);
            app.set_status_message(msg.into());
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Reject);
        }
    }
}

fn request_remote_dir(app: &AppWindow, session: &Rc<RefCell<Session>>, dir: String) {
    app.set_loading(true);
    session.borrow().worker.list_dir(dir, post_remote_event);
}

/// Runs the mobile application on desktop preview or mobile targets.
pub fn run(root_dir: PathBuf) -> anyhow::Result<()> {
    let data_dir = root_dir.join(".mumeum-mobile");
    let config_path = data_dir.join("webdav.json");
    let secret_store = MobileSecretStore::for_app(data_dir.join("secrets"));
    let worker = RemoteWorker::spawn(secret_store.clone());
    let thumb_worker = ThumbWorker::spawn(data_dir.join("thumbs"));
    let preview_worker = PreviewWorker::spawn();
    let catalog = CollectionCatalog::open_for_vault(&data_dir)?;

    let root_str = root_dir.to_string_lossy().to_string();
    let explorer = Explorer::unrestricted(&root_str);

    let app = AppWindow::new()?;
    if let Ok(mut guard) = INSETS_APP_WEAK.lock() {
        *guard = Some(app.as_weak());
    }
    let initial_insets = origiri_android::insets::current();
    app.set_native_inset_top(initial_insets.top_dp);
    app.set_native_inset_bottom(initial_insets.bottom_dp);
    app.set_native_keyboard(initial_insets.ime_dp);

    let appearance_path = data_dir.join("appearance.json");
    let appearance = load_appearance(&appearance_path);
    app.set_theme_mode_index(appearance.theme_mode);
    app.set_material_variant_index(appearance.material_variant);
    app.set_seed_hex(appearance.seed_hex.clone().into());
    app.set_use_wallpaper_seed(appearance.use_wallpaper_seed);
    app.set_ui_scale_index(appearance.ui_scale_index);
    apply_theme(&app, &appearance);

    if let Some(profile) = load_saved_profile(&config_path) {
        app.set_webdav_url(profile.url.clone().into());
        app.set_webdav_user(profile.username.into());
        let key = AuthScope::new("webdav", &profile.url).storage_key();
        if let Ok(Some(secret)) = secret_store.get(&key) {
            app.set_webdav_password(secret.expose_secret().into());
        }
    }

    let session = Rc::new(RefCell::new(Session {
        mode: SourceMode::Local,
        root_dir,
        data_dir,
        explorer,
        catalog,
        worker,
        thumb_worker,
        preview_worker,
        remote_connected: false,
        has_tomet_index: false,
        remote_dir: String::new(),
        remote_entries: Vec::new(),
        entry_indices: HashMap::new(),
        collection_indices: HashMap::new(),
        thumbs: HashMap::new(),
        current_file: None,
        pending_action_path: None,
    }));

    REMOTE_EVENT_HANDLER.with({
        let (weak, sess) = (app.as_weak(), session.clone());
        move |slot| {
            *slot.borrow_mut() = Some(Box::new(move |ev| {
                if let Some(app) = weak.upgrade() {
                    handle_remote_event(&app, &sess, ev);
                }
            }));
        }
    });

    THUMB_EVENT_HANDLER.with({
        let (weak, sess) = (app.as_weak(), session.clone());
        move |slot| {
            *slot.borrow_mut() = Some(Box::new(move |key, w, h, rgba| {
                let Some(app) = weak.upgrade() else { return };
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h);
                let img = Image::from_rgba8(buf);
                let mut s = sess.borrow_mut();
                s.thumbs.insert(key.clone(), img.clone());
                if let Some(&idx) = s.entry_indices.get(&key) {
                    patch_model_at(&app.get_entries(), idx, &img, true);
                }
                if let Some(&c_idx) = s.collection_indices.get(&key) {
                    patch_model_at(&app.get_collection_entries(), c_idx, &img, true);
                }
            }));
        }
    });

    SCAN_EVENT_HANDLER.with({
        let (weak, sess) = (app.as_weak(), session.clone());
        move |slot| {
            *slot.borrow_mut() = Some(Box::new(move |added| {
                let Some(app) = weak.upgrade() else { return };
                let mut s = sess.borrow_mut();
                if added > 0 {
                    app.set_status_message(format!("Indexed {added} items").into());
                }
                sync_collections(&app, &mut s);
            }));
        }
    });

    PREVIEW_EVENT_HANDLER.with({
        let (weak, sess) = (app.as_weak(), session.clone());
        move |slot| {
            *slot.borrow_mut() = Some(Box::new(move |payload| {
                let Some(app) = weak.upgrade() else { return };
                app.set_loading(false);
                let s = sess.borrow();
                let key_path = match s.mode {
                    SourceMode::Local => PathBuf::from(&payload.path),
                    SourceMode::Remote => disk_cache_path(&s.data_dir.join("cache"), &payload.path),
                };
                let rating = s
                    .catalog
                    .get_item(&key_path)
                    .ok()
                    .flatten()
                    .map(|i| i.rating as i32)
                    .unwrap_or(0);
                app.set_preview_title(payload.name.into());
                app.set_preview_meta(payload.meta.into());
                app.set_preview_rating(rating);
                match payload.content {
                    PreviewContent::Image { w, h, rgba } => {
                        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h);
                        app.set_preview_is_image(true);
                        app.set_preview_image(Image::from_rgba8(buf));
                        app.set_preview_text("".into());
                    }
                    PreviewContent::Text(text) => {
                        app.set_preview_is_image(false);
                        app.set_preview_text(text.into());
                    }
                }
                app.set_preview_open(true);
            }));
        }
    });

    {
        let mut s = session.borrow_mut();
        sync_entries(&app, &mut s);
        sync_collections(&app, &mut s);
    }

    app.on_toggle_source({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            if s.mode == SourceMode::Local && s.remote_connected {
                s.mode = SourceMode::Remote;
                let dir = s.remote_dir.clone();
                drop(s);
                request_remote_dir(&app, &session, dir);
            } else if s.mode == SourceMode::Remote {
                s.mode = SourceMode::Local;
                sync_entries(&app, &mut s);
            } else {
                app.set_active_tab(2);
            }
        }
    });

    app.on_go_up({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            match s.mode {
                SourceMode::Local => {
                    if s.explorer.go_up() {
                        sync_entries(&app, &mut s);
                    }
                }
                SourceMode::Remote => {
                    if !s.remote_dir.is_empty() {
                        let parent = s
                            .remote_dir
                            .rsplit_once('/')
                            .map(|(p, _)| p.to_string())
                            .unwrap_or_default();
                        drop(s);
                        request_remote_dir(&app, &session, parent);
                    }
                }
            }
        }
    });

    app.on_refresh_dir({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            match s.mode {
                SourceMode::Local => {
                    s.explorer.refresh();
                    sync_entries(&app, &mut s);
                }
                SourceMode::Remote => {
                    let dir = s.remote_dir.clone();
                    drop(s);
                    request_remote_dir(&app, &session, dir);
                }
            }
        }
    });

    app.on_tab_selected(|_| {
        origiri_android::haptic::tap();
    });

    app.on_select_entry({
        let (weak, session) = (app.as_weak(), session.clone());
        move |index| {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            match s.mode {
                SourceMode::Local => {
                    let Some(name) = s
                        .explorer
                        .entries()
                        .get(index as usize)
                        .map(|e| e.name.clone())
                    else {
                        return;
                    };
                    match s.explorer.activate(index as usize) {
                        Activation::Changed => sync_entries(&app, &mut s),
                        Activation::OpenFile(path) => {
                            s.current_file = Some(path.clone());
                            begin_preview_loading(&app, &name);
                            s.preview_worker.open_local(PathBuf::from(path), name);
                        }
                        Activation::Nothing => {}
                    }
                }
                SourceMode::Remote => {
                    let Some(entry) = s.remote_entries.get(index as usize).cloned() else {
                        return;
                    };
                    if entry.is_dir {
                        drop(s);
                        request_remote_dir(&app, &session, entry.path);
                    } else {
                        app.set_loading(true);
                        s.worker
                            .fetch_file(entry.path, entry.name, false, post_remote_event);
                    }
                }
            }
        }
    });

    app.on_open_collection_index({
        let (weak, session) = (app.as_weak(), session.clone());
        move |idx| {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            let Some(entry) = app.get_collection_entries().row_data(idx as usize) else {
                return;
            };
            let path_str = entry.path.to_string();
            let name = entry.name.to_string();
            let mut s = session.borrow_mut();
            s.current_file = Some(path_str.clone());
            begin_preview_loading(&app, &name);
            s.preview_worker.open_local(PathBuf::from(path_str), name);
        }
    });

    app.on_collection_filter_changed({
        let (weak, session) = (app.as_weak(), session.clone());
        move |idx| {
            let Some(app) = weak.upgrade() else { return };
            app.set_collection_filter(idx);
            sync_collections(&app, &mut session.borrow_mut());
        }
    });

    app.on_collection_query_changed({
        let (weak, session) = (app.as_weak(), session.clone());
        move |q| {
            let Some(app) = weak.upgrade() else { return };
            app.set_collection_query(q);
            sync_collections(&app, &mut session.borrow_mut());
        }
    });

    app.on_scan_collections({
        let session = session.clone();
        move || {
            let s = session.borrow();
            let scan_root = match s.mode {
                SourceMode::Local => s.root_dir.clone(),
                SourceMode::Remote => s.data_dir.join("cache").join("files"),
            };
            spawn_background_scan(s.data_dir.clone(), scan_root);
        }
    });

    app.on_request_visible_thumbs({
        let (weak, session) = (app.as_weak(), session.clone());
        move |tab, start, end| {
            let Some(app) = weak.upgrade() else { return };
            let start = start.max(0) as usize;
            let end = end.max(0) as usize;
            let model = if tab == 1 {
                app.get_collection_entries()
            } else {
                app.get_entries()
            };
            let mut paths = Vec::new();
            let end_clamped = end.min(model.row_count());
            let start_clamped = start.min(end_clamped);
            for i in 0..model.row_count() {
                if let Some(row) = model.row_data(i) {
                    paths.push(row.path.to_string());
                }
            }
            request_thumbs_for_range(&mut session.borrow_mut(), &paths, start_clamped, end_clamped);
        }
    });

    app.on_set_preview_rating({
        let (weak, session) = (app.as_weak(), session.clone());
        move |rating| {
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            let Some(path) = s.current_file.clone() else {
                return;
            };
            let target = match s.mode {
                SourceMode::Local => PathBuf::from(&path),
                SourceMode::Remote => disk_cache_path(&s.data_dir.join("cache"), &path),
            };
            let _ = s.catalog.index_file(&target);
            if s.catalog.set_rating(&target, rating as u8).is_ok() {
                app.set_preview_rating(rating);
                sync_collections(&app, &mut s);
            }
        }
    });

    app.on_save_preview_text({
        let (weak, session) = (app.as_weak(), session.clone());
        move |text| {
            let Some(app) = weak.upgrade() else { return };
            let s = session.borrow();
            let Some(path) = s.current_file.clone() else {
                return;
            };
            match s.mode {
                SourceMode::Local => {
                    if let Err(e) = std::fs::write(&path, text.as_str()) {
                        app.set_status_message(format!("Save failed: {e}").into());
                        origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Reject);
                    } else {
                        app.set_status_message("Saved locally".into());
                        origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Confirm);
                    }
                }
                SourceMode::Remote => {
                    app.set_loading(true);
                    let dir = s.remote_dir.clone();
                    s.worker
                        .save_file(path, text.as_bytes().to_vec(), false, dir, post_remote_event);
                }
            }
        }
    });

    app.on_reload_preview({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            let Some(app) = weak.upgrade() else { return };
            let s = session.borrow();
            let Some(path) = s.current_file.clone() else {
                return;
            };
            let name = path
                .rsplit_once('/')
                .map(|(_, n)| n)
                .unwrap_or(&path)
                .to_string();
            match s.mode {
                SourceMode::Local => {
                    begin_preview_loading(&app, &name);
                    s.preview_worker.open_local(PathBuf::from(path), name);
                }
                SourceMode::Remote => {
                    app.set_loading(true);
                    s.worker.fetch_file(path, name, true, post_remote_event);
                }
            }
        }
    });

    app.on_close_preview({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            let Some(app) = weak.upgrade() else { return };
            session.borrow_mut().current_file = None;
            app.set_preview_open(false);
        }
    });

    app.on_create_file({
        let (weak, session) = (app.as_weak(), session.clone());
        move |name| {
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return;
            }
            match s.mode {
                SourceMode::Local => {
                    let target = Path::new(s.explorer.current()).join(trimmed);
                    if std::fs::write(&target, "").is_ok() {
                        s.explorer.refresh();
                        sync_entries(&app, &mut s);
                        origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Confirm);
                    }
                }
                SourceMode::Remote => {
                    let rel = if s.remote_dir.is_empty() {
                        trimmed.to_string()
                    } else {
                        format!("{}/{}", s.remote_dir, trimmed)
                    };
                    let dir = s.remote_dir.clone();
                    app.set_loading(true);
                    s.worker
                        .save_file(rel, Vec::new(), true, dir, post_remote_event);
                }
            }
        }
    });

    app.on_long_press_entry({
        let (weak, session) = (app.as_weak(), session.clone());
        move |path, name| {
            let Some(app) = weak.upgrade() else { return };
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::LongPress);
            session.borrow_mut().pending_action_path = Some(path.to_string());
            app.set_action_sheet_title(name);
            app.set_action_sheet_open(true);
        }
    });

    app.on_confirm_delete_entry({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            let Some(path) = s.pending_action_path.take() else {
                return;
            };
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Confirm);
            match s.mode {
                SourceMode::Local => {
                    let _ = std::fs::remove_file(&path);
                    s.explorer.refresh();
                    sync_entries(&app, &mut s);
                }
                SourceMode::Remote => {
                    let dir = s.remote_dir.clone();
                    app.set_loading(true);
                    s.worker.delete_file(path, dir, post_remote_event);
                }
            }
        }
    });

    app.on_connect_webdav({
        let (weak, session) = (app.as_weak(), session.clone());
        move |url, user, password| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            let s = session.borrow();
            let profile = WebDavProfile {
                url: url.trim().to_string(),
                username: user.trim().to_string(),
            };
            let _ = save_profile(&s.data_dir.join("webdav.json"), &profile);
            let cache_dir = s.data_dir.join("cache");
            app.set_loading(true);
            s.worker.connect(
                profile,
                SecretString::new(password.to_string().into()),
                cache_dir,
                post_remote_event,
            );
        }
    });

    app.on_disconnect_webdav({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            let Some(app) = weak.upgrade() else { return };
            app.set_loading(true);
            session.borrow().worker.disconnect(post_remote_event);
        }
    });

    app.on_clear_cache({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            let _ = std::fs::remove_dir_all(s.data_dir.join("cache"));
            let _ = std::fs::remove_dir_all(s.data_dir.join("thumbs"));
            s.thumbs.clear();
            app.set_status_message("Local cache cleared".into());
            sync_entries(&app, &mut s);
            sync_collections(&app, &mut s);
        }
    });

    app.on_appearance_changed({
        let weak = app.as_weak();
        let path = appearance_path;
        move |theme_mode, material_variant, seed_hex, use_wallpaper_seed, ui_scale_index| {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            let settings = AppearanceSettings {
                theme_mode,
                material_variant,
                seed_hex: seed_hex.trim().to_string(),
                use_wallpaper_seed,
                ui_scale_index,
            };
            save_appearance(&path, &settings);
            apply_theme(&app, &settings);
        }
    });

    app.run()?;
    Ok(())
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    let data_dir = app
        .internal_data_path()
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp"));
    origiri_android::init(app.vm_as_ptr(), app.activity_as_ptr());
    slint::android::init(app).expect("init slint android backend");
    origiri_android::fonts::repair_fallbacks();
    let _ = run(data_dir);
}
