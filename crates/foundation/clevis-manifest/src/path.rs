pub fn normalize_path(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || !trimmed.starts_with('/') || trimmed.contains("..") {
        return None;
    }
    if trimmed.contains(char::is_whitespace) || trimmed.contains('\0') {
        return None;
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() {
            continue;
        }
        if segment == "." || segment == ".." {
            return None;
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        Some("/".into())
    } else {
        Some(format!("/{}", segments.join("/")))
    }
}

pub fn is_path_within(parent: &str, child: &str) -> bool {
    let Some(parent) = normalize_path(parent) else {
        return false;
    };
    let Some(child) = normalize_path(child) else {
        return false;
    };
    if parent == "/" {
        return true;
    }
    child == parent
        || (child.starts_with(&parent) && child.as_bytes().get(parent.len()) == Some(&b'/'))
}

pub fn path_suffix(root: &str, path: &str) -> Option<String> {
    let root = normalize_path(root)?;
    let normalized = normalize_path(path)?;
    if root == "/" {
        return Some(normalized.trim_start_matches('/').to_string());
    }
    if normalized == root {
        Some(String::new())
    } else if normalized.starts_with(&root) && normalized.as_bytes().get(root.len()) == Some(&b'/')
    {
        Some(normalized[root.len() + 1..].to_string())
    } else {
        None
    }
}

pub fn join_paths(root: &str, suffix: &str) -> String {
    let root = normalize_path(root).unwrap_or_else(|| "/".into());
    let suffix = suffix.trim_matches('/');
    if suffix.is_empty() {
        root
    } else if root == "/" {
        format!("/{suffix}")
    } else {
        format!("{root}/{suffix}")
    }
}

pub fn effective_service_path(
    declared_mount: Option<&str>,
    effective_mount: Option<&str>,
    service: &str,
) -> String {
    let (Some(declared), Some(effective)) = (declared_mount, effective_mount) else {
        return service.to_string();
    };
    let Some(suffix) = path_suffix(declared, service) else {
        return service.to_string();
    };
    join_paths(effective, &suffix)
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Section {
    Import(usize),
    Provide(usize),
    Struct(usize),
}
