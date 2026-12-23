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
    spec.interfaces = map_interface_paths(spec.interfaces, &spec.services, &spec.logical_services);
    spec
}

/// Rebinds interface catalog entries to the current effective service paths.
/// An entry whose logical path matches `logical_services[i]` takes
/// `services[i]`; unmatched entries keep their existing path.
pub(super) fn map_interface_paths(
    interfaces: Vec<InterfaceCatalogEntry>,
    services: &[String],
    logical_services: &[String],
) -> Vec<InterfaceCatalogEntry> {
    interfaces
        .into_iter()
        .map(|mut entry| {
            let logical = if entry.logical_path.is_empty() {
                entry.path.as_str()
            } else {
                entry.logical_path.as_str()
            };
            if let Some(index) = logical_services.iter().position(|path| path == logical) {
                if let Some(effective) = services.get(index) {
                    entry.path = effective.clone();
                }
            }
            entry
        })
        .collect()
}

/// Effective routes with an accepting provider, joined with the provider's
/// interface catalog entry. Logical-only alias routes are deliberately skipped.
pub(super) fn active_interface_entries(snapshot: &RegistrySnapshot) -> Vec<InterfaceCatalogEntry> {
    let mut entries = Vec::new();
    for (path, targets) in &snapshot.routes {
        let Some(target) = targets
            .iter()
            .find(|target| target.generation.state() == GenerationState::Accepting)
        else {
            continue;
        };
        let interfaces = target.generation.interfaces();
        let Some(entry) = interfaces.iter().find(|entry| {
            entry.logical_path == target.logical_path
                || (entry.logical_path.is_empty() && entry.path == *path)
        }) else {
            continue;
        };
        let mut entry = entry.clone();
        entry.path = path.clone();
        entry.logical_path = target.logical_path.clone();
        entry.provider = target.generation.plugin_id.clone();
        entries.push(entry);
    }
    entries.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.provider.cmp(&right.provider))
    });
    entries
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

fn is_lifecycle_service(plugin_id: &str, path: &str) -> bool {
    path == format!("/common/initial/{plugin_id}") || path == format!("/common/close/{plugin_id}")
}

fn is_reserved_lifecycle_namespace(path: &str) -> bool {
    clevis_rpc::is_lifecycle_namespace(path)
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
        if is_lifecycle_service(&spec.id, &normalized) {
            continue;
        }
        if is_reserved_lifecycle_namespace(&normalized) {
            return Err(CoreError::Policy(format!(
                "plugin {} cannot register lifecycle service {normalized}; lifecycle services are generated from initial/close blocks",
                spec.id
            )));
        }
        if !spec.system && clevis_rpc::is_protected_shared_path(&normalized) {
            return Err(CoreError::Policy(format!(
                "plugin {} cannot register protected shared service {normalized}",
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
        if !seen_logical.insert(normalized.clone()) {
            return Err(CoreError::Policy(format!(
                "duplicate logical service path for {}: {service}",
                spec.id
            )));
        }
        if is_lifecycle_service(&spec.id, &normalized) {
            continue;
        }
        if is_reserved_lifecycle_namespace(&normalized) {
            return Err(CoreError::Policy(format!(
                "plugin {} cannot register lifecycle logical service {normalized}",
                spec.id
            )));
        }
        if !spec.system && clevis_rpc::is_protected_shared_path(&normalized) {
            return Err(CoreError::Policy(format!(
                "plugin {} cannot register protected shared logical service {normalized}",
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
        if is_reserved_lifecycle_namespace(mount) {
            return Err(CoreError::Policy(format!(
                "plugin {} cannot mount reserved lifecycle path {mount}",
                spec.id
            )));
        }
        let trusted_mount = mount == "/system"
            || mount.starts_with("/system/")
            || mount == "/common"
            || mount.starts_with("/common/");
        if spec.system {
            if !trusted_mount {
                return Err(CoreError::Policy(format!(
                    "system/common plugin {} requires a /system or /common mount, got {mount}",
                    spec.id
                )));
            }
        } else if clevis_rpc::is_protected_shared_path(mount) {
            return Err(CoreError::Policy(format!(
                "ordinary plugin {} cannot mount protected shared path {mount}",
                spec.id
            )));
        }
    } else if !spec.system
        && spec.services.iter().any(|service| {
            normalize_path(service)
                .map(|path| !is_lifecycle_service(&spec.id, &path))
                .unwrap_or(true)
        })
    {
        return Err(CoreError::Policy(format!(
            "plugin {} requires a mount grant for its services",
            spec.id
        )));
    }
    for service in &spec.services {
        let normalized = normalize_path(service).unwrap();
        if is_lifecycle_service(&spec.id, &normalized) {
            continue;
        }
        if is_reserved_lifecycle_namespace(&normalized) {
            return Err(CoreError::Policy(format!(
                "plugin {} service uses reserved lifecycle path {normalized}",
                spec.id
            )));
        }
        if spec.system {
            let shared_service = normalized == "/system"
                || normalized.starts_with("/system/")
                || normalized == "/common"
                || normalized.starts_with("/common/")
                || normalized == "/";
            if !shared_service {
                return Err(CoreError::Policy(format!(
                    "system/common plugin {} service outside /system or /common: {normalized}",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_spec_remaps_interface_paths_for_current_services() {
        let mut spec = PluginSpec::new("demo", vec!["/mnt/demo/echo".into()]);
        spec.logical_services = vec!["/demo/echo".into()];
        spec.interfaces = vec![InterfaceCatalogEntry {
            path: "/demo/echo".into(),
            logical_path: "/demo/echo".into(),
            version: 1,
            description: "Echo".into(),
            provider: "demo".into(),
            methods: Vec::new(),
            types: Vec::new(),
        }];
        let spec = normalize_spec(spec);
        assert_eq!(spec.interfaces[0].path, "/mnt/demo/echo");
        assert_eq!(spec.interfaces[0].logical_path, "/demo/echo");

        let unknown = map_interface_paths(
            vec![InterfaceCatalogEntry {
                path: "/keep/me".into(),
                logical_path: "/missing".into(),
                version: 1,
                description: String::new(),
                provider: "demo".into(),
                methods: Vec::new(),
                types: Vec::new(),
            }],
            &["/mnt/demo/echo".into()],
            &["/demo/echo".into()],
        );
        assert_eq!(unknown[0].path, "/keep/me");
    }

    #[test]
    fn active_interfaces_use_effective_routes_and_selected_provider() {
        let mut snapshot = RegistrySnapshot::default();
        let generation = Arc::new(Generation::test_stub(
            1,
            "plugin-a",
            vec!["/mnt/a".into(), "/mnt/a/extra".into()],
            vec!["/demo/a".into(), "/demo/a/extra".into()],
            vec![
                InterfaceCatalogEntry {
                    path: "/mnt/a".into(),
                    logical_path: "/demo/a".into(),
                    version: 2,
                    description: "A".into(),
                    provider: "plugin-a".into(),
                    methods: vec![clevis_rpc::InterfaceMethodSpec {
                        name: "ping".into(),
                        kind: "rpc".into(),
                        input: "bytes".into(),
                        output: "bytes".into(),
                    }],
                    types: Vec::new(),
                },
                InterfaceCatalogEntry {
                    path: "/mnt/a/extra".into(),
                    logical_path: "/demo/a/extra".into(),
                    version: 1,
                    description: "Extra".into(),
                    provider: "plugin-a".into(),
                    methods: Vec::new(),
                    types: Vec::new(),
                },
            ],
        ));
        insert_route(
            &mut snapshot.routes,
            "/mnt/a",
            RouteTarget {
                generation: generation.clone(),
                logical_path: "/demo/a".into(),
            },
        )
        .unwrap();
        insert_route(
            &mut snapshot.logical_routes,
            "/demo/a",
            RouteTarget {
                generation,
                logical_path: "/demo/a".into(),
            },
        )
        .unwrap();
        let entries = active_interface_entries(&snapshot);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "/mnt/a");
        assert_eq!(entries[0].logical_path, "/demo/a");
        assert_eq!(entries[0].provider, "plugin-a");
        assert_eq!(entries[0].version, 2);
        assert_eq!(entries[0].description, "A");
        assert_eq!(entries[0].methods.len(), 1);
    }

    #[test]
    fn common_namespace_is_reserved_for_system_plugins_except_own_lifecycle() {
        let plugins = HashMap::new();
        let snapshot = RegistrySnapshot::default();

        let mut ordinary = PluginSpec::new(
            "demo",
            vec![
                "/demo".into(),
                "/common/initial/demo".into(),
                "/common/close/demo".into(),
            ],
        );
        ordinary.mount = Some("/demo".into());
        assert!(validate_spec_against_plugins(&ordinary, &plugins, &snapshot).is_ok());

        let mut bad_mount = PluginSpec::new("demo", vec!["/common/storage".into()]);
        bad_mount.mount = Some("/common/storage".into());
        assert!(validate_spec_against_plugins(&bad_mount, &plugins, &snapshot).is_err());

        let mut foreign_lifecycle = PluginSpec::new("demo", vec!["/common/initial/other".into()]);
        foreign_lifecycle.mount = Some("/demo".into());
        assert!(validate_spec_against_plugins(&foreign_lifecycle, &plugins, &snapshot).is_err());

        let mut system = PluginSpec::new("storage", vec!["/common/storage".into()]);
        system.mount = Some("/common/storage".into());
        system.system = true;
        assert!(validate_spec_against_plugins(&system, &plugins, &snapshot).is_ok());

        let mut system_foreign = PluginSpec::new(
            "storage",
            vec!["/common/storage".into(), "/common/close/other".into()],
        );
        system_foreign.mount = Some("/common/storage".into());
        system_foreign.system = true;
        assert!(validate_spec_against_plugins(&system_foreign, &plugins, &snapshot).is_err());

        let mut lifecycle_mount = PluginSpec::new("demo", vec![]);
        lifecycle_mount.mount = Some("/common/initial/demo".into());
        assert!(validate_spec_against_plugins(&lifecycle_mount, &plugins, &snapshot).is_err());
    }
}
