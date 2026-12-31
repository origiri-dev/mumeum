//! Derived from Cettila `features/catalogs/explorer/src/cxxqt_object.rs` (`NavHistory`, `can_go_up_from`,
//! `boundary_from_root`; commit 21263ed). Cettila is archived; this copy is Mumeum's own.

use std::path::Path;

/// Back / forward history: a cursor over the visited paths.
#[derive(Debug, Clone)]
pub struct NavHistory {
    entries: Vec<String>,
    index: usize,
}

impl NavHistory {
    pub fn new(initial: String) -> Self {
        Self {
            entries: vec![initial],
            index: 0,
        }
    }

    /// Records a new location and drops the forward entries past the cursor (a new navigation prunes the redo
    /// stack, as in a browser). Navigating to where you already are is a no-op.
    pub fn push(&mut self, path: String) {
        if self.entries[self.index] == path {
            return;
        }
        self.entries.truncate(self.index + 1);
        self.entries.push(path);
        self.index = self.entries.len() - 1;
    }

    pub fn can_go_back(&self) -> bool {
        self.index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    pub fn go_back(&mut self) -> Option<String> {
        if !self.can_go_back() {
            return None;
        }
        self.index -= 1;
        Some(self.entries[self.index].clone())
    }

    pub fn go_forward(&mut self) -> Option<String> {
        if !self.can_go_forward() {
            return None;
        }
        self.index += 1;
        Some(self.entries[self.index].clone())
    }
}

/// Whether "up" is possible from `path`. With a boundary it stops exactly there; without one, at "/".
pub fn can_go_up_from(path: &str, boundary: Option<&str>) -> bool {
    match boundary {
        Some(root) => path != root,
        None => path != "/",
    }
}

/// `""` and `"/"` both mean "unrestricted".
pub fn boundary_from_root(root: &str) -> Option<String> {
    if root.is_empty() || root == "/" {
        None
    } else {
        Some(root.to_string())
    }
}

/// The parent directory as a string, if there is one.
pub fn parent_of(path: &str) -> Option<String> {
    Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|p| !p.is_empty())
}

/// One breadcrumb: the label and the path it leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    pub path: String,
}

/// The path from the boundary (or "/") down to `current`. The first crumb is the boundary itself, labelled with
/// its own directory name (or "/" for the filesystem root).
pub fn breadcrumbs(current: &str, boundary: Option<&str>) -> Vec<Crumb> {
    let base = boundary.unwrap_or("/");
    let mut crumbs = vec![Crumb {
        label: if base == "/" {
            "/".to_string()
        } else {
            Path::new(base)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| base.to_string())
        },
        path: base.to_string(),
    }];
    let Some(rest) = current
        .strip_prefix(base)
        .map(|r| r.trim_start_matches('/'))
    else {
        return crumbs;
    };
    let mut path = base.trim_end_matches('/').to_string();
    for part in rest.split('/').filter(|p| !p.is_empty()) {
        path.push('/');
        path.push_str(part);
        crumbs.push(Crumb {
            label: part.to_string(),
            path: path.clone(),
        });
    }
    crumbs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_goes_back_and_forward_and_a_new_visit_prunes_the_forward_entries() {
        let mut h = NavHistory::new("/a".into());
        h.push("/b".into());
        h.push("/c".into());
        assert_eq!(h.go_back().as_deref(), Some("/b"));
        assert_eq!(h.go_back().as_deref(), Some("/a"));
        assert_eq!(h.go_back(), None);
        assert_eq!(h.go_forward().as_deref(), Some("/b"));
        h.push("/x".into());
        assert!(!h.can_go_forward());
        assert_eq!(h.go_back().as_deref(), Some("/b"));
    }

    #[test]
    fn visiting_the_current_path_again_adds_nothing() {
        let mut h = NavHistory::new("/a".into());
        h.push("/a".into());
        assert!(!h.can_go_back());
    }

    #[test]
    fn up_stops_at_the_boundary_or_at_the_filesystem_root() {
        assert!(can_go_up_from("/v/sub", Some("/v")));
        assert!(!can_go_up_from("/v", Some("/v")));
        assert!(can_go_up_from("/v", None));
        assert!(!can_go_up_from("/", None));
        assert_eq!(boundary_from_root(""), None);
        assert_eq!(boundary_from_root("/"), None);
        assert_eq!(boundary_from_root("/v").as_deref(), Some("/v"));
        assert_eq!(parent_of("/v/sub").as_deref(), Some("/v"));
    }

    #[test]
    fn breadcrumbs_run_from_the_boundary_to_the_current_directory() {
        let c = breadcrumbs("/home/u/vault/a/b", Some("/home/u/vault"));
        let shape: Vec<_> = c
            .iter()
            .map(|c| (c.label.as_str(), c.path.as_str()))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("vault", "/home/u/vault"),
                ("a", "/home/u/vault/a"),
                ("b", "/home/u/vault/a/b")
            ]
        );
        assert_eq!(breadcrumbs("/home/u/vault", Some("/home/u/vault")).len(), 1);
        let root = breadcrumbs("/x/y", None);
        assert_eq!(
            root[0],
            Crumb {
                label: "/".into(),
                path: "/".into()
            }
        );
        assert_eq!(root.last().unwrap().path, "/x/y");
        // Outside the boundary: just the boundary.
        assert_eq!(breadcrumbs("/elsewhere", Some("/home/u/vault")).len(), 1);
    }
}
