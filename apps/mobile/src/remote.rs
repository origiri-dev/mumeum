use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;

use serde::{Deserialize, Serialize};
use tomet_auth::{
    AuthError, AuthMethod, AuthScope, ExposeSecret, SecretStore, SecretStoreError, SecretString,
    TokenProvider,
};
use tomet_auth_android::AndroidKeystoreSecretStore;
use tomet_remote::{
    BlobId, CachedFile, LocalCache, MANIFEST_KEY, MemoryCache, RemoteDirEntry, RemoteStore,
    StoreError, VaultManifest, VersionedFile, normalize_vault_path,
};
use tomet_remote_webdav::{UreqTransport, WebDavStore};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WebDavProfile {
    pub url: String,
    pub username: String,
}

/// File-backed `SecretStore` keeping secrets out of `webdav.json` with `0600` permissions on Unix.
#[derive(Debug, Clone)]
pub struct FileSecretStore {
    dir: PathBuf,
    mem: Arc<RwLock<HashMap<String, SecretString>>>,
}

impl FileSecretStore {
    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        Self {
            dir,
            mem: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn key_path(&self, key: &str) -> PathBuf {
        let id = BlobId::from_bytes(key.as_bytes());
        self.dir.join(format!("{}.secret", id.as_str()))
    }
}

impl SecretStore for FileSecretStore {
    fn get(&self, key: &str) -> Result<Option<SecretString>, SecretStoreError> {
        if let Ok(guard) = self.mem.read() {
            if let Some(val) = guard.get(key) {
                return Ok(Some(val.clone()));
            }
        }
        let path = self.key_path(key);
        match std::fs::read_to_string(&path) {
            Ok(raw) => {
                let secret = SecretString::new(raw.into());
                if let Ok(mut guard) = self.mem.write() {
                    guard.insert(key.to_string(), secret.clone());
                }
                Ok(Some(secret))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SecretStoreError::Io(e.to_string())),
        }
    }

    fn set(&self, key: &str, value: &SecretString) -> Result<(), SecretStoreError> {
        let path = self.key_path(key);
        std::fs::write(&path, value.expose_secret().as_bytes())
            .map_err(|e| SecretStoreError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        if let Ok(mut guard) = self.mem.write() {
            guard.insert(key.to_string(), value.clone());
        }
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), SecretStoreError> {
        let path = self.key_path(key);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(SecretStoreError::Io(e.to_string())),
        }
        if let Ok(mut guard) = self.mem.write() {
            guard.remove(key);
        }
        Ok(())
    }
}

pub fn secret_key_for_webdav(url: &str) -> String {
    format!("webdav:{url}")
}

pub fn load_saved_profile(config_path: &Path) -> Option<WebDavProfile> {
    let bytes = std::fs::read(config_path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save_profile(config_path: &Path, profile: &WebDavProfile) -> std::io::Result<()> {
    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(profile)?;
    std::fs::write(config_path, json)
}

#[derive(Debug, Clone)]
pub enum MobileSecretStore {
    File(FileSecretStore),
    Android(AndroidKeystoreSecretStore),
}

impl MobileSecretStore {
    pub fn for_app(dir: PathBuf) -> Self {
        #[cfg(target_os = "android")]
        {
            Self::Android(AndroidKeystoreSecretStore::new(dir))
        }
        #[cfg(not(target_os = "android"))]
        {
            Self::File(FileSecretStore::new(dir))
        }
    }
}

impl SecretStore for MobileSecretStore {
    fn get(&self, key: &str) -> Result<Option<SecretString>, SecretStoreError> {
        match self {
            Self::File(s) => s.get(key),
            Self::Android(s) => s.get(key),
        }
    }

    fn set(&self, key: &str, value: &SecretString) -> Result<(), SecretStoreError> {
        match self {
            Self::File(s) => s.set(key, value),
            Self::Android(s) => s.set(key, value),
        }
    }

    fn delete(&self, key: &str) -> Result<(), SecretStoreError> {
        match self {
            Self::File(s) => s.delete(key),
            Self::Android(s) => s.delete(key),
        }
    }
}

#[derive(Debug, Clone)]
struct WebDavTokenProvider {
    username: String,
    store: MobileSecretStore,
}

impl TokenProvider for WebDavTokenProvider {
    fn resolve(&self, scope: &AuthScope) -> Result<AuthMethod, AuthError> {
        let key = scope.storage_key();
        let secret = self.store.get(&key)?;
        match (self.username.is_empty(), secret) {
            (true, None) => Ok(AuthMethod::None),
            (true, Some(s)) if s.expose_secret().is_empty() => Ok(AuthMethod::None),
            (true, Some(s)) => Ok(AuthMethod::Bearer(s)),
            (false, Some(s)) => Ok(AuthMethod::Basic {
                username: self.username.clone(),
                password: s,
            }),
            (false, None) => Ok(AuthMethod::Basic {
                username: self.username.clone(),
                password: SecretString::new("".into()),
            }),
        }
    }

    fn invalidate(&self, scope: &AuthScope) -> Result<(), AuthError> {
        self.store.delete(&scope.storage_key())?;
        Ok(())
    }
}

struct RemoteSession {
    store: WebDavStore<UreqTransport, WebDavTokenProvider>,
    mem_cache: MemoryCache,
    cache_dir: PathBuf,
    etags: HashMap<String, String>,
    has_tomet_index: bool,
}

impl RemoteSession {
    fn connect(
        profile: &WebDavProfile,
        password: SecretString,
        secret_store: MobileSecretStore,
        cache_dir: PathBuf,
    ) -> Result<Self, StoreError> {
        let scope = AuthScope::new("webdav", &profile.url);
        let _ = secret_store.set(&scope.storage_key(), &password);

        let provider = WebDavTokenProvider {
            username: profile.username.clone(),
            store: secret_store,
        };
        let store = WebDavStore::new(&profile.url, scope, provider);
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| StoreError::Backend(format!("cache dir failed: {e}")))?;

        let _ = store.list_dir("")?;
        let has_tomet_index = matches!(
            store.get_file(MANIFEST_KEY),
            Ok(Some(f)) if serde_json::from_slice::<VaultManifest>(&f.data).is_ok()
        );

        Ok(Self {
            store,
            mem_cache: MemoryCache::new(),
            cache_dir,
            etags: HashMap::new(),
            has_tomet_index,
        })
    }

    fn disk_path(&self, path: &str) -> PathBuf {
        let norm = normalize_vault_path(path);
        self.cache_dir.join("files").join(norm)
    }

    fn cache_put(&mut self, path: &str, data: &[u8], etag: &str) {
        let _ = self.mem_cache.put_file(
            path,
            CachedFile {
                data: data.to_vec(),
                etag: Some(etag.to_string()),
                content_hash: BlobId::from_bytes(data),
                protected: false,
            },
        );
        let disk = self.disk_path(path);
        if let Some(parent) = disk.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&disk, data);
        self.etags.insert(path.to_string(), etag.to_string());
    }

    fn list_dir(&self, path: &str) -> Result<Vec<RemoteDirEntry>, StoreError> {
        self.store.list_dir(path)
    }

    fn fetch_file(&mut self, path: &str, force_refresh: bool) -> Result<VersionedFile, StoreError> {
        if !force_refresh {
            if let Ok(Some(cached)) = self.mem_cache.get_file(path) {
                let etag = cached
                    .etag
                    .or_else(|| self.etags.get(path).cloned())
                    .unwrap_or_default();
                return Ok(VersionedFile {
                    data: cached.data,
                    etag,
                });
            }
            let disk = self.disk_path(path);
            if let Ok(data) = std::fs::read(&disk) {
                let etag = self.etags.get(path).cloned().unwrap_or_default();
                let _ = self.mem_cache.put_file(
                    path,
                    CachedFile {
                        data: data.clone(),
                        etag: if etag.is_empty() {
                            None
                        } else {
                            Some(etag.clone())
                        },
                        content_hash: BlobId::from_bytes(&data),
                        protected: false,
                    },
                );
                return Ok(VersionedFile { data, etag });
            }
        }

        let Some(file) = self.store.get_file(path)? else {
            return Err(StoreError::Backend(format!("file not found: {path}")));
        };
        self.cache_put(path, &file.data, &file.etag);
        Ok(file)
    }

    fn save_file(&mut self, path: &str, data: &[u8]) -> Result<String, StoreError> {
        let expected_etag = self.etags.get(path).map(String::as_str);
        let new_etag = self.store.put_file(path, data, expected_etag)?;
        self.cache_put(path, data, &new_etag);
        Ok(new_etag)
    }

    fn delete_file(&mut self, path: &str) -> Result<(), StoreError> {
        self.store.delete_file(path)?;
        self.etags.remove(path);
        let _ = self.mem_cache.delete_file(path);
        let _ = std::fs::remove_file(self.disk_path(path));
        Ok(())
    }
}

pub enum RemoteEvent {
    Connected {
        has_tomet_index: bool,
        root_entries: Vec<RemoteDirEntry>,
    },
    DirListed {
        dir: String,
        entries: Vec<RemoteDirEntry>,
    },
    FileFetched {
        path: String,
        name: String,
        data: Vec<u8>,
    },
    ThumbPrefetched {
        path: String,
    },
    FileSaved {
        path: String,
        created: bool,
        dir: String,
    },
    FileDeleted {
        dir: String,
    },
    Disconnected,
    Error(String),
}

enum WorkerCmd {
    Connect {
        profile: WebDavProfile,
        password: SecretString,
        cache_dir: PathBuf,
        callback: Box<dyn FnOnce(RemoteEvent) + Send>,
    },
    Disconnect {
        callback: Box<dyn FnOnce(RemoteEvent) + Send>,
    },
    ListDir {
        dir: String,
        callback: Box<dyn FnOnce(RemoteEvent) + Send>,
    },
    FetchFile {
        path: String,
        name: String,
        force_refresh: bool,
        callback: Box<dyn FnOnce(RemoteEvent) + Send>,
    },
    SaveFile {
        path: String,
        data: Vec<u8>,
        created: bool,
        dir: String,
        callback: Box<dyn FnOnce(RemoteEvent) + Send>,
    },
    DeleteFile {
        path: String,
        dir: String,
        callback: Box<dyn FnOnce(RemoteEvent) + Send>,
    },
}

struct PrefetchClient {
    store: WebDavStore<UreqTransport, WebDavTokenProvider>,
    cache_dir: PathBuf,
}

struct PrefetchJob {
    path: String,
    index: usize,
    generation: u64,
}

struct PrefetchQueueState {
    generation: u64,
    visible_range: (usize, usize),
    pending: Vec<PrefetchJob>,
    client: Option<Arc<PrefetchClient>>,
    callback: Option<Arc<dyn Fn(RemoteEvent) + Send + Sync>>,
}

/// Non-blocking WebDAV worker executing network operations off the Slint UI thread.
pub struct RemoteWorker {
    tx: Sender<WorkerCmd>,
    prefetch: Arc<(Mutex<PrefetchQueueState>, Condvar)>,
}

impl RemoteWorker {
    pub fn spawn(secret_store: MobileSecretStore) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let prefetch = Arc::new((
            Mutex::new(PrefetchQueueState {
                generation: 0,
                visible_range: (0, 24),
                pending: Vec::new(),
                client: None,
                callback: None,
            }),
            Condvar::new(),
        ));

        let prefetch_worker = prefetch.clone();
        thread::spawn(move || {
            let (lock, cvar) = &*prefetch_worker;
            loop {
                let (job, client, callback) = {
                    let mut state = lock.lock().expect("prefetch queue lock");
                    loop {
                        let current_gen = state.generation;
                        let (vis_start, vis_end) = state.visible_range;
                        state.pending.retain(|j| {
                            j.generation == current_gen && j.index >= vis_start && j.index < vis_end
                        });
                        if let (Some(client), false) =
                            (state.client.as_ref().cloned(), state.pending.is_empty())
                        {
                            let center = (vis_start + vis_end) / 2;
                            let best_idx = state
                                .pending
                                .iter()
                                .enumerate()
                                .min_by_key(|(_, j)| j.index.abs_diff(center))
                                .map(|(i, _)| i)
                                .unwrap();
                            let job = state.pending.swap_remove(best_idx);
                            let cb = state.callback.clone();
                            break (job, client, cb);
                        }
                        state = cvar.wait(state).expect("prefetch queue condvar");
                    }
                };

                let disk = disk_cache_path(&client.cache_dir, &job.path);
                if disk.exists() {
                    if let Some(cb) = callback {
                        cb(RemoteEvent::ThumbPrefetched { path: job.path });
                    }
                    continue;
                }
                if let Ok(Some(file)) = client.store.get_file(&job.path) {
                    if let Some(parent) = disk.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::write(&disk, &file.data);
                    if let Some(cb) = callback {
                        cb(RemoteEvent::ThumbPrefetched { path: job.path });
                    }
                }
            }
        });

        let prefetch_cmd = prefetch.clone();
        thread::spawn(move || {
            let mut session: Option<RemoteSession> = None;
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    WorkerCmd::Connect {
                        profile,
                        password,
                        cache_dir,
                        callback,
                    } => {
                        let ev = match RemoteSession::connect(
                            &profile,
                            password,
                            secret_store.clone(),
                            cache_dir.clone(),
                        ) {
                            Ok(s) => {
                                let has_tomet_index = s.has_tomet_index;
                                let root_entries = s.list_dir("").unwrap_or_default();
                                session = Some(s);

                                let scope = AuthScope::new("webdav", &profile.url);
                                let provider = WebDavTokenProvider {
                                    username: profile.username.clone(),
                                    store: secret_store.clone(),
                                };
                                let client = Arc::new(PrefetchClient {
                                    store: WebDavStore::new(&profile.url, scope, provider),
                                    cache_dir,
                                });
                                let (lock, cvar) = &*prefetch_cmd;
                                let mut p = lock.lock().expect("prefetch queue lock");
                                p.generation = p.generation.wrapping_add(1);
                                p.pending.clear();
                                p.client = Some(client);
                                cvar.notify_one();

                                RemoteEvent::Connected {
                                    has_tomet_index,
                                    root_entries,
                                }
                            }
                            Err(e) => RemoteEvent::Error(format!("Connection failed: {e}")),
                        };
                        callback(ev);
                    }
                    WorkerCmd::Disconnect { callback } => {
                        session = None;
                        let (lock, cvar) = &*prefetch_cmd;
                        let mut p = lock.lock().expect("prefetch queue lock");
                        p.generation = p.generation.wrapping_add(1);
                        p.pending.clear();
                        p.client = None;
                        cvar.notify_one();
                        callback(RemoteEvent::Disconnected);
                    }
                    WorkerCmd::ListDir { dir, callback } => {
                        let ev = match &session {
                            Some(s) => match s.list_dir(&dir) {
                                Ok(entries) => RemoteEvent::DirListed { dir, entries },
                                Err(e) => RemoteEvent::Error(format!("WebDAV error: {e}")),
                            },
                            None => RemoteEvent::Error("Not connected".to_string()),
                        };
                        callback(ev);
                    }
                    WorkerCmd::FetchFile {
                        path,
                        name,
                        force_refresh,
                        callback,
                    } => {
                        let ev = match &mut session {
                            Some(s) => match s.fetch_file(&path, force_refresh) {
                                Ok(f) => RemoteEvent::FileFetched {
                                    path,
                                    name,
                                    data: f.data,
                                },
                                Err(e) => RemoteEvent::Error(format!("Fetch failed: {e}")),
                            },
                            None => RemoteEvent::Error("Not connected".to_string()),
                        };
                        callback(ev);
                    }
                    WorkerCmd::SaveFile {
                        path,
                        data,
                        created,
                        dir,
                        callback,
                    } => {
                        let ev = match &mut session {
                            Some(s) => match s.save_file(&path, &data) {
                                Ok(_) => RemoteEvent::FileSaved { path, created, dir },
                                Err(e) => RemoteEvent::Error(format!("Save failed: {e}")),
                            },
                            None => RemoteEvent::Error("Not connected".to_string()),
                        };
                        callback(ev);
                    }
                    WorkerCmd::DeleteFile {
                        path,
                        dir,
                        callback,
                    } => {
                        let ev = match &mut session {
                            Some(s) => match s.delete_file(&path) {
                                Ok(()) => RemoteEvent::FileDeleted { dir },
                                Err(e) => RemoteEvent::Error(format!("Delete failed: {e}")),
                            },
                            None => RemoteEvent::Error("Not connected".to_string()),
                        };
                        callback(ev);
                    }
                }
            }
        });
        Self { tx, prefetch }
    }

    pub fn connect(
        &self,
        profile: WebDavProfile,
        password: SecretString,
        cache_dir: PathBuf,
        callback: impl FnOnce(RemoteEvent) + Send + 'static,
    ) {
        let _ = self.tx.send(WorkerCmd::Connect {
            profile,
            password,
            cache_dir,
            callback: Box::new(callback),
        });
    }

    pub fn disconnect(&self, callback: impl FnOnce(RemoteEvent) + Send + 'static) {
        let _ = self.tx.send(WorkerCmd::Disconnect {
            callback: Box::new(callback),
        });
    }

    pub fn list_dir(&self, dir: String, callback: impl FnOnce(RemoteEvent) + Send + 'static) {
        let _ = self.tx.send(WorkerCmd::ListDir {
            dir,
            callback: Box::new(callback),
        });
    }

    pub fn fetch_file(
        &self,
        path: String,
        name: String,
        force_refresh: bool,
        callback: impl FnOnce(RemoteEvent) + Send + 'static,
    ) {
        let _ = self.tx.send(WorkerCmd::FetchFile {
            path,
            name,
            force_refresh,
            callback: Box::new(callback),
        });
    }

    pub fn reset_prefetch_generation(&self, visible_range: (usize, usize)) {
        let (lock, cvar) = &*self.prefetch;
        let mut p = lock.lock().expect("prefetch queue lock");
        p.generation = p.generation.wrapping_add(1);
        p.visible_range = visible_range;
        p.pending.clear();
        cvar.notify_one();
    }

    pub fn update_prefetch_visible(
        &self,
        visible_range: (usize, usize),
        jobs: Vec<(String, usize)>,
        callback: impl Fn(RemoteEvent) + Send + Sync + 'static,
    ) {
        let (lock, cvar) = &*self.prefetch;
        let mut p = lock.lock().expect("prefetch queue lock");
        p.visible_range = visible_range;
        if p.callback.is_none() {
            p.callback = Some(Arc::new(callback));
        }
        let current_gen = p.generation;
        for (path, index) in jobs {
            if !p
                .pending
                .iter()
                .any(|j| j.generation == current_gen && j.path == path)
            {
                p.pending.push(PrefetchJob {
                    path,
                    index,
                    generation: current_gen,
                });
            }
        }
        cvar.notify_one();
    }

    pub fn save_file(
        &self,
        path: String,
        data: Vec<u8>,
        created: bool,
        dir: String,
        callback: impl FnOnce(RemoteEvent) + Send + 'static,
    ) {
        let _ = self.tx.send(WorkerCmd::SaveFile {
            path,
            data,
            created,
            dir,
            callback: Box::new(callback),
        });
    }

    pub fn delete_file(
        &self,
        path: String,
        dir: String,
        callback: impl FnOnce(RemoteEvent) + Send + 'static,
    ) {
        let _ = self.tx.send(WorkerCmd::DeleteFile {
            path,
            dir,
            callback: Box::new(callback),
        });
    }
}

pub fn disk_cache_path(cache_dir: &Path, remote_path: &str) -> PathBuf {
    cache_dir.join("files").join(normalize_vault_path(remote_path))
}

pub fn dir_size_bytes(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(m) = entry.metadata() {
                total += m.len();
            }
        }
    }
    total
}
