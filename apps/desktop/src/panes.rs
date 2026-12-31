//! Connects Mumeum's panes (`collections`, `explorer`, `inspector`, `preview`, `properties`, `settings`)
//! to `origiri_workspace::Workspace`.

use std::cell::RefCell;
use std::path::PathBuf;

use mumeum_properties::model::{Properties, workspace_rows};
use origiri_panes::layout::LayoutMetrics;
use origiri_panes::pane_tree::{GroupChild, PaneNode, SplitChild};
use origiri_panes::registry::{ViewDef, ViewRegistry};
use origiri_panes::workspace::{MAIN, PaneLock, Panes};
use origiri_workspace::Workspace;
use serde_json::json;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{AppWindow, MenuEntry, PropertiesState, WorkspaceRowView, theme};

thread_local! {
    static WORKSPACE: RefCell<Option<Workspace<AppWindow>>> = const { RefCell::new(None) };
    static PROPERTIES: RefCell<Properties> = RefCell::new(Properties::default());
}

pub fn view_registry() -> ViewRegistry {
    ViewRegistry::new(vec![
        ViewDef::new("collections", "Collections"),
        ViewDef::new("explorer", "Explorer"),
        ViewDef::new("inspector", "Inspector"),
        ViewDef::new("preview", "Preview"),
        ViewDef::new("properties", "Properties"),
        ViewDef::new("settings", "Settings"),
    ])
    .expect("valid mumeum views")
}

pub fn picker_items() -> Vec<MenuEntry> {
    vec![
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
    ]
}

fn default_root(has_vault: bool) -> PaneNode {
    PaneNode::Split {
        id: Some(1),
        orientation: "horizontal".to_string(),
        children: vec![
            SplitChild {
                size: 0.72,
                node: PaneNode::Tabs {
                    id: 2,
                    children: vec![
                        GroupChild {
                            node: PaneNode::pane(4, "Collections", "collections"),
                        },
                        GroupChild {
                            node: PaneNode::pane(5, "Explorer", "explorer"),
                        },
                    ],
                    current_index: if has_vault { 0 } else { 1 },
                    bar: Default::default(),
                },
            },
            SplitChild {
                size: 0.28,
                node: PaneNode::Tabs {
                    id: 3,
                    children: vec![
                        GroupChild {
                            node: PaneNode::pane(6, "Inspector", "inspector"),
                        },
                        GroupChild {
                            node: PaneNode::pane(7, "Preview", "preview"),
                        },
                    ],
                    current_index: 0,
                    bar: Default::default(),
                },
            },
        ],
    }
}

fn layout_file_path() -> Option<PathBuf> {
    origiri_config::app::app_config_path()
        .and_then(|p| p.parent().map(|d| d.join("workspace.json")))
}

pub fn open_view(view_type: &str, title: &str) {
    let Some(ws) = WORKSPACE.with(|c| c.borrow().clone()) else {
        return;
    };
    let view_type = view_type.to_string();
    let title = title.to_string();
    ws.update(|panes| {
        if panes.has_view(&view_type) {
            return;
        }
        let target = panes.active(MAIN).unwrap_or(3);
        panes.add_tab_with_view(target, &view_type, &title, json!({}));
    });
}

pub fn sync_vault_mode(has_vault: bool) {
    if has_vault {
        open_view("collections", "Collections");
    } else {
        open_view("explorer", "Explorer");
    }
}

pub fn wire(app: &AppWindow, has_vault: bool) -> Workspace<AppWindow> {
    let layout_path = layout_file_path();
    let metrics = LayoutMetrics::default();
    let mut panes = Panes::new(view_registry(), default_root(has_vault)).with_metrics(metrics);
    if let Some(ref path) = layout_path {
        panes = panes.load(path);
    }
    panes.set_lock(PaneLock::Layout);

    let ws = Workspace::new(app, panes, layout_path, |window| {
        theme::attach_window(window);
    });
    ws.connect_layout_settings();
    WORKSPACE.with(|c| *c.borrow_mut() = Some(ws.clone()));

    let app_weak = app.as_weak();
    ws.on_shown(move |panes| {
        let Some(app) = app_weak.upgrade() else {
            return;
        };
        let root = panes.root(MAIN);
        let active = panes.active(MAIN);
        let rows: Vec<WorkspaceRowView> = workspace_rows(root, active)
            .into_iter()
            .map(|r| WorkspaceRowView {
                depth: r.depth as i32,
                label: r.label.into(),
                active: r.active,
            })
            .collect();
        let ps = app.global::<PropertiesState>();
        ps.set_rows(ModelRc::new(VecModel::from(rows)));

        PROPERTIES.with(|cell| {
            let mut props = cell.borrow_mut();
            props.update(root, active);
            match props.target() {
                Some(p) => {
                    ps.set_has_target(true);
                    ps.set_target_title(p.title.as_str().into());
                    ps.set_target_view_type(p.view_type.as_str().into());
                    ps.set_target_id(p.id.to_string().into());
                    ps.set_target_group(
                        p.group_id.map(|g| g.to_string()).unwrap_or_default().into(),
                    );
                }
                None => ps.set_has_target(false),
            }
        });
    });

    ws
}
