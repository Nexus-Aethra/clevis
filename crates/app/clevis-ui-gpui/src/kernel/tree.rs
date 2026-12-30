//! Folder hierarchy for instance mount paths and repository mount paths.

use clevis_ui::UiTone;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TreePlugin {
    pub id: String,
    pub mount: String,
    pub layer: String,
    pub version: String,
    pub trust_class: String,
    pub pinned: bool,
    pub badge: String,
    pub badge_tone: UiTone,
    pub available: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct MountFolder {
    pub name: String,
    /// Normalized folder path ("" for root, "/common" or "/ui/render" otherwise).
    pub path: String,
    pub folders: BTreeMap<String, MountFolder>,
    pub plugins: Vec<TreePlugin>,
}

impl MountFolder {
    pub fn root() -> Self {
        Self {
            name: String::new(),
            path: String::new(),
            folders: BTreeMap::new(),
            plugins: Vec::new(),
        }
    }

    pub fn descendant_count(&self) -> usize {
        self.plugins.len()
            + self
                .folders
                .values()
                .map(Self::descendant_count)
                .sum::<usize>()
    }

    pub fn find(&self, folder_path: &str) -> Option<&MountFolder> {
        let segments: Vec<&str> = folder_path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        if segments.is_empty() {
            return Some(self);
        }
        let mut node = self;
        for segment in segments {
            node = node.folders.get(segment)?;
        }
        Some(node)
    }
}

pub(super) fn parent_folder_path(path: &str) -> String {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() <= 1 {
        String::new()
    } else {
        format!("/{}", segments[..segments.len() - 1].join("/"))
    }
}

pub(super) fn build_mount_tree(mut items: Vec<TreePlugin>) -> MountFolder {
    items.sort_by(|left, right| {
        left.mount
            .cmp(&right.mount)
            .then_with(|| left.id.cmp(&right.id))
    });
    let mut root = MountFolder::root();
    for item in items {
        let mount = format!("/{}", item.mount.trim().trim_matches('/'));
        let segments: Vec<&str> = mount.split('/').filter(|s| !s.is_empty()).collect();
        // All segments except the final mount segment are parent folders.
        let folder_count = segments.len().saturating_sub(1);
        let mut node = &mut root;
        let mut prefix = String::new();
        for segment in &segments[..folder_count] {
            prefix.push('/');
            prefix.push_str(segment);
            let child = node
                .folders
                .entry((*segment).to_string())
                .or_insert_with(|| MountFolder {
                    name: (*segment).to_string(),
                    path: prefix.clone(),
                    folders: BTreeMap::new(),
                    plugins: Vec::new(),
                });
            node = child;
        }
        node.plugins.push(item);
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_tree_groups_by_folder_and_navigates() {
        let tree = build_mount_tree(vec![
            TreePlugin {
                id: "r-gpui".into(),
                mount: "/ui/render/r-gpui".into(),
                layer: "v-kernel".into(),
                version: String::new(),
                trust_class: "ordinary".into(),
                pinned: true,
                badge: "loaded".into(),
                badge_tone: UiTone::Success,
                available: true,
            },
            TreePlugin {
                id: "storage".into(),
                mount: "/common/storage".into(),
                layer: "v-kernel".into(),
                version: String::new(),
                trust_class: "ordinary".into(),
                pinned: true,
                badge: "loaded".into(),
                badge_tone: UiTone::Success,
                available: true,
            },
        ]);
        assert_eq!(tree.descendant_count(), 2);
        assert_eq!(tree.folders.len(), 2);
        let ui = tree.find("/ui").unwrap();
        assert_eq!(ui.path, "/ui");
        assert!(ui.folders.contains_key("render"));
        assert_eq!(ui.folders["render"].plugins[0].id, "r-gpui");
        assert_eq!(parent_folder_path("/ui/render"), "/ui");
        assert_eq!(parent_folder_path("/ui"), "");
        assert_eq!(parent_folder_path(""), "");
    }
}
