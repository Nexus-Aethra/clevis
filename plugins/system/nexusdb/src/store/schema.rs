use super::{Result, StoreError};

pub(super) fn validate_namespace(namespace: &str) -> Result<()> {
    if namespace.is_empty()
        || !namespace
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(StoreError::Invalid(format!(
            "invalid namespace: {namespace}"
        )));
    }
    Ok(())
}

pub(super) fn validate_plugin_id(plugin_id: &str) -> Result<()> {
    if plugin_id.is_empty()
        || !plugin_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(StoreError::Invalid(format!(
            "invalid plugin id: {plugin_id}"
        )));
    }
    Ok(())
}

pub(super) fn validate_record_key(key: &str) -> Result<()> {
    if key.is_empty() || key.contains('\0') {
        return Err(StoreError::Invalid("invalid record key".into()));
    }
    Ok(())
}

pub(super) fn validate_host_key(key: &[u8]) -> Result<()> {
    if key.starts_with(b"state\0") || key.starts_with(b"config\0") {
        Ok(())
    } else {
        Err(StoreError::Invalid(
            "host key must start with state\\0 or config\\0".into(),
        ))
    }
}

pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

pub(super) fn engine_error(error: nexusdb::EmbeddedError) -> StoreError {
    StoreError::Engine(error.to_string())
}

pub(super) fn sql<T>(result: std::result::Result<T, nexusdb::sql::SqlError>) -> Result<T> {
    result.map_err(|error| StoreError::Sql(error.to_string()))
}
