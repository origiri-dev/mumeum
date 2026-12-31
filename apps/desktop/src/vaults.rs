//! Manages active and recent Vaults via `origiri-config::vault` and pushes them to `SettingsState` and menus.

use std::path::{Path, PathBuf};

use origiri_config::vault;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{AppWindow, SettingsState, VaultRow};

pub fn initial_vault() -> Option<PathBuf> {
    vault::active_vault().filter(|p| p.is_dir())
}

pub fn set_active(path: &Path) {
    let _ = vault::set_active_vault(path);
}

pub fn forget(path: &Path) {
    let _ = vault::remove_recent_vault(path);
}

pub fn show(app: &AppWindow, current: Option<&Path>) {
    let rows: Vec<VaultRow> = vault::recent_vaults()
        .into_iter()
        .map(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned());
            let is_current = current.is_some_and(|c| c == p.as_path());
            VaultRow {
                exists: p.is_dir(),
                path: p.to_string_lossy().into_owned().into(),
                name: name.into(),
                current: is_current,
            }
        })
        .collect();
    app.global::<SettingsState>()
        .set_recent_vaults(ModelRc::new(VecModel::from(rows)));
}
