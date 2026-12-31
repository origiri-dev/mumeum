//! What the properties view shows, derived from the pane tree: an outline of the whole workspace and the
//! details of the pane that is currently the target.
//!
//! Derived from Cettila `features/properties` (commit 21263ed), which was pure QML. Not ported: the "ペイン" tab's
//! reflection over a view's `paneSerialize()` and the per-view extra tabs (`panePropertyTabs`) -- Mumeum's views
//! have no such interface (their state lives in globals), so the tab shows the pane's own facts only.

use origiri_panes::pane_tree::PaneNode;

/// The view type of the properties view itself (never its own target).
pub const VIEW_TYPE: &str = "properties";

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceRow {
    pub depth: usize,
    pub label: String,
    /// Whether this row is (in) the active leaf.
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaneInfo {
    pub id: i32,
    pub title: String,
    pub view_type: String,
    /// The tabs group the pane sits in, if any.
    pub group_id: Option<i32>,
}

pub fn workspace_rows(root: Option<&PaneNode>, active_leaf: Option<i32>) -> Vec<WorkspaceRow> {
    fn walk(
        node: &PaneNode,
        depth: usize,
        enclosing_group: Option<i32>,
        active_leaf: Option<i32>,
        out: &mut Vec<WorkspaceRow>,
    ) {
        match node {
            PaneNode::Pane {
                id,
                title,
                view_type,
                ..
            } => {
                let leaf = enclosing_group.or(Some(*id));
                out.push(WorkspaceRow {
                    depth,
                    label: format!("{title} ({view_type})"),
                    active: active_leaf.is_some() && leaf == active_leaf,
                });
            }
            PaneNode::Toolbar {
                id,
                title,
                view_type,
                ..
            } => {
                out.push(WorkspaceRow {
                    depth,
                    label: format!("ツールバー: {title} ({view_type})"),
                    active: active_leaf == Some(*id),
                });
            }
            PaneNode::Tabs { id, children, .. } => {
                out.push(WorkspaceRow {
                    depth,
                    label: format!("タブ ({})", children.len()),
                    active: active_leaf == Some(*id),
                });
                for child in children {
                    walk(&child.node, depth + 1, Some(*id), active_leaf, out);
                }
            }
            PaneNode::Split {
                orientation,
                children,
                ..
            } => {
                let dir = if orientation == "horizontal" {
                    "横"
                } else {
                    "縦"
                };
                out.push(WorkspaceRow {
                    depth,
                    label: format!("分割 {dir} ({})", children.len()),
                    active: false,
                });
                for child in children {
                    walk(&child.node, depth + 1, None, active_leaf, out);
                }
            }
        }
    }

    let mut out = Vec::new();
    if let Some(root) = root {
        walk(root, 0, None, active_leaf, &mut out);
    }
    out
}

/// The pane behind `active_leaf`: the pane itself, or a group's current tab.
pub fn resolve_pane(root: Option<&PaneNode>, active_leaf: Option<i32>) -> Option<PaneInfo> {
    let node = root?.find(active_leaf?)?;
    match node {
        PaneNode::Pane {
            id,
            title,
            view_type,
            ..
        } => {
            // An active leaf is a group's id or a standalone pane's id, so a pane found directly has no group.
            Some(PaneInfo {
                id: *id,
                title: title.clone(),
                view_type: view_type.clone(),
                group_id: None,
            })
        }
        PaneNode::Tabs {
            id,
            children,
            current_index,
            ..
        } => match &children.get(*current_index)?.node {
            PaneNode::Pane {
                id: pid,
                title,
                view_type,
                ..
            } => Some(PaneInfo {
                id: *pid,
                title: title.clone(),
                view_type: view_type.clone(),
                group_id: Some(*id),
            }),
            _ => None,
        },
        PaneNode::Split { .. } | PaneNode::Toolbar { .. } => None,
    }
}

/// The pane the view describes. Clicking inside the properties view makes *it* the active pane; the target then
/// stays on whichever other pane was last active instead of going blank.
#[derive(Debug, Default)]
pub struct Properties {
    target: Option<PaneInfo>,
}

impl Properties {
    pub fn target(&self) -> Option<&PaneInfo> {
        self.target.as_ref()
    }

    pub fn update(&mut self, root: Option<&PaneNode>, active_leaf: Option<i32>) {
        match resolve_pane(root, active_leaf) {
            Some(p) if p.view_type != VIEW_TYPE => self.target = Some(p),
            Some(_) => {}
            // Nothing (or a split) is active: keep the last target unless it has been closed.
            None => {}
        }
        if let (Some(t), Some(root)) = (&self.target, root) {
            if root.find(t.id).is_none() {
                self.target = None;
            }
        } else if root.is_none() {
            self.target = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use origiri_panes::pane_tree::PaneTree;

    fn tree() -> PaneTree {
        PaneTree::from_json(
            r#"{"type":"split","id":1,"orientation":"horizontal","children":[
              {"node":{"type":"pane","id":2,"title":"Explorer","viewType":"sidebar"},"size":0.3},
              {"node":{"type":"tabs","id":3,"currentIndex":1,"children":[
                {"node":{"type":"pane","id":4,"title":"a.tmt","viewType":"editor"}},
                {"node":{"type":"pane","id":5,"title":"props","viewType":"properties"}}]},"size":0.7}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn the_outline_labels_every_node_and_marks_the_active_leaf() {
        let t = tree();
        let rows = workspace_rows(t.root.as_ref(), Some(3));
        let labels: Vec<_> = rows
            .iter()
            .map(|r| (r.depth, r.label.as_str(), r.active))
            .collect();
        assert_eq!(
            labels,
            vec![
                (0, "分割 横 (2)", false),
                (1, "Explorer (sidebar)", false),
                (1, "タブ (2)", true),
                (2, "a.tmt (editor)", true),
                (2, "props (properties)", true),
            ]
        );
    }

    #[test]
    fn an_empty_workspace_has_no_rows_and_no_target() {
        assert!(workspace_rows(None, None).is_empty());
        assert_eq!(resolve_pane(None, Some(1)), None);
    }

    #[test]
    fn a_group_resolves_to_its_current_tab_and_a_pane_to_itself() {
        let t = tree();
        let group = resolve_pane(t.root.as_ref(), Some(3)).unwrap();
        assert_eq!(
            (group.id, group.view_type.as_str(), group.group_id),
            (5, "properties", Some(3))
        );
        let pane = resolve_pane(t.root.as_ref(), Some(2)).unwrap();
        assert_eq!(
            (pane.id, pane.title.as_str(), pane.group_id),
            (2, "Explorer", None)
        );
        assert_eq!(resolve_pane(t.root.as_ref(), Some(1)), None);
    }

    #[test]
    fn the_view_never_targets_itself() {
        let t = tree();
        let mut p = Properties::default();
        p.update(t.root.as_ref(), Some(2));
        assert_eq!(p.target().unwrap().id, 2);
        // The properties tab is the active leaf now: the target stays on the explorer.
        p.update(t.root.as_ref(), Some(3));
        assert_eq!(p.target().unwrap().id, 2);
    }

    #[test]
    fn a_closed_target_is_dropped() {
        let t = tree();
        let mut p = Properties::default();
        p.update(t.root.as_ref(), Some(2));
        let mut t2 = tree();
        assert!(t2.remove_standalone(2));
        p.update(t2.root.as_ref(), Some(3));
        assert_eq!(p.target(), None);
    }
}
