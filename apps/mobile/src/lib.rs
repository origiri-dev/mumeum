pub mod remote;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc::{self, Sender}};
use std::thread;

use mumeum_collections::{CollectionCatalog, parse_hex_rgb};
use mumeum_explorer::model::{Activation, Explorer};
use mumeum_index::{SearchFilter, ThumbnailCache};
use mumeum_preview::media::{self, MediaKind};
use origiri::layout::{MasonryLayout, pack_masonry_items};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use tomet_auth::{AuthScope, ExposeSecret, SecretStore, SecretString};

use crate::remote::{
    MobileSecretStore, RemoteEvent, RemoteWorker, WebDavProfile, dir_size_bytes, disk_cache_path,
    load_saved_profile, save_profile,
};

thread_local! {
    static REMOTE_EVENT_HANDLER: RefCell<Option<Box<dyn FnMut(RemoteEvent)>>> = RefCell::new(None);
    static THUMB_EVENT_HANDLER: RefCell<Option<Box<dyn FnMut(Vec<ThumbResult>, bool)>>> = RefCell::new(None);
    static DIMS_EVENT_HANDLER: RefCell<Option<Box<dyn FnMut(u64, Vec<(String, f32)>)>>> = RefCell::new(None);
    static SCAN_EVENT_HANDLER: RefCell<Option<Box<dyn FnMut(usize)>>> = RefCell::new(None);
    static PREVIEW_EVENT_HANDLER: RefCell<Option<Box<dyn FnMut(PreviewPayload)>>> = RefCell::new(None);
    static FOLDER_PICKED_HANDLER: RefCell<Option<Box<dyn FnMut(PathBuf)>>> = RefCell::new(None);
}

/// A decoded thumbnail produced on a worker thread. The pixel buffer is already
/// built so the UI thread only has to wrap it into an `Image`.
struct ThumbResult {
    key: String,
    w: u32,
    h: u32,
    buf: SharedPixelBuffer<Rgba8Pixel>,
}

/// Max thumbnails applied to the UI models per tick.
const THUMB_BATCH: usize = 4;
const THUMB_TICK: std::time::Duration = std::time::Duration::from_millis(16);
/// Number of leading entries whose aspect ratios are delivered in a first, fast chunk.
const DIMS_FIRST_CHUNK: usize = 48;

static THUMB_INBOX: Mutex<VecDeque<ThumbResult>> = Mutex::new(VecDeque::new());
static THUMB_DRAIN_SCHEDULED: AtomicBool = AtomicBool::new(false);
static DIMS_GEN: AtomicU64 = AtomicU64::new(0);

/// Pushes a result to the inbox and schedules at most one UI-thread drain.
fn enqueue_thumb(result: ThumbResult) {
    if let Ok(mut q) = THUMB_INBOX.lock() {
        q.push_back(result);
    }
    schedule_thumb_drain();
}

fn schedule_thumb_drain() {
    if !THUMB_DRAIN_SCHEDULED.swap(true, Ordering::AcqRel) {
        let _ = slint::invoke_from_event_loop(drain_thumb_inbox);
    }
}

/// UI thread: applies a bounded batch, then re-arms a timer while work remains.
fn drain_thumb_inbox() {
    let (batch, remaining) = {
        let Ok(mut q) = THUMB_INBOX.lock() else {
            THUMB_DRAIN_SCHEDULED.store(false, Ordering::Release);
            return;
        };
        let n = q.len().min(THUMB_BATCH);
        let batch: Vec<ThumbResult> = q.drain(..n).collect();
        (batch, q.len())
    };
    THUMB_EVENT_HANDLER.with(|slot| {
        if let Some(handler) = slot.borrow_mut().as_mut() {
            handler(batch, remaining == 0);
        }
    });
    if remaining > 0 {
        slint::Timer::single_shot(THUMB_TICK, drain_thumb_inbox);
    } else {
        THUMB_DRAIN_SCHEDULED.store(false, Ordering::Release);
        // A producer may have pushed between the length check and the flag reset.
        let has_more = THUMB_INBOX.lock().map(|q| !q.is_empty()).unwrap_or(false);
        if has_more {
            schedule_thumb_drain();
        }
    }
}

/// Reads image header dimensions off the UI thread and reports aspect ratios,
/// so the masonry layout is correct before any thumbnail is decoded.
/// `jobs` are `(entry key, file to read)` pairs; the file may be a local cache copy.
fn spawn_dims_scan(jobs: Vec<(String, PathBuf)>) {
    let generation = DIMS_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if jobs.is_empty() {
        return;
    }
    thread::spawn(move || {
        let post = |items: Vec<(String, f32)>| {
            let _ = slint::invoke_from_event_loop(move || {
                DIMS_EVENT_HANDLER.with(|slot| {
                    if let Some(handler) = slot.borrow_mut().as_mut() {
                        handler(generation, items);
                    }
                });
            });
        };
        let mut items = Vec::new();
        let mut first_sent = false;
        for (key, file) in jobs {
            if DIMS_GEN.load(Ordering::Acquire) != generation {
                return;
            }
            if let Ok((w, h)) = image::image_dimensions(&file)
                && h > 0
                && w > 0
            {
                items.push((key, w as f32 / h as f32));
            }
            if !first_sent && items.len() >= DIMS_FIRST_CHUNK {
                first_sent = true;
                post(std::mem::take(&mut items));
            }
        }
        if !items.is_empty() {
            post(items);
        }
    });
}

use origiri_diag as diag;

mod diag_marks {
    pub const VIEWPORT: u32 = 1 << 0;
    pub const THUMB_APPLY: u32 = 1 << 1;
    pub const WINDOW_MUT: u32 = 1 << 2;
    pub const RELAYOUT: u32 = 1 << 3;
    pub const ENTRIES_SYNC: u32 = 1 << 4;

    pub fn attribute_frame_label(marks: u32) -> &'static str {
        if (marks & ENTRIES_SYNC) != 0 {
            "frame_gap/entries_sync"
        } else if (marks & RELAYOUT) != 0 {
            "frame_gap/relayout"
        } else {
            match ((marks & WINDOW_MUT) != 0, (marks & THUMB_APPLY) != 0) {
                (true, true) => "frame_gap/window_mut+thumb",
                (true, false) => "frame_gap/window_mut",
                (false, true) => {
                    if (marks & VIEWPORT) != 0 {
                        "frame_gap/scroll+thumb"
                    } else {
                        "frame_gap/thumb_apply"
                    }
                }
                (false, false) => {
                    if (marks & VIEWPORT) != 0 {
                        "frame_gap/scroll_only"
                    } else {
                        "frame_gap/idle"
                    }
                }
            }
        }
    }
}

thread_local! {
    static PERF_MONITOR: RefCell<Option<diag::perf::FrameMonitor>> = const { RefCell::new(None) };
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

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "C" fn Java_com_mumeum_mobile_MainActivity_nativeOnFolderPicked<'caller>(
    mut env: jni::EnvUnowned<'caller>,
    _activity: jni::objects::JObject<'caller>,
    uri: jni::objects::JString<'caller>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let uri = uri.try_to_string(env)?;
        if let Some(path) = origiri_android::storage_access::path_from_tree_uri(&uri) {
            let _ = slint::invoke_from_event_loop(move || {
                FOLDER_PICKED_HANDLER.with(|slot| {
                    if let Some(cb) = slot.borrow_mut().as_mut() {
                        cb(path);
                    }
                });
            });
        }
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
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

/// Priority thumbnail worker (single background thread so it never starves the
/// UI rendering thread) that processes only jobs inside the current viewport.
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
                        state.pending.retain(|j| {
                            j.generation == current_gen
                                && j.index >= vis_start
                                && j.index < vis_end
                        });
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
                    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h);
                    enqueue_thumb(ThumbResult {
                        key: job.key,
                        w,
                        h,
                        buf,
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

    /// Enqueues jobs without touching the visible range (used for late-arriving remote files).
    fn enqueue(&self, jobs: Vec<(String, PathBuf, usize)>) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().expect("thumb queue lock");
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
    entry_paths: Vec<String>,
    collection_indices: HashMap<String, usize>,
    collection_paths: Vec<String>,
    thumbs: HashMap<String, Image>,
    current_file: Option<String>,
    pending_action_path: Option<String>,
    selected_paths: HashSet<String>,
    custom_tags: Vec<String>,
    active_collection_tag: String,
    preview_list_tab: i32,
    preview_index: usize,
    sort_mode: i32,
    aspect_ratios: HashMap<String, f32>,
    masonry_files: MasonryLayout,
    masonry_collections: MasonryLayout,
    masonry_models: [Rc<VecModel<MasonryPlacement>>; 2],
    masonry_last_top: [f32; 2],
    masonry_dims: [(f32, f32); 2],
    masonry_viewports: [(f32, f32); 2],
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
    view_mode: i32,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme_mode: 0,
            material_variant: 0,
            seed_hex: "#6750A4".to_string(),
            use_wallpaper_seed: cfg!(target_os = "android"),
            ui_scale_index: 1,
            view_mode: 2,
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

fn to_fast_thumb_rgba(img: image::DynamicImage) -> (u32, u32, Vec<u8>) {
    let (w, h) = (img.width(), img.height());
    let resized = if w.max(h) > 128 {
        img.resize(128, 128, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = resized.into_rgba8();
    let (rw, rh) = rgba.dimensions();
    (rw, rh, rgba.into_raw())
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
                return Some(to_fast_thumb_rgba(img));
            }
        }
    }
    let img = image::open(path).ok()?;
    Some(to_fast_thumb_rgba(img))
}

fn cached_thumb_only(s: &Session, key: &str) -> (Image, bool) {
    if let Some(cached) = s.thumbs.get(key) {
        (cached.clone(), true)
    } else {
        (Image::default(), false)
    }
}

/// Requests thumbnails only for `[start..end)` in the active model, prioritizing visible items.
fn request_thumbs_for_range(s: &mut Session, tab_id: i32, start: usize, end: usize) {
    let _p = diag::perf::scope("request_thumbs_for_range");
    let paths = if tab_id == 1 {
        &s.collection_paths
    } else {
        &s.entry_paths
    };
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
        if tab_id == 1 || s.mode == SourceMode::Local {
            local_jobs.push((key.clone(), PathBuf::from(key), idx));
        } else {
            let disk = disk_cache_path(&cache_dir, key);
            if disk.exists() {
                local_jobs.push((key.clone(), disk, idx));
            } else {
                remote_jobs.push((key.clone(), idx));
            }
        }
    }
    if tab_id == 0 && matches!(s.mode, SourceMode::Remote) {
        s.worker
            .update_prefetch_visible((start, end), remote_jobs, post_remote_event);
    }
    s.thumb_worker
        .update_visible_and_enqueue((start, end), local_jobs);
}

/// Applies a thumbnail to a row. Keeps an already-resolved aspect ratio; only falls back
/// to the thumbnail's ratio when the row still has the 1.0 placeholder.
/// Returns `true` when the row's aspect ratio changed (masonry needs a relayout).
fn patch_model_at(model: &ModelRc<MobileEntry>, idx: usize, img: &Image, thumb_ar: f32) -> bool {
    let Some(mut row) = model.row_data(idx) else {
        return false;
    };
    let resolved = !row.is_dir && row.aspect_ratio > 0.05 && (row.aspect_ratio - 1.0).abs() > 1e-3;
    let ar = if resolved { row.aspect_ratio } else { thumb_ar };
    let changed = (row.aspect_ratio - ar).abs() > 0.02;
    row.thumbnail = img.clone();
    row.has_thumbnail = true;
    row.aspect_ratio = ar;
    row.cached = true;
    model.set_row_data(idx, row);
    changed
}

fn relayout_masonry(app: &AppWindow, s: &mut Session, tab_id: i32) {
    let _p = diag::perf::scope("relayout_masonry");
    diag::perf::mark(diag_marks::RELAYOUT);
    let idx = if tab_id == 1 { 1 } else { 0 };
    let (avail_w, col_w) = s.masonry_dims[idx];
    if avail_w <= 1.0 || col_w <= 1.0 {
        return;
    }
    let model = if idx == 1 {
        app.get_collection_entries()
    } else {
        app.get_entries()
    };
    let count = model.row_count();
    let mut ars = Vec::with_capacity(count);
    for i in 0..count {
        if let Some(row) = model.row_data(i) {
            let ar = if row.is_dir {
                1.8
            } else if row.aspect_ratio > 0.05 {
                row.aspect_ratio
            } else {
                1.0
            };
            ars.push(ar);
        }
    }
    let layout = pack_masonry_items(&ars, avail_w, col_w, 8.0, true, 24.0);
    if idx == 1 {
        app.set_collection_masonry_total_height(layout.total_height);
        s.masonry_collections = layout;
    } else {
        app.set_masonry_total_height(layout.total_height);
        s.masonry_files = layout;
    }
    sync_masonry_window(app, s, tab_id, true);
}

fn sync_masonry_window(app: &AppWindow, s: &mut Session, tab_id: i32, force: bool) {
    let idx = if tab_id == 1 { 1 } else { 0 };
    let (top, height) = s.masonry_viewports[idx];
    if !force && (top - s.masonry_last_top[idx]).abs() < 160.0 {
        return;
    }
    s.masonry_last_top[idx] = top;
    let _p = diag::perf::scope("sync_masonry_window");

    let visible = if idx == 1 {
        s.masonry_collections.visible_window(top, height, 420.0)
    } else {
        s.masonry_files.visible_window(top, height, 420.0)
    };
    let mut min_i = usize::MAX;
    let mut max_i = 0usize;
    let mut desired: HashMap<i32, MasonryPlacement> = HashMap::with_capacity(visible.len());
    for it in visible {
        min_i = min_i.min(it.index);
        max_i = max_i.max(it.index + 1);
        desired.insert(
            it.index as i32,
            MasonryPlacement {
                index: it.index as i32,
                x: it.x,
                y: it.y,
                width: it.width,
                height: it.height,
            },
        );
    }

    // Keep already-visible items in their existing slots so Slint does not re-bind
    // and re-evaluate every tile whenever one item enters or leaves the viewport.
    let vec_model = &s.masonry_models[idx];
    let old_len = vec_model.row_count();
    let mut free_slots: Vec<usize> = Vec::new();
    let mut mutated = false;

    for slot in 0..old_len {
        let Some(cur) = vec_model.row_data(slot) else {
            free_slots.push(slot);
            continue;
        };
        if cur.index >= 0
            && let Some(next) = desired.remove(&cur.index)
        {
            if cur != next {
                vec_model.set_row_data(slot, next);
                mutated = true;
            }
        } else {
            free_slots.push(slot);
        }
    }

    let mut free_iter = free_slots.into_iter();
    for (_, next) in desired {
        if let Some(slot) = free_iter.next() {
            vec_model.set_row_data(slot, next);
        } else {
            vec_model.push(next);
        }
        mutated = true;
    }

    let empty_slot = MasonryPlacement {
        index: -1,
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };
    for slot in free_iter {
        if vec_model.row_data(slot).is_some_and(|cur| cur.index >= 0) {
            vec_model.set_row_data(slot, empty_slot.clone());
            mutated = true;
        }
    }
    while vec_model.row_count() > 0 {
        let last = vec_model.row_count() - 1;
        if vec_model.row_data(last).is_some_and(|cur| cur.index < 0) {
            vec_model.remove(last);
            mutated = true;
        } else {
            break;
        }
    }

    if mutated {
        diag::perf::mark(diag_marks::WINDOW_MUT);
    }

    if min_i < max_i && app.get_view_mode() == 2 {
        let total = if idx == 1 {
            s.collection_paths.len()
        } else {
            s.entry_paths.len()
        };
        request_thumbs_for_range(s, tab_id, min_i, max_i.min(total));
    }
}

fn toggle_selection_at(app: &AppWindow, s: &mut Session, idx: usize) {
    let model = app.get_entries();
    let Some(mut row) = model.row_data(idx) else {
        return;
    };
    if row.is_dir {
        return;
    }
    let path = row.path.to_string();
    let selected = if s.selected_paths.remove(&path) {
        false
    } else {
        s.selected_paths.insert(path);
        true
    };
    row.selected = selected;
    model.set_row_data(idx, row);
    app.set_selection_count(s.selected_paths.len() as i32);
}

fn clear_all_selection(app: &AppWindow, s: &mut Session) {
    s.selected_paths.clear();
    let model = app.get_entries();
    for idx in 0..model.row_count() {
        if let Some(mut row) = model.row_data(idx) {
            if row.selected {
                row.selected = false;
                model.set_row_data(idx, row);
            }
        }
    }
    app.set_selection_count(0);
}

static CACHE_STATS_RUNNING: AtomicBool = AtomicBool::new(false);
static CACHE_STATS_DIRTY: AtomicBool = AtomicBool::new(false);

/// Recomputes the cache size on a background thread. Calls arriving while a scan is
/// running are coalesced into one follow-up scan, so the UI thread never walks the disk.
fn update_cache_stats(app: &AppWindow, s: &Session) {
    CACHE_STATS_DIRTY.store(true, Ordering::Release);
    if CACHE_STATS_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let weak = app.as_weak();
    let data_dir = s.data_dir.clone();
    thread::spawn(move || {
        loop {
            while CACHE_STATS_DIRTY.swap(false, Ordering::AcqRel) {
                let bytes = dir_size_bytes(&data_dir.join("cache"))
                    + dir_size_bytes(&data_dir.join("thumbs"));
                let weak = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = weak.upgrade() {
                        app.set_cache_size_text(media::format_size(bytes).into());
                    }
                });
                // Rate limit: at most one scan per second.
                thread::sleep(std::time::Duration::from_secs(1));
            }
            CACHE_STATS_RUNNING.store(false, Ordering::Release);
            // A caller may have set DIRTY between our last check and clearing RUNNING.
            if !CACHE_STATS_DIRTY.load(Ordering::Acquire)
                || CACHE_STATS_RUNNING.swap(true, Ordering::AcqRel)
            {
                break;
            }
        }
    });
}

static INDEX_TX: Mutex<Option<Sender<PathBuf>>> = Mutex::new(None);

/// Queues a file for cataloging on a dedicated background thread (full decode + SQLite).
fn queue_index(data_dir: &Path, path: PathBuf) {
    let Ok(mut guard) = INDEX_TX.lock() else {
        return;
    };
    let tx = guard.get_or_insert_with(|| {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let data_dir = data_dir.to_path_buf();
        thread::spawn(move || {
            let Ok(mut catalog) = CollectionCatalog::open_for_vault(&data_dir) else {
                return;
            };
            while let Ok(p) = rx.recv() {
                let _ = catalog.index_file(&p);
            }
        });
        tx
    });
    let _ = tx.send(path);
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

    if !s.active_collection_tag.is_empty() {
        filter.tags = vec![s.active_collection_tag.clone()];
    }

    let mut tag_set: HashSet<String> = s.custom_tags.iter().cloned().collect();
    if let Ok(tags) = s.catalog.all_tags() {
        for (tag, _) in tags {
            tag_set.insert(tag);
        }
    }
    let mut all_tags: Vec<String> = tag_set.into_iter().collect();
    all_tags.sort_by_key(|a| a.to_lowercase());
    let tag_models: Vec<slint::SharedString> = all_tags.into_iter().map(Into::into).collect();
    app.set_collection_tags(ModelRc::new(VecModel::from(tag_models)));

    let items = s.catalog.query(&filter).unwrap_or_default();
    app.set_collection_count_text(format!("{} items", items.len()).into());

    s.collection_indices.clear();
    s.collection_paths.clear();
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
        let ar = match (item.width, item.height) {
            (Some(w), Some(h)) if h > 0 => w as f32 / h as f32,
            _ => s.aspect_ratios.get(&item.path).copied().unwrap_or(1.0),
        };
        s.collection_indices.insert(item.path.clone(), idx);
        s.collection_paths.push(item.path.clone());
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
            selected: false,
            aspect_ratio: ar,
        });
    }

    app.set_collection_entries(ModelRc::new(VecModel::from(collection_rows)));
    if app.get_view_mode() == 2 {
        relayout_masonry(app, s, 1);
    }
}

fn sync_entries(app: &AppWindow, s: &mut Session) {
    let _p = diag::perf::scope("sync_entries");
    diag::perf::mark(diag_marks::ENTRIES_SYNC);
    s.thumb_worker.reset_generation((0, 24));
    s.worker.reset_prefetch_generation((0, 24));
    s.entry_indices.clear();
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

    let kind_dir: slint::SharedString = "dir".into();
    let kind_image: slint::SharedString = "image".into();
    let kind_video: slint::SharedString = "video".into();
    let kind_text: slint::SharedString = "text".into();

    let mut rows = Vec::new();
    let mut visible_paths = Vec::new();
    let mut to_scan: Vec<(String, PathBuf)> = Vec::new();

    match s.mode {
        SourceMode::Local => {
            let sub_folder: slint::SharedString = "Folder".into();
            let sub_image: slint::SharedString = "Image".into();
            let sub_video: slint::SharedString = "Video".into();
            let sub_doc: slint::SharedString = "Document".into();

            let entries_slice = s.explorer.entries();
            let mut order: Vec<usize> = (0..entries_slice.len()).collect();
            if s.sort_mode == 1 {
                order.sort_by(|&ia, &ib| {
                    let a = &entries_slice[ia];
                    let b = &entries_slice[ib];
                    b.is_dir.cmp(&a.is_dir).then_with(|| {
                        let ka = Path::new(&a.path)
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("")
                            .to_lowercase();
                        let kb = Path::new(&b.path)
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("")
                            .to_lowercase();
                        ka.cmp(&kb)
                            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    })
                });
            }
            rows.reserve(order.len());
            visible_paths.reserve(order.len());
            s.entry_indices.reserve(order.len());

            for (idx, orig_idx) in order.into_iter().enumerate() {
                let e = &entries_slice[orig_idx];
                let (kind, subtitle, is_image) = if e.is_dir {
                    (kind_dir.clone(), sub_folder.clone(), false)
                } else {
                    match media::kind_of(Path::new(&e.path)) {
                        Some(MediaKind::Image) => (kind_image.clone(), sub_image.clone(), true),
                        Some(MediaKind::Video) => (kind_video.clone(), sub_video.clone(), false),
                        None => (kind_text.clone(), sub_doc.clone(), false),
                    }
                };
                let (thumbnail, has_thumbnail) = if is_image {
                    cached_thumb_only(s, &e.path)
                } else {
                    (Image::default(), false)
                };
                if is_image && !s.aspect_ratios.contains_key(&e.path) {
                    to_scan.push((e.path.clone(), PathBuf::from(&e.path)));
                }
                let rating = if e.is_dir {
                    0
                } else {
                    rated_map.get(&e.path).copied().unwrap_or(0)
                };
                let ar = if e.is_dir {
                    1.8
                } else {
                    s.aspect_ratios.get(&e.path).copied().unwrap_or(1.0)
                };
                s.entry_indices.insert(e.path.clone(), idx);
                visible_paths.push(e.path.clone());
                rows.push(MobileEntry {
                    name: e.name.as_str().into(),
                    subtitle,
                    path: e.path.as_str().into(),
                    is_dir: e.is_dir,
                    cached: true,
                    kind,
                    rating,
                    thumbnail,
                    has_thumbnail,
                    selected: s.selected_paths.contains(&e.path),
                    aspect_ratio: ar,
                });
            }
            let cur = s.explorer.current().to_string();
            let folder_name = Path::new(&cur)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| cur.clone());
            app.set_current_path(cur.into());
            app.set_current_folder_name(folder_name.into());
            app.set_is_remote_mode(false);
            app.set_can_go_up(s.explorer.can_go_up());
            app.set_source_label("Local".into());
        }
        SourceMode::Remote => {
            let sub_folder: slint::SharedString = "Remote Folder".into();
            let sub_cached: slint::SharedString = "Cached".into();
            let sub_ondemand: slint::SharedString = "On-demand".into();

            // Scan the cached folder once with read_dir instead of issuing 4,500+ stat() calls.
            let remote_cache_dir = disk_cache_path(&cache_dir, &s.remote_dir);
            let cached_names: HashSet<String> = std::fs::read_dir(&remote_cache_dir)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|de| {
                    let is_file = de.file_type().map(|t| t.is_file()).unwrap_or(false);
                    is_file.then(|| de.file_name().to_string_lossy().into_owned())
                })
                .collect();

            let mut order: Vec<usize> = (0..s.remote_entries.len()).collect();
            if s.sort_mode == 1 {
                order.sort_by(|&ia, &ib| {
                    let a = &s.remote_entries[ia];
                    let b = &s.remote_entries[ib];
                    b.is_dir.cmp(&a.is_dir).then_with(|| {
                        let ka = Path::new(&a.path)
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("")
                            .to_lowercase();
                        let kb = Path::new(&b.path)
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("")
                            .to_lowercase();
                        ka.cmp(&kb)
                            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    })
                });
            }
            rows.reserve(order.len());
            visible_paths.reserve(order.len());
            s.entry_indices.reserve(order.len());

            for (idx, orig_idx) in order.into_iter().enumerate() {
                let e = &s.remote_entries[orig_idx];
                let cached = !e.is_dir && cached_names.contains(&e.name);
                let (kind, is_image) = if e.is_dir {
                    (kind_dir.clone(), false)
                } else {
                    match media::kind_of(Path::new(&e.path)) {
                        Some(MediaKind::Image) => (kind_image.clone(), true),
                        Some(MediaKind::Video) => (kind_video.clone(), false),
                        None => (kind_text.clone(), false),
                    }
                };
                let (thumbnail, has_thumbnail) = if cached && is_image {
                    cached_thumb_only(s, &e.path)
                } else {
                    (Image::default(), false)
                };
                let subtitle = if e.is_dir {
                    sub_folder.clone()
                } else if cached {
                    sub_cached.clone()
                } else {
                    sub_ondemand.clone()
                };
                let (rating, disk_opt) = if cached {
                    let disk = disk_cache_path(&cache_dir, &e.path);
                    let r = rated_map
                        .get(&disk.to_string_lossy().into_owned())
                        .copied()
                        .unwrap_or(0);
                    (r, Some(disk))
                } else {
                    (0, None)
                };
                if is_image
                    && let Some(disk) = disk_opt
                    && !s.aspect_ratios.contains_key(&e.path)
                {
                    to_scan.push((e.path.clone(), disk));
                }
                let ar = if e.is_dir {
                    1.8
                } else {
                    s.aspect_ratios.get(&e.path).copied().unwrap_or(1.0)
                };
                s.entry_indices.insert(e.path.clone(), idx);
                visible_paths.push(e.path.clone());
                rows.push(MobileEntry {
                    name: e.name.as_str().into(),
                    subtitle,
                    path: e.path.as_str().into(),
                    is_dir: e.is_dir,
                    cached,
                    kind,
                    rating,
                    thumbnail,
                    has_thumbnail,
                    selected: s.selected_paths.contains(&e.path),
                    aspect_ratio: ar,
                });
            }
            let display_path = if s.remote_dir.is_empty() {
                "/".to_string()
            } else {
                format!("/{}", s.remote_dir)
            };
            let folder_name = Path::new(&s.remote_dir)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "WebDAV Root".to_string());
            app.set_current_path(display_path.into());
            app.set_current_folder_name(folder_name.into());
            app.set_is_remote_mode(true);
            app.set_can_go_up(!s.remote_dir.is_empty());
            let index_badge = if s.has_tomet_index {
                "WebDAV (Indexed)"
            } else {
                "WebDAV"
            };
            app.set_source_label(index_badge.into());
        }
    }

    // Resolve aspect ratios off-thread from image headers (local files, or the WebDAV disk
    // cache) so masonry placement is correct before any thumbnail is decoded.
    spawn_dims_scan(to_scan);
    s.entry_paths = visible_paths;
    app.set_entries(ModelRc::new(VecModel::from(rows)));
    app.set_selection_count(s.selected_paths.len() as i32);
    if app.get_view_mode() == 2 {
        relayout_masonry(app, s, 0);
    }
    update_cache_stats(app, s);
    request_thumbs_for_range(s, 0, 0, 24);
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
    app.set_preview_dirty(false);
    app.set_zoom_scale(1.0);
    app.set_pan_x(0.0);
    app.set_pan_y(0.0);
    app.set_loading(true);
    app.set_preview_open(true);
}

fn update_preview_nav(app: &AppWindow, s: &Session) {
    let model = if s.preview_list_tab == 1 {
        app.get_collection_entries()
    } else {
        app.get_entries()
    };
    let count = model.row_count();
    let has_prev = (0..s.preview_index.min(count))
        .rev()
        .any(|i| model.row_data(i).is_some_and(|r| !r.is_dir));
    let has_next = ((s.preview_index + 1)..count)
        .any(|i| model.row_data(i).is_some_and(|r| !r.is_dir));
    app.set_can_preview_prev(has_prev);
    app.set_can_preview_next(has_next);
}

fn step_preview(app: &AppWindow, s: &mut Session, delta: isize) {
    let model = if s.preview_list_tab == 1 {
        app.get_collection_entries()
    } else {
        app.get_entries()
    };
    let count = model.row_count();
    let mut idx = s.preview_index as isize + delta;
    while idx >= 0 && (idx as usize) < count {
        if let Some(row) = model.row_data(idx as usize) {
            if !row.is_dir {
                s.preview_index = idx as usize;
                update_preview_nav(app, s);
                let path = row.path.to_string();
                let name = row.name.to_string();
                if s.preview_list_tab == 1 || s.mode == SourceMode::Local {
                    s.current_file = Some(path.clone());
                    begin_preview_loading(app, &name);
                    s.preview_worker.open_local(PathBuf::from(path), name);
                } else {
                    prefetch_remote_neighbors(s);
                    app.set_loading(true);
                    s.worker.fetch_file(path, name, false, post_remote_event);
                }
                return;
            }
        }
        idx += delta;
    }
}

fn prefetch_remote_neighbors(s: &mut Session) {
    if s.mode != SourceMode::Remote || s.preview_list_tab != 0 {
        return;
    }
    let count = s.entry_paths.len();
    let start = s.preview_index.saturating_sub(1);
    let end = (s.preview_index + 3).min(count);
    request_thumbs_for_range(s, 0, start, end);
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
    let _p = diag::perf::scope("remote_event");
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
            queue_index(&s.data_dir, disk.clone());
            if let Some(&idx) = s.entry_indices.get(&path) {
                s.thumb_worker.enqueue(vec![(path, disk, idx)]);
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
            app.set_preview_dirty(false);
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

    let local_root_config = data_dir.join("local_root.txt");
    let initial_local_root = std::fs::read_to_string(&local_root_config)
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| root_dir.clone());
    let root_str = initial_local_root.to_string_lossy().to_string();
    let explorer = Explorer::unrestricted(&root_str);

    let app = AppWindow::new()?;
    origiri_android::splash::notify_on_first_frame(app.window());
    app.set_local_root_path(root_str.clone().into());
    #[cfg(target_os = "android")]
    app.set_has_all_files_access(origiri_android::storage_access::has_all_files_access());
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
    app.set_view_mode(appearance.view_mode);
    apply_theme(&app, &appearance);

    if let Some(profile) = load_saved_profile(&config_path) {
        app.set_webdav_url(profile.url.clone().into());
        app.set_webdav_user(profile.username.into());
        let key = AuthScope::new("webdav", &profile.url).storage_key();
        if let Ok(Some(secret)) = secret_store.get(&key) {
            app.set_webdav_password(secret.expose_secret().into());
        }
    }

    let masonry_models = [
        Rc::new(VecModel::<MasonryPlacement>::default()),
        Rc::new(VecModel::<MasonryPlacement>::default()),
    ];
    app.set_masonry_placements(ModelRc::from(masonry_models[0].clone()));
    app.set_collection_masonry_placements(ModelRc::from(masonry_models[1].clone()));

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
        entry_paths: Vec::new(),
        collection_indices: HashMap::new(),
        collection_paths: Vec::new(),
        thumbs: HashMap::new(),
        current_file: None,
        pending_action_path: None,
        selected_paths: HashSet::new(),
        custom_tags: Vec::new(),
        active_collection_tag: String::new(),
        preview_list_tab: 0,
        preview_index: 0,
        sort_mode: 0,
        aspect_ratios: HashMap::new(),
        masonry_files: MasonryLayout::default(),
        masonry_collections: MasonryLayout::default(),
        masonry_models,
        masonry_last_top: [f32::NEG_INFINITY; 2],
        masonry_dims: [(0.0, 0.0); 2],
        masonry_viewports: [(0.0, 600.0); 2],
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
            let mut dirty = [false; 2];
            *slot.borrow_mut() = Some(Box::new(move |batch: Vec<ThumbResult>, flush: bool| {
                let _p = diag::perf::scope("thumb_batch_apply");
                if !batch.is_empty() {
                    diag::perf::mark(diag_marks::THUMB_APPLY);
                }
                let Some(app) = weak.upgrade() else { return };
                let mut s = sess.borrow_mut();
                let entries = app.get_entries();
                let collection = app.get_collection_entries();
                for r in batch {
                    let img = Image::from_rgba8(r.buf);
                    let thumb_ar = if r.h > 0 { r.w as f32 / r.h as f32 } else { 1.0 };
                    s.aspect_ratios.entry(r.key.clone()).or_insert(thumb_ar);
                    if let Some(&idx) = s.entry_indices.get(&r.key) {
                        let changed = patch_model_at(&entries, idx, &img, thumb_ar);
                        // Remote tiles keep their placeholder size: relaying out when a
                        // thumbnail arrives shifts content while the user scrolls. The
                        // ratio is recorded and used the next time the folder is listed.
                        if s.mode == SourceMode::Local {
                            dirty[0] |= changed;
                        }
                    }
                    if let Some(&idx) = s.collection_indices.get(&r.key) {
                        dirty[1] |= patch_model_at(&collection, idx, &img, thumb_ar);
                    }
                    s.thumbs.insert(r.key, img);
                }
                if flush && app.get_view_mode() == 2 {
                    for (tab, d) in dirty.iter_mut().enumerate() {
                        if std::mem::take(d) {
                            relayout_masonry(&app, &mut s, tab as i32);
                        }
                    }
                }
            }));
        }
    });

    DIMS_EVENT_HANDLER.with({
        let (weak, sess) = (app.as_weak(), session.clone());
        move |slot| {
            *slot.borrow_mut() = Some(Box::new(move |generation, items| {
                if generation != DIMS_GEN.load(Ordering::Acquire) {
                    return;
                }
                let _p = diag::perf::scope("dims_apply");
                let Some(app) = weak.upgrade() else { return };
                let mut guard = sess.borrow_mut();
                let s = &mut *guard;
                let model = app.get_entries();
                for (path, ar) in items {
                    if let Some(&idx) = s.entry_indices.get(&path)
                        && let Some(mut row) = model.row_data(idx)
                        && (row.aspect_ratio - ar).abs() > 1e-3
                    {
                        row.aspect_ratio = ar;
                        model.set_row_data(idx, row);
                    }
                    s.aspect_ratios.insert(path, ar);
                }
                if app.get_view_mode() == 2 {
                    relayout_masonry(&app, s, 0);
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

    FOLDER_PICKED_HANDLER.with({
        let (weak, sess) = (app.as_weak(), session.clone());
        let local_root_config = local_root_config.clone();
        move |slot| {
            *slot.borrow_mut() = Some(Box::new(move |picked_path| {
                let Some(app) = weak.upgrade() else { return };
                let path_str = picked_path.to_string_lossy().to_string();
                let _ = std::fs::write(&local_root_config, &path_str);
                let mut s = sess.borrow_mut();
                s.selected_paths.clear();
                s.mode = SourceMode::Local;
                s.explorer = Explorer::unrestricted(&path_str);
                app.set_local_root_path(path_str.into());
                #[cfg(target_os = "android")]
                app.set_has_all_files_access(
                    origiri_android::storage_access::has_all_files_access(),
                );
                sync_entries(&app, &mut s);
                app.set_active_tab(0);
                app.set_status_message("Local folder updated".into());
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
            s.selected_paths.clear();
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
            s.selected_paths.clear();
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
            if !s.selected_paths.is_empty() {
                toggle_selection_at(&app, &mut s, index as usize);
                return;
            }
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
                            s.preview_list_tab = 0;
                            s.preview_index = index as usize;
                            update_preview_nav(&app, &s);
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
                        s.preview_list_tab = 0;
                        s.preview_index = index as usize;
                        update_preview_nav(&app, &s);
                        prefetch_remote_neighbors(&mut s);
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
            s.preview_list_tab = 1;
            s.preview_index = idx as usize;
            update_preview_nav(&app, &s);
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
        let session = session.clone();
        move |tab, start, end| {
            let start = start.max(0) as usize;
            let end = end.max(0) as usize;
            let mut s = session.borrow_mut();
            request_thumbs_for_range(&mut s, tab, start, end);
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
            let mut s = session.borrow_mut();
            let Some(path) = s.current_file.clone() else {
                return;
            };
            match s.mode {
                SourceMode::Local => {
                    if let Err(e) = std::fs::write(&path, text.as_str()) {
                        app.set_status_message(format!("Save failed: {e}").into());
                        origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Reject);
                    } else {
                        app.set_preview_dirty(false);
                        let _ = s.catalog.index_file(Path::new(&path));
                        sync_collections(&app, &mut s);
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
            app.set_zoom_scale(1.0);
            app.set_pan_x(0.0);
            app.set_pan_y(0.0);
            app.set_preview_open(false);
        }
    });

    app.on_preview_prev({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            step_preview(&app, &mut session.borrow_mut(), -1);
        }
    });

    app.on_preview_next({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            step_preview(&app, &mut session.borrow_mut(), 1);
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
                        let _ = s.catalog.index_file(&target);
                        sync_entries(&app, &mut s);
                        sync_collections(&app, &mut s);
                        s.current_file = Some(target.to_string_lossy().into_owned());
                        app.set_preview_title(trimmed.into());
                        app.set_preview_meta("0 B".into());
                        app.set_preview_rating(0);
                        app.set_preview_is_image(false);
                        app.set_preview_text("".into());
                        app.set_preview_dirty(false);
                        app.set_preview_open(true);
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

    app.on_toggle_selection({
        let (weak, session) = (app.as_weak(), session.clone());
        move |index| {
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::LongPress);
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            toggle_selection_at(&app, &mut s, index as usize);
        }
    });

    app.on_select_all_entries({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            let model = app.get_entries();
            let count = model.row_count();
            for idx in 0..count {
                if let Some(mut row) = model.row_data(idx) {
                    if !row.is_dir {
                        s.selected_paths.insert(row.path.to_string());
                        row.selected = true;
                        model.set_row_data(idx, row);
                    }
                }
            }
            app.set_selection_count(s.selected_paths.len() as i32);
        }
    });

    app.on_clear_selection({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            clear_all_selection(&app, &mut s);
        }
    });

    app.on_favorite_selected({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Confirm);
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            let cache_dir = s.data_dir.join("cache");
            let paths: Vec<String> = s.selected_paths.iter().cloned().collect();
            for p in paths {
                let target = match s.mode {
                    SourceMode::Local => p,
                    SourceMode::Remote => disk_cache_path(&cache_dir, &p)
                        .to_string_lossy()
                        .into_owned(),
                };
                let target_path = Path::new(&target);
                let _ = s.catalog.index_file(target_path);
                let _ = s.catalog.set_rating(target_path, 5);
            }
            clear_all_selection(&app, &mut s);
            sync_entries(&app, &mut s);
            sync_collections(&app, &mut s);
            app.set_status_message("Rated selected items 5★".into());
        }
    });

    app.on_select_collection_tag({
        let (weak, session) = (app.as_weak(), session.clone());
        move |tag| {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            s.active_collection_tag = tag.to_string();
            sync_collections(&app, &mut s);
        }
    });

    app.on_create_collection({
        let (weak, session) = (app.as_weak(), session.clone());
        move |name| {
            let trimmed = name.trim().to_string();
            if trimmed.is_empty() {
                return;
            }
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Confirm);
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            if !s.custom_tags.iter().any(|t| t == &trimmed) {
                s.custom_tags.push(trimmed.clone());
            }
            if !s.selected_paths.is_empty() {
                let cache_dir = s.data_dir.join("cache");
                let paths: Vec<String> = s.selected_paths.iter().cloned().collect();
                for p in paths {
                    let target = match s.mode {
                        SourceMode::Local => p,
                        SourceMode::Remote => disk_cache_path(&cache_dir, &p)
                            .to_string_lossy()
                            .into_owned(),
                    };
                    let target_path = Path::new(&target);
                    let _ = s.catalog.index_file(target_path);
                    let _ = s.catalog.add_tag(target_path, &trimmed);
                }
                clear_all_selection(&app, &mut s);
                app.set_status_message(format!("Added to \"{trimmed}\"").into());
            } else {
                s.active_collection_tag = trimmed.clone();
                app.set_active_collection_tag(trimmed.into());
            }
            sync_collections(&app, &mut s);
        }
    });

    app.on_add_selected_to_collection({
        let (weak, session) = (app.as_weak(), session.clone());
        move |tag| {
            let tag = tag.trim().to_string();
            if tag.is_empty() {
                return;
            }
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Confirm);
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            let cache_dir = s.data_dir.join("cache");
            let paths: Vec<String> = s.selected_paths.iter().cloned().collect();
            for p in paths {
                let target = match s.mode {
                    SourceMode::Local => p,
                    SourceMode::Remote => disk_cache_path(&cache_dir, &p)
                        .to_string_lossy()
                        .into_owned(),
                };
                let target_path = Path::new(&target);
                let _ = s.catalog.index_file(target_path);
                let _ = s.catalog.add_tag(target_path, &tag);
            }
            clear_all_selection(&app, &mut s);
            sync_collections(&app, &mut s);
            app.set_status_message(format!("Added to \"{tag}\"").into());
        }
    });

    app.on_open_collection_actions({
        let (weak, session) = (app.as_weak(), session.clone());
        move |idx| {
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::LongPress);
            let Some(app) = weak.upgrade() else { return };
            let Some(row) = app.get_collection_entries().row_data(idx as usize) else {
                return;
            };
            let mut s = session.borrow_mut();
            s.pending_action_path = Some(row.path.to_string());
            app.set_collection_item_sheet_title(row.name.clone());
            app.set_action_sheet_title(row.name);
            app.set_collection_item_sheet_open(true);
        }
    });

    app.on_remove_from_active_collection({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Confirm);
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            let Some(path) = s.pending_action_path.take() else {
                return;
            };
            let tag = s.active_collection_tag.clone();
            if !tag.is_empty() {
                let _ = s.catalog.remove_tag(Path::new(&path), &tag);
                sync_collections(&app, &mut s);
                app.set_status_message(format!("Removed from \"{tag}\"").into());
            }
        }
    });

    app.on_confirm_delete_selected({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            origiri_android::haptic::perform(origiri_android::haptic::HapticKind::Confirm);
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            let paths: Vec<String> = s.selected_paths.drain().collect();
            app.set_selection_count(0);
            match s.mode {
                SourceMode::Local => {
                    for p in paths {
                        let _ = std::fs::remove_file(&p);
                    }
                    s.explorer.refresh();
                    sync_entries(&app, &mut s);
                }
                SourceMode::Remote => {
                    let dir = s.remote_dir.clone();
                    app.set_loading(true);
                    for p in paths {
                        s.worker.delete_file(p, dir.clone(), post_remote_event);
                    }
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

    app.on_perf_start({
        let weak = app.as_weak();
        move || {
            diag::start();
            PERF_MONITOR.with(|m| {
                *m.borrow_mut() = Some(diag::perf::FrameMonitor::start(
                    diag_marks::attribute_frame_label,
                ));
            });
            if let Some(app) = weak.upgrade() {
                app.set_perf_recording(true);
                app.set_perf_has_data(false);
                app.set_perf_summary("".into());
                app.set_status_message("Recording. Scroll, then tap Stop.".into());
            }
        }
    });

    app.on_perf_stop({
        let weak = app.as_weak();
        move || {
            diag::stop();
            PERF_MONITOR.with(|m| *m.borrow_mut() = None);
            if let Some(app) = weak.upgrade() {
                let sum = diag::summary();
                app.set_perf_recording(false);
                app.set_perf_has_data(true);
                app.set_perf_summary(
                    format!("{:.1}s · {} frames", sum.recorded_seconds, sum.frame_count).into(),
                );
                app.set_status_message("Stopped. Tap Share to export.".into());
            }
        }
    });

    app.on_perf_share({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            if diag::is_recording() {
                diag::stop();
                PERF_MONITOR.with(|m| *m.borrow_mut() = None);
            }
            let Some(app) = weak.upgrade() else { return };
            let sum = diag::summary();
            app.set_perf_recording(false);
            app.set_perf_has_data(true);
            app.set_perf_summary(
                format!("{:.1}s · {} frames", sum.recorded_seconds, sum.frame_count).into(),
            );
            let s = session.borrow();
            let context = serde_json::json!({
                "source_mode": if s.mode == SourceMode::Local { "local" } else { "remote" },
                "view_mode": app.get_view_mode(),
                "entries": s.entry_paths.len(),
                "collection_entries": s.collection_paths.len(),
                "thumbs_cached": s.thumbs.len(),
                "placements_files": s.masonry_models[0].row_count(),
                "build": if cfg!(debug_assertions) { "debug" } else { "release" },
            });
            let dir = s.data_dir.join("perf");
            let _ = std::fs::create_dir_all(&dir);
            let file = dir.join("mumeum-perf.json");
            if let Err(e) = std::fs::write(&file, diag::report_json(&context)) {
                app.set_status_message(format!("Report write failed: {e}").into());
                return;
            }
            // Fallback for receivers that cannot read the share URI: also drop a copy in the
            // public Download folder so it can be picked from the receiver's own file picker.
            #[cfg(target_os = "android")]
            let public_copy = {
                let dst = Path::new("/storage/emulated/0/Download/mumeum-perf.json");
                std::fs::copy(&file, dst).ok().map(|_| dst.display().to_string())
            };
            #[cfg(target_os = "android")]
            match origiri_android::share::share_file(&file.to_string_lossy(), "application/json") {
                Ok(()) => app.set_status_message(
                    public_copy
                        .map(|p| format!("Also saved: {p}"))
                        .unwrap_or_default()
                        .into(),
                ),
                Err(e) => app.set_status_message(format!("Share failed: {e}").into()),
            }
            #[cfg(not(target_os = "android"))]
            app.set_status_message(format!("Report saved: {}", file.display()).into());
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

    app.on_pick_local_folder({
        let weak = app.as_weak();
        move || {
            origiri_android::haptic::tap();
            #[cfg(target_os = "android")]
            {
                if let Some(app) = weak.upgrade() {
                    app.set_has_all_files_access(
                        origiri_android::storage_access::has_all_files_access(),
                    );
                }
                origiri_android::storage_access::pick_folder();
            }
            #[cfg(not(target_os = "android"))]
            if let Some(app) = weak.upgrade() {
                app.set_status_message("Folder picker is available on Android".into());
            }
        }
    });

    app.on_request_storage_access({
        let _weak = app.as_weak();
        move || {
            origiri_android::haptic::tap();
            origiri_android::storage_access::request_all_files_access();
            #[cfg(target_os = "android")]
            if let Some(app) = _weak.upgrade() {
                app.set_has_all_files_access(
                    origiri_android::storage_access::has_all_files_access(),
                );
            }
        }
    });

    app.on_reset_local_folder({
        let (weak, session) = (app.as_weak(), session.clone());
        let local_root_config = local_root_config.clone();
        move || {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            let _ = std::fs::remove_file(&local_root_config);
            let mut s = session.borrow_mut();
            s.selected_paths.clear();
            s.mode = SourceMode::Local;
            let root_str = s.root_dir.to_string_lossy().to_string();
            s.explorer = Explorer::unrestricted(&root_str);
            app.set_local_root_path(root_str.into());
            sync_entries(&app, &mut s);
            app.set_status_message("Reset to app storage".into());
        }
    });

    app.on_view_mode_changed({
        let (weak, session) = (app.as_weak(), session.clone());
        let path = appearance_path.clone();
        move |view_mode| {
            origiri_android::haptic::tap();
            let mut settings = load_appearance(&path);
            settings.view_mode = view_mode;
            save_appearance(&path, &settings);
            if view_mode == 2
                && let Some(app) = weak.upgrade()
            {
                let tab = app.get_active_tab();
                if tab == 0 || tab == 1 {
                    relayout_masonry(&app, &mut session.borrow_mut(), tab);
                }
            }
        }
    });

    app.on_sort_mode_changed({
        let (weak, session) = (app.as_weak(), session.clone());
        move |sort_mode| {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            s.sort_mode = sort_mode;
            sync_entries(&app, &mut s);
        }
    });

    app.on_prefetch_current_dir({
        let (weak, session) = (app.as_weak(), session.clone());
        move || {
            origiri_android::haptic::tap();
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            if s.mode != SourceMode::Remote {
                return;
            }
            let count = s.entry_paths.len();
            request_thumbs_for_range(&mut s, 0, 0, count);
            app.set_status_message(format!("Caching {count} remote items...").into());
        }
    });

    app.on_masonry_layout_requested({
        let (weak, session) = (app.as_weak(), session.clone());
        move |tab, avail_w, col_w| {
            let Some(app) = weak.upgrade() else { return };
            let idx = if tab == 1 { 1 } else { 0 };
            let mut s = session.borrow_mut();
            s.masonry_dims[idx] = (avail_w, col_w);
            relayout_masonry(&app, &mut s, tab);
        }
    });

    app.on_masonry_viewport_changed({
        let (weak, session) = (app.as_weak(), session.clone());
        move |tab, top, height| {
            let _p = diag::perf::scope("viewport_changed_cb");
            diag::perf::mark(diag_marks::VIEWPORT);
            let Some(app) = weak.upgrade() else { return };
            let idx = if tab == 1 { 1 } else { 0 };
            let mut s = session.borrow_mut();
            s.masonry_viewports[idx] = (top, height);
            sync_masonry_window(&app, &mut s, tab, false);
        }
    });

    app.on_create_folder({
        let (weak, session) = (app.as_weak(), session.clone());
        move |name| {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return;
            }
            let Some(app) = weak.upgrade() else { return };
            let mut s = session.borrow_mut();
            match s.mode {
                SourceMode::Local => {
                    let target = Path::new(s.explorer.current()).join(trimmed);
                    if std::fs::create_dir_all(&target).is_ok() {
                        s.explorer.refresh();
                        sync_entries(&app, &mut s);
                        app.set_status_message(format!("Created folder {trimmed}").into());
                        origiri_android::haptic::perform(
                            origiri_android::haptic::HapticKind::Confirm,
                        );
                    }
                }
                SourceMode::Remote => {
                    let rel = if s.remote_dir.is_empty() {
                        format!("{trimmed}/.keep")
                    } else {
                        format!("{}/{trimmed}/.keep", s.remote_dir)
                    };
                    let dir = s.remote_dir.clone();
                    app.set_loading(true);
                    s.worker
                        .save_file(rel, Vec::new(), true, dir, post_remote_event);
                }
            }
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
                view_mode: app.get_view_mode(),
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
