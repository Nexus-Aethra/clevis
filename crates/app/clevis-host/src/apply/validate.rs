use super::*;

pub(crate) fn validate_mount(mount: &str) -> Result<(), String> {
    let Some(normalized) = normalize_path(mount) else {
        return Err(format!("invalid mount path: {mount}"));
    };
    if clevis_rpc::is_protected_shared_path(&normalized)
        || clevis_rpc::is_lifecycle_namespace(&normalized)
    {
        return Err(format!(
            "mount path is reserved for system plugins: {mount}"
        ));
    }
    Ok(())
}

pub(crate) fn validate_service(service: &str) -> Result<(), String> {
    if normalize_path(service).is_none() {
        return Err(format!("invalid service path: {service}"));
    }
    Ok(())
}

pub(crate) fn validate_namespace(namespace: &str) -> Result<(), String> {
    if namespace.is_empty()
        || namespace.len() > 128
        || !namespace
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(format!("invalid namespace: {namespace}"));
    }
    Ok(())
}
