use super::*;

pub(crate) fn deletion_keys_in_namespace(
    deletions: &BTreeMap<(String, String), (String, String)>,
    namespace: &str,
) -> Vec<(String, String)> {
    deletions
        .iter()
        .filter(|(_, (ns, _))| ns == namespace)
        .map(|(key, _)| key.clone())
        .collect()
}

pub(crate) fn parse_envelope(payload: &[u8]) -> Result<(String, String, bool, bool), String> {
    if payload.first() == Some(&b'{') {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) {
            if value.get("yaml").is_some() {
                let envelope: ApplyEnvelope = serde_json::from_value(value)
                    .map_err(|e| format!("parse apply envelope: {e}"))?;
                let namespace = envelope.namespace.unwrap_or_else(|| "default".into());
                validate_namespace(&namespace)?;
                return Ok((envelope.yaml, namespace, envelope.prune, envelope.dry_run));
            }
        }
    }
    let text = std::str::from_utf8(payload)
        .map_err(|e| format!("apply payload is not UTF-8: {e}"))?
        .to_string();
    Ok((text, "default".into(), false, false))
}

pub(crate) fn parse_resources(
    yaml: &str,
    default_namespace: &str,
) -> Result<Vec<Resource>, String> {
    let mut resources = Vec::new();
    for document in serde_yaml::Deserializer::from_str(yaml) {
        let value = serde_yaml::Value::deserialize(document)
            .map_err(|e| format!("parse yaml document: {e}"))?;
        if value.is_null() {
            continue;
        }
        let doc: ResourceDoc =
            serde_yaml::from_value(value).map_err(|e| format!("parse resource document: {e}"))?;
        if doc.api_version != API_VERSION {
            return Err(format!(
                "unsupported apiVersion: {} (expected {API_VERSION})",
                doc.api_version
            ));
        }
        let name = doc.metadata.name.trim().to_string();
        if name.is_empty() {
            return Err("metadata.name is empty".into());
        }
        let namespace = doc
            .metadata
            .namespace
            .unwrap_or_else(|| default_namespace.to_string());
        validate_namespace(&namespace)?;
        match doc.kind.as_str() {
            "Plugin" => {
                let spec: PluginSpecYaml = serde_yaml::from_value(doc.spec.clone())
                    .map_err(|e| format!("plugin {name}: invalid spec: {e}"))?;
                let spec_hash = spec_hash("Plugin", &name, &doc.spec);
                resources.push(Resource::Plugin {
                    namespace,
                    name,
                    spec,
                    spec_hash,
                });
            }
            "Grant" => {
                let spec: GrantSpecYaml = serde_yaml::from_value(doc.spec.clone())
                    .map_err(|e| format!("grant {name}: invalid spec: {e}"))?;
                let spec_hash = spec_hash("Grant", &name, &doc.spec);
                resources.push(Resource::Grant {
                    namespace,
                    name,
                    spec,
                    spec_hash,
                });
            }
            "Delete" => {
                let spec: DeleteSpecYaml = serde_yaml::from_value(doc.spec.clone())
                    .map_err(|e| format!("delete {name}: invalid spec: {e}"))?;
                resources.push(Resource::Delete {
                    namespace,
                    name,
                    target_kind: spec.target_kind,
                });
            }
            other => return Err(format!("unsupported kind: {other}")),
        }
    }
    if resources.is_empty() {
        return Err("no resources found in yaml".into());
    }
    Ok(resources)
}

pub(crate) fn spec_hash(kind: &str, name: &str, spec: &serde_yaml::Value) -> String {
    let canonical = serde_json::to_string(&serde_json::json!({
        "kind": kind,
        "name": name,
        "spec": spec
    }))
    .unwrap_or_default();
    hex_encode(&sha256_bytes(canonical.as_bytes()))
}
