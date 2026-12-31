//! Wires `origiri-shortcuts` (`ActionRegistry`, `Keymap`) to `ShortcutsState`.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use origiri_shortcuts::{ActionDef, ActionRegistry, KeyStroke, Keymap, Modifiers, SearchQuery};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{
    AppWindow, ShortcutActionItem, ShortcutBindingItem, ShortcutCategoryGroup,
    ShortcutConflictInfo, ShortcutKeyGroupItem, ShortcutsState,
};

struct State {
    keymap: Keymap,
    search: String,
    selected_id: String,
    capturing_id: String,
    collapsed: HashSet<String>,
}

fn default_registry() -> ActionRegistry {
    ActionRegistry::new(vec![
        ActionDef::new("file.open", "Open Folder", "File", vec![KeyStroke::ctrl("o")]),
        ActionDef::new("view.refresh", "Refresh", "View", vec![KeyStroke::plain("F5")]),
        ActionDef::new("view.settings", "Settings", "View", vec![KeyStroke::ctrl(",")]),
    ])
    .expect("valid mumeum action registry")
}

fn to_binding_item(stroke: &KeyStroke, conflict: bool) -> ShortcutBindingItem {
    let tokens: Vec<SharedString> = stroke
        .to_tokens()
        .into_iter()
        .map(SharedString::from)
        .collect();
    ShortcutBindingItem {
        tokens: ModelRc::new(VecModel::from(tokens)),
        label: stroke.to_string().into(),
        conflict,
    }
}

fn to_action_item(st: &State, id: &str) -> Option<ShortcutActionItem> {
    let def = st.keymap.registry().get(id)?;
    let bindings = st.keymap.bindings_for(id);
    let has_conflict = bindings
        .iter()
        .any(|s| !st.keymap.find_conflicts(id, s).is_empty());
    let binding_items: Vec<ShortcutBindingItem> = bindings
        .iter()
        .map(|s| to_binding_item(s, !st.keymap.find_conflicts(id, s).is_empty()))
        .collect();
    let default_label = def
        .default_bindings
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Some(ShortcutActionItem {
        id: def.id.as_str().into(),
        label: def.label.as_str().into(),
        category: def.category.as_str().into(),
        description: def.description.as_str().into(),
        context: def.context.as_str().into(),
        default_label: default_label.into(),
        bindings: ModelRc::new(VecModel::from(binding_items)),
        is_modified: st.keymap.is_modified(id),
        has_conflict,
    })
}

fn push(app: &AppWindow, st: &State) {
    let query = SearchQuery {
        text: st.search.clone(),
        ..Default::default()
    };
    let rows = st.keymap.search(&query);
    let mut items = Vec::new();
    let mut categories: Vec<(String, Vec<ShortcutActionItem>)> = Vec::new();

    for row in rows {
        if let Some(item) = to_action_item(st, &row.action.id) {
            if let Some((_, list)) = categories
                .iter_mut()
                .find(|(c, _)| c == &row.action.category)
            {
                list.push(item.clone());
            } else {
                categories.push((row.action.category.clone(), vec![item.clone()]));
            }
            items.push(item);
        }
    }

    let groups: Vec<ShortcutCategoryGroup> = categories
        .into_iter()
        .map(|(cat, list)| {
            let expanded = !st.collapsed.contains(&cat);
            let count = list.len() as i32;
            ShortcutCategoryGroup {
                category: cat.into(),
                expanded,
                count,
                items: ModelRc::new(VecModel::from(list)),
            }
        })
        .collect();

    let key_groups: Vec<ShortcutKeyGroupItem> = st
        .keymap
        .by_shortcut(&query)
        .into_iter()
        .map(|g| {
            let tokens: Vec<SharedString> = g
                .stroke
                .to_tokens()
                .into_iter()
                .map(SharedString::from)
                .collect();
            let labels = g
                .actions
                .iter()
                .map(|a| a.label.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            ShortcutKeyGroupItem {
                stroke_label: g.stroke.to_string().into(),
                tokens: ModelRc::new(VecModel::from(tokens)),
                action_labels: labels.into(),
                has_conflict: g.has_conflict,
            }
        })
        .collect();

    let s = app.global::<ShortcutsState>();
    s.set_action_items(ModelRc::new(VecModel::from(items)));
    s.set_category_groups(ModelRc::new(VecModel::from(groups)));
    s.set_key_groups(ModelRc::new(VecModel::from(key_groups)));
    s.set_selected_action_id(st.selected_id.as_str().into());
    if let Some(selected) = to_action_item(st, &st.selected_id) {
        s.set_selected_action(selected);
    }
    s.set_capturing_action_id(st.capturing_id.as_str().into());
    let cap_label = st
        .keymap
        .registry()
        .get(&st.capturing_id)
        .map(|d| d.label.as_str())
        .unwrap_or("");
    s.set_capturing_action_label(cap_label.into());
    s.set_pending_conflict(ShortcutConflictInfo::default());
}

pub fn install(app: &AppWindow) {
    let state = Rc::new(RefCell::new(State {
        keymap: Keymap::new(default_registry()),
        search: String::new(),
        selected_id: "file.open".to_string(),
        capturing_id: String::new(),
        collapsed: HashSet::new(),
    }));

    push(app, &state.borrow());

    let s = app.global::<ShortcutsState>();
    {
        let (st, aw) = (state.clone(), app.as_weak());
        s.on_search_text_changed(move |t| {
            st.borrow_mut().search = t.to_string();
            if let Some(app) = aw.upgrade() {
                push(&app, &st.borrow());
            }
        });
    }
    {
        let (st, aw) = (state.clone(), app.as_weak());
        s.on_toggle_category_section(move |cat| {
            {
                let mut inner = st.borrow_mut();
                if !inner.collapsed.remove(cat.as_str()) {
                    inner.collapsed.insert(cat.to_string());
                }
            }
            if let Some(app) = aw.upgrade() {
                push(&app, &st.borrow());
            }
        });
    }
    {
        let (st, aw) = (state.clone(), app.as_weak());
        s.on_select_action(move |id| {
            st.borrow_mut().selected_id = id.to_string();
            if let Some(app) = aw.upgrade() {
                push(&app, &st.borrow());
            }
        });
    }
    {
        let (st, aw) = (state.clone(), app.as_weak());
        s.on_start_capture(move |id| {
            st.borrow_mut().capturing_id = id.to_string();
            if let Some(app) = aw.upgrade() {
                push(&app, &st.borrow());
            }
        });
    }
    {
        let (st, aw) = (state.clone(), app.as_weak());
        s.on_cancel_capture(move || {
            st.borrow_mut().capturing_id.clear();
            if let Some(app) = aw.upgrade() {
                push(&app, &st.borrow());
            }
        });
    }
    {
        let (st, aw) = (state.clone(), app.as_weak());
        s.on_key_captured(move |id, _idx, key, ctrl, shift, alt, meta, _mode| {
            {
                let mut inner = st.borrow_mut();
                let stroke = KeyStroke::new(Modifiers::new(ctrl, shift, alt, meta), key.as_str());
                inner.keymap.add_binding(id.as_str(), stroke);
                inner.capturing_id.clear();
            }
            if let Some(app) = aw.upgrade() {
                push(&app, &st.borrow());
            }
        });
    }
    {
        let (st, aw) = (state.clone(), app.as_weak());
        s.on_remove_binding(move |id, idx| {
            if idx >= 0 {
                st.borrow_mut().keymap.remove_binding(id.as_str(), idx as usize);
            }
            if let Some(app) = aw.upgrade() {
                push(&app, &st.borrow());
            }
        });
    }
    {
        let (st, aw) = (state.clone(), app.as_weak());
        s.on_reset_action(move |id| {
            st.borrow_mut().keymap.reset_action(id.as_str());
            if let Some(app) = aw.upgrade() {
                push(&app, &st.borrow());
            }
        });
    }
    {
        let (st, aw) = (state.clone(), app.as_weak());
        s.on_reset_all(move || {
            st.borrow_mut().keymap.reset_all();
            if let Some(app) = aw.upgrade() {
                push(&app, &st.borrow());
            }
        });
    }
}
