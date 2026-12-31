#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod collections;
mod explorer;
mod index_service;
mod inspector;
mod panes;
mod preview;
mod settings;
mod shortcuts;
mod theme;
mod thumbs;
mod vaults;
mod window_chrome;

use std::path::PathBuf;
use std::rc::Rc;

use mumeum_preview::media;
use slint::{ComponentHandle, ModelRc, VecModel};

slint::include_modules!();
origiri_workspace::pane_window!(AppWindow, |_window, _view| Default::default());
origiri_workspace::layout_settings!(AppWindow);

fn build_app_menus() -> Vec<MenuBarMenu> {
    vec![
        MenuBarMenu {
            id: "file".into(),
            label: "File".into(),
            items: ModelRc::new(VecModel::from(vec![
                MenuEntry {
                    id: "open-vault".into(),
                    label: "Open Vault...".into(),
                    enabled: true,
                    ..Default::default()
                },
                MenuEntry {
                    id: "close-vault".into(),
                    label: "Close Vault".into(),
                    enabled: true,
                    ..Default::default()
                },
                MenuEntry {
                    id: "open-folder".into(),
                    label: "Open Folder...".into(),
                    enabled: true,
                    ..Default::default()
                },
                MenuEntry {
                    id: "settings".into(),
                    label: "Settings...".into(),
                    enabled: true,
                    ..Default::default()
                },
            ])),
            ..Default::default()
        },
        MenuBarMenu {
            id: "view".into(),
            label: "View".into(),
            items: ModelRc::new(VecModel::from(vec![
                MenuEntry {
                    id: "collections".into(),
                    label: "Collections".into(),
                    enabled: true,
                    ..Default::default()
                },
                MenuEntry {
                    id: "explorer".into(),
                    label: "Explorer".into(),
                    enabled: true,
                    ..Default::default()
                },
                MenuEntry {
                    id: "inspector".into(),
                    label: "Inspector".into(),
                    enabled: true,
                    ..Default::default()
                },
                MenuEntry {
                    id: "preview".into(),
                    label: "Preview".into(),
                    enabled: true,
                    ..Default::default()
                },
                MenuEntry {
                    id: "properties".into(),
                    label: "Properties".into(),
                    enabled: true,
                    ..Default::default()
                },
                MenuEntry {
                    id: "settings".into(),
                    label: "Settings".into(),
                    enabled: true,
                    ..Default::default()
                },
            ])),
            ..Default::default()
        },
    ]
}

fn main() -> Result<(), slint::PlatformError> {
    origiri_config::identity::set_app_identity("dev", "mumeum", "mumeum", ".mumeum");

    if let Err(err) = slint::BackendSelector::new()
        .with_winit_window_attributes_hook(theme::window_attributes)
        .select()
    {
        eprintln!("mumeum: backend selector notice: {err}");
    }

    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let arg_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .filter(|p| p.is_dir());

    let initial_vault = arg_dir.clone().or_else(vaults::initial_vault);
    let start_dir = initial_vault
        .clone()
        .or(arg_dir)
        .unwrap_or_else(|| home.clone());

    let app = AppWindow::new()?;
    theme::apply_theme(&app);
    window_chrome::wire(&app);
    app.set_picker_items(ModelRc::new(VecModel::from(panes::picker_items())));
    app.set_app_menus(ModelRc::new(VecModel::from(build_app_menus())));

    let index = index_service::IndexService::open_default();
    let workspace = panes::wire(&app, initial_vault.is_some());
    let settings_binding = settings::SettingsBinding::install(&app);
    let inspector_binding = inspector::InspectorBinding::install(&app, index.clone());
    let preview_binding = preview::PreviewBinding::install(&app);
    let collections_binding = collections::CollectionsBinding::install(
        &app,
        index.clone(),
        {
            let preview_binding = preview_binding.clone();
            let inspector_binding = inspector_binding.clone();
            move |maybe_path| match maybe_path {
                Some(path) => {
                    inspector_binding.inspect(path.clone());
                    if media::kind_of(&path).is_some() {
                        preview_binding.open(path);
                    }
                }
                None => inspector_binding.clear(),
            }
        },
        {
            let preview_binding = preview_binding.clone();
            move |path| {
                if media::kind_of(&path).is_some() {
                    preview_binding.open(path);
                    panes::open_view("preview", "Preview");
                }
            }
        },
    );

    let explorer_binding = explorer::ExplorerBinding::install(
        &app,
        start_dir,
        home.clone(),
        index.clone(),
        {
            let preview_binding = preview_binding.clone();
            move |path| {
                if media::kind_of(&path).is_some() {
                    preview_binding.open(path);
                    panes::open_view("preview", "Preview");
                    true
                } else {
                    false
                }
            }
        },
        {
            let preview_binding = preview_binding.clone();
            let inspector_binding = inspector_binding.clone();
            move |maybe_path| match maybe_path {
                Some(path) => {
                    inspector_binding.inspect(path.clone());
                    if media::kind_of(&path).is_some() {
                        preview_binding.open(path);
                    }
                }
                None => inspector_binding.clear(),
            }
        },
        {
            let inspector_binding = inspector_binding.clone();
            let collections_binding = collections_binding.clone();
            move |path| {
                inspector_binding.refresh_if_current(&path);
                collections_binding.reload();
            }
        },
    );

    {
        let collections_binding = collections_binding.clone();
        app.global::<InspectorState>()
            .on_color_clicked(move |hex| {
                collections_binding.filter_by_hex(hex.as_str());
                panes::open_view("collections", "Collections");
            });
    }

    let apply_vault: Rc<dyn Fn(Option<PathBuf>)> = Rc::new({
        let app_weak = app.as_weak();
        let index = index.clone();
        let settings_binding = settings_binding.clone();
        let collections_binding = collections_binding.clone();
        let explorer_binding = explorer_binding.clone();
        let inspector_binding = inspector_binding.clone();
        let home = home.clone();
        move |vault_opt: Option<PathBuf>| {
            if let Some(ref v) = vault_opt {
                vaults::set_active(v);
            }
            index.open_vault(vault_opt.as_deref());
            settings_binding.set_root(vault_opt.clone());
            collections_binding.set_vault(vault_opt.clone());
            inspector_binding.clear();
            if let Some(ref v) = vault_opt {
                explorer_binding.navigate_to(v);
            } else {
                explorer_binding.navigate_to(&home);
            }
            if let Some(app) = app_weak.upgrade() {
                app.set_vault_path(
                    vault_opt
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default()
                        .into(),
                );
            }
            panes::sync_vault_mode(vault_opt.is_some());
        }
    });

    if let Some(vault_root) = initial_vault {
        apply_vault(Some(vault_root));
    }

    {
        let apply_vault = apply_vault.clone();
        app.on_pick_vault(move || {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                apply_vault(Some(dir));
            }
        });
    }
    {
        let apply_vault = apply_vault.clone();
        app.on_open_vault_path(move |path| {
            let p = PathBuf::from(path.as_str());
            if p.is_dir() {
                apply_vault(Some(p));
            }
        });
    }
    {
        let apply_vault = apply_vault.clone();
        app.on_close_vault(move || {
            apply_vault(None);
        });
    }
    {
        let explorer_binding = explorer_binding.clone();
        app.on_pick_folder(move || {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                explorer_binding.navigate_to(&dir);
            }
        });
    }
    app.on_open_settings(move || {
        panes::open_view("settings", "Settings");
    });
    app.on_open_view(move |id| {
        let title = match id.as_str() {
            "collections" => "Collections",
            "explorer" => "Explorer",
            "inspector" => "Inspector",
            "preview" => "Preview",
            "properties" => "Properties",
            "settings" => "Settings",
            _ => return,
        };
        panes::open_view(id.as_str(), title);
    });

    let _keep = (
        workspace,
        settings_binding,
        inspector_binding,
        preview_binding,
        collections_binding,
        explorer_binding,
    );
    app.run()
}
