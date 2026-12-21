use super::*;

pub(super) fn validate_request_version(request: &RpcRequest) -> Result<(), CoreError> {
    if request.version != RPC_VERSION {
        return Err(CoreError::UnsupportedProtocol(request.version));
    }
    Ok(())
}

pub(super) fn normalize_spec(mut spec: PluginSpec) -> PluginSpec {
    if spec.concurrency == 0 {
        spec.concurrency = 1;
    }
    if spec.state_schema == 0 {
        spec.state_schema = 1;
    }
    if spec.logical_services.is_empty() {
        spec.logical_services = spec.services.clone();
    }
    spec
}

pub(super) fn normalized_logical_services(spec: &PluginSpec) -> Vec<String> {
    if spec.logical_services.is_empty() {
        spec.services.clone()
    } else {
        spec.logical_services.clone()
    }
}

pub(super) fn generation_declared_mount(generation: &Generation) -> Option<String> {
    generation.declared_mount.clone()
}

pub(super) fn validate_spec_against_plugins(
    spec: &PluginSpec,
    plugins: &HashMap<String, PluginMeta>,
    _snapshot: &RegistrySnapshot,
) -> Result<(), CoreError> {
    if spec.id.trim().is_empty() {
        return Err(CoreError::Policy("plugin id is empty".into()));
    }
    let logical = normalized_logical_services(spec);
    if logical.len() != spec.services.len() {
        return Err(CoreError::Policy(format!(
            "plugin {} has {} logical services but {} effective services",
            spec.id,
            logical.len(),
            spec.services.len()
        )));
    }
    let mut seen_services = HashSet::new();
    let mut seen_logical = HashSet::new();
    for service in &spec.services {
        let Some(normalized) = normalize_path(service) else {
            return Err(CoreError::Policy(format!(
                "invalid service path for {}: {service}",
                spec.id
            )));
        };
        if !seen_services.insert(normalized.clone()) {
            return Err(CoreError::Policy(format!(
                "duplicate service path for {}: {service}",
                spec.id
            )));
        }
        if !spec.system && (normalized == "/system" || normalized.starts_with("/system/")) {
            return Err(CoreError::Policy(format!(
                "plugin {} cannot mount system service {normalized}",
                spec.id
            )));
        }
    }
    for service in &logical {
        let Some(normalized) = normalize_path(service) else {
            return Err(CoreError::Policy(format!(
                "invalid logical service path for {}: {service}",
                spec.id
            )));
        };
        if !spec.system && (normalized == "/system" || normalized.starts_with("/system/")) {
            return Err(CoreError::Policy(format!(
                "plugin {} cannot register system logical service {normalized}",
                spec.id
            )));
        }
        if !seen_logical.insert(normalized) {
            return Err(CoreError::Policy(format!(
                "duplicate logical service path for {}: {service}",
                spec.id
            )));
        }
    }

    let mount = match &spec.mount {
        Some(mount) => Some(
            normalize_path(mount)
                .ok_or_else(|| CoreError::Policy(format!("invalid mount path: {mount}")))?,
        ),
        None => None,
    };
    if let Some(mount) = &mount {
        if spec.system {
            if mount != "/system" && !mount.starts_with("/system/") {
                return Err(CoreError::Policy(format!(
                    "system plugin {} requires a /system mount, got {mount}",
                    spec.id
                )));
            }
        } else if mount == "/system" || mount.starts_with("/system/") {
            return Err(CoreError::Policy(format!(
                "ordinary plugin {} cannot mount {mount}",
                spec.id
            )));
        }
    } else if !spec.system && !spec.services.is_empty() {
        return Err(CoreError::Policy(format!(
            "plugin {} requires a mount grant for its services",
            spec.id
        )));
    }
    for service in &spec.services {
        let normalized = normalize_path(service).unwrap();
        if spec.system {
            if normalized != "/system" && !normalized.starts_with("/system/") && normalized != "/" {
                return Err(CoreError::Policy(format!(
                    "system plugin {} service outside /system: {normalized}",
                    spec.id
                )));
            }
        } else if let Some(mount) = &mount {
            if !is_path_within(mount, &normalized) {
                return Err(CoreError::Policy(format!(
                    "plugin {} service {normalized} is outside mount grant {mount}",
                    spec.id
                )));
            }
        }
    }
    if let Some(mount) = &mount {
        for (other_id, meta) in plugins {
            if other_id == &spec.id {
                continue;
            }
            let Some(other_mount) = meta.mount.as_deref() else {
                continue;
            };
            let Some(other_mount) = normalize_path(other_mount) else {
                continue;
            };
            if is_path_within(mount, &other_mount) || is_path_within(&other_mount, mount) {
                return Err(CoreError::Policy(format!(
                    "mount conflict between {} ({}) and {} ({})",
                    spec.id, mount, other_id, other_mount
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn insert_plugin_routes(
    snapshot: &mut RegistrySnapshot,
    generation: &Arc<Generation>,
    services: &[String],
    logical_services: &[String],
) -> Result<(), CoreError> {
    for (index, service) in services.iter().enumerate() {
        let logical = logical_services
            .get(index)
            .cloned()
            .unwrap_or_else(|| service.clone());
        insert_route(
            &mut snapshot.routes,
            service,
            RouteTarget {
                generation: generation.clone(),
                logical_path: logical,
            },
        )?;
    }
    for (index, logical) in logical_services.iter().enumerate() {
        let _ = index;
        insert_route(
            &mut snapshot.logical_routes,
            logical,
            RouteTarget {
                generation: generation.clone(),
                logical_path: logical.clone(),
            },
        )?;
    }
    Ok(())
}

pub(super) fn insert_route(
    routes: &mut HashMap<String, Vec<RouteTarget>>,
    path: &str,
    target: RouteTarget,
) -> Result<(), CoreError> {
    let entries = routes.entry(path.to_string()).or_default();
    for existing in entries.iter() {
        if existing.generation.plugin_id != target.generation.plugin_id
            && existing.generation.priority == target.generation.priority
        {
            return Err(CoreError::Policy(format!(
                "provider conflict for {path}: {} and {} both use priority {}; configure explicit priority",
                existing.generation.plugin_id, target.generation.plugin_id, target.generation.priority
            )));
        }
    }
    entries.push(target);
    entries.sort_by(|left, right| {
        Reverse(left.generation.priority)
            .cmp(&Reverse(right.generation.priority))
            .then_with(|| Reverse(left.generation.id).cmp(&Reverse(right.generation.id)))
    });
    Ok(())
}

pub(super) fn remove_plugin_routes(snapshot: &mut RegistrySnapshot, plugin_id: &str) {
    for routes in [&mut snapshot.routes, &mut snapshot.logical_routes] {
        for entries in routes.values_mut() {
            entries.retain(|target| target.generation.plugin_id != plugin_id);
        }
        routes.retain(|_, entries| !entries.is_empty());
    }
}

pub(super) fn resolve_provider(
    snapshot: &RegistrySnapshot,
    service: &str,
) -> Result<(Arc<Generation>, String), CoreError> {
    for routes in [&snapshot.routes, &snapshot.logical_routes] {
        if let Some(entries) = routes.get(service) {
            if let Some(target) = entries
                .iter()
                .find(|target| target.generation.state() == GenerationState::Accepting)
            {
                return Ok((target.generation.clone(), target.logical_path.clone()));
            }
            return Err(CoreError::GenerationRetired(service.into()));
        }
    }
    Err(CoreError::NotFound(service.into()))
}

pub(super) fn generation_infos(generations: Vec<Arc<Generation>>) -> Vec<GenerationInfo> {
    let mut infos: Vec<GenerationInfo> = generations
        .into_iter()
        .map(|generation| GenerationInfo {
            id: generation.id,
            plugin_id: generation.plugin_id.clone(),
            version: generation.version.clone(),
            artifact_hash: generation.artifact_hash.clone(),
            state: generation.state().as_str().into(),
            active_calls: generation.active_calls(),
            services: generation.services(),
            logical_services: generation.logical_services.clone(),
            mount: generation.mount(),
            state_schema: generation.state_schema,
            priority: generation.priority,
            trust_class: if generation.system {
                clevis_rpc::TRUST_SYSTEM.into()
            } else {
                clevis_rpc::TRUST_ORDINARY.into()
            },
        })
        .collect();
    infos.sort_by_key(|info| info.id);
    infos
}

pub(super) fn lock_error<T>(error: std::sync::PoisonError<T>) -> CoreError {
    CoreError::Poisoned(error.to_string())
}

pub(super) fn state_prefix(plugin_id: &str) -> Vec<u8> {
    let mut prefix = Vec::with_capacity(7 + plugin_id.len());
    prefix.extend_from_slice(b"state\0");
    prefix.extend_from_slice(plugin_id.as_bytes());
    prefix.push(0);
    prefix
}

pub(super) fn state_full_key(plugin_id: &str, key: &[u8]) -> Vec<u8> {
    let mut full = state_prefix(plugin_id);
    full.extend_from_slice(key);
    full
}
