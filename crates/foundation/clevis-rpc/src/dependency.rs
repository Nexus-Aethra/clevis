use clevis_manifest::Manifest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

pub const DEP_STATUS_ACTIVE: &str = "active";
pub const DEP_STATUS_PENDING_MISSING: &str = "pending_missing";
pub const DEP_STATUS_VERSION_MISMATCH: &str = "version_mismatch";
pub const DEP_STATUS_OPTIONAL_MISSING: &str = "optional_missing";
pub const DEP_STATUS_CONFLICT: &str = "conflict";
pub const DEP_STATUS_PROVIDER_PENDING: &str = "provider_pending";

/// Provider resolution candidate for an import.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct DependencyProvider {
    pub plugin_id: String,
    pub version: u32,
    pub priority: u32,
    /// "active", "pending", "inactive" or "disabled".
    #[serde(default)]
    pub state: String,
}

/// Resolution state for one manifest import.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct DependencyImport {
    pub path: String,
    pub version: u32,
    #[serde(default)]
    pub optional: bool,
    /// "active", "pending_missing", "version_mismatch", "optional_missing",
    /// "conflict" or "provider_pending".
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub provider: Option<DependencyProvider>,
    #[serde(default)]
    pub candidates: Vec<DependencyProvider>,
}

/// Aggregate dependency state attached to every plugin snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PluginDependencies {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub imports: Vec<DependencyImport>,
}

/// Result of resolving the enabled-import graph.
#[derive(Debug, Clone, Default)]
pub struct DependencyResolution {
    /// Per-plugin dependency details keyed by plugin id.
    pub plugins: HashMap<String, PluginDependencies>,
    /// Enabled plugins that must not be activated because of a required issue.
    pub pending: BTreeSet<String>,
    /// Deterministic load order for the non-pending enabled plugins.
    pub order: Vec<String>,
}

fn import_covers_path(import_path: &str, provided_path: &str) -> bool {
    let import = import_path.trim_end_matches('/');
    let provided = provided_path.trim_end_matches('/');
    if import.is_empty() {
        return true;
    }
    provided
        .strip_prefix(import)
        .map(|rest| rest.starts_with('/'))
        .unwrap_or(false)
}

/// Resolves every import of every known manifest against the candidate
/// provider pool (`loadable` plus already `active` plugins). Required
/// missing/version/conflict issues block only the affected plugin (and its
/// dependents) via `pending`; optional issues are reported but never block
/// loading.
pub fn resolve_dependencies(
    manifests: &HashMap<String, Manifest>,
    loadable: &HashSet<String>,
    active: &HashSet<String>,
) -> DependencyResolution {
    let mut manifest_ids: Vec<String> = manifests.keys().cloned().collect();
    manifest_ids.sort();
    let in_pool = |plugin_id: &str| loadable.contains(plugin_id) || active.contains(plugin_id);

    let mut providers_by_path: HashMap<String, Vec<DependencyProvider>> = HashMap::new();
    let mut disabled_by_path: HashMap<String, Vec<DependencyProvider>> = HashMap::new();
    let mut all_providers: Vec<(String, DependencyProvider)> = Vec::new();
    let mut all_disabled_providers: Vec<(String, DependencyProvider)> = Vec::new();
    for plugin_id in &manifest_ids {
        let Some(manifest) = manifests.get(plugin_id) else {
            continue;
        };
        for provide in &manifest.provides {
            let entry = DependencyProvider {
                plugin_id: plugin_id.clone(),
                version: provide.version,
                priority: manifest.plugin.priority,
                state: if active.contains(plugin_id) {
                    "active".into()
                } else if loadable.contains(plugin_id) {
                    "inactive".into()
                } else {
                    "disabled".into()
                },
            };
            if in_pool(plugin_id) {
                providers_by_path
                    .entry(provide.path.clone())
                    .or_default()
                    .push(entry.clone());
                all_providers.push((provide.path.clone(), entry));
            } else {
                disabled_by_path
                    .entry(provide.path.clone())
                    .or_default()
                    .push(entry.clone());
                all_disabled_providers.push((provide.path.clone(), entry));
            }
        }
    }
    let sort_providers = |providers: &mut Vec<DependencyProvider>| {
        providers.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.plugin_id.cmp(&right.plugin_id))
        });
    };
    for providers in providers_by_path.values_mut() {
        sort_providers(providers);
    }
    for providers in disabled_by_path.values_mut() {
        sort_providers(providers);
    }

    let mut resolved: HashMap<String, PluginDependencies> = HashMap::new();
    for plugin_id in &manifest_ids {
        let Some(manifest) = manifests.get(plugin_id) else {
            continue;
        };
        let mut imports = Vec::new();
        for import in &manifest.imports {
            let mut candidates: Vec<DependencyProvider> = providers_by_path
                .get(&import.path)
                .cloned()
                .unwrap_or_default();
            let mut disabled_candidates: Vec<DependencyProvider> = disabled_by_path
                .get(&import.path)
                .cloned()
                .unwrap_or_default();
            // An import may cover a namespace (for example /ui) provided by
            // several plugins under it (/ui/<owner>); resolve that union
            // instead of reporting a false missing dependency.
            let mut prefix_union = false;
            if candidates.is_empty() {
                let mut prefix_candidates: Vec<DependencyProvider> = all_providers
                    .iter()
                    .filter(|(provided_path, provider)| {
                        provider.plugin_id != *plugin_id
                            && import_covers_path(&import.path, provided_path)
                    })
                    .map(|(_, provider)| provider.clone())
                    .collect();
                let prefix_disabled: Vec<DependencyProvider> = all_disabled_providers
                    .iter()
                    .filter(|(provided_path, provider)| {
                        provider.plugin_id != *plugin_id
                            && import_covers_path(&import.path, provided_path)
                    })
                    .map(|(_, provider)| provider.clone())
                    .collect();
                if !prefix_candidates.is_empty() {
                    sort_providers(&mut prefix_candidates);
                    candidates = prefix_candidates;
                    disabled_candidates = prefix_disabled;
                    prefix_union = true;
                }
            }
            for candidate in &mut candidates {
                candidate.state = if active.contains(&candidate.plugin_id) {
                    "active".into()
                } else {
                    "pending".into()
                };
            }
            let mut all_candidates = candidates.clone();
            all_candidates.extend(disabled_candidates.clone());

            let mut status;
            let mut reason = String::new();
            let mut provider: Option<DependencyProvider> = None;
            if candidates.is_empty() {
                status = if import.optional {
                    DEP_STATUS_OPTIONAL_MISSING
                } else {
                    DEP_STATUS_PENDING_MISSING
                };
                reason = if disabled_candidates.is_empty() {
                    format!("no provider provides {} v{}", import.path, import.version)
                } else {
                    let ids = disabled_candidates
                        .iter()
                        .map(|candidate| candidate.plugin_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(
                        "no active provider provides {} v{} (disabled provider: {})",
                        import.path, import.version, ids
                    )
                };
            } else if prefix_union {
                let compatible = candidates
                    .iter()
                    .find(|candidate| candidate.version == import.version)
                    .cloned();
                if let Some(chosen) = compatible {
                    status = DEP_STATUS_ACTIVE;
                    provider = Some(chosen);
                } else {
                    let chosen = candidates[0].clone();
                    status = DEP_STATUS_VERSION_MISMATCH;
                    reason = format!(
                        "imports {} v{} but provider {} provides v{}",
                        import.path, import.version, chosen.plugin_id, chosen.version
                    );
                    provider = Some(chosen);
                }
            } else {
                let best_priority = candidates[0].priority;
                let best: Vec<&DependencyProvider> = candidates
                    .iter()
                    .filter(|candidate| candidate.priority == best_priority)
                    .collect();
                if best.len() > 1 {
                    status = DEP_STATUS_CONFLICT;
                    let ids = best
                        .iter()
                        .map(|candidate| candidate.plugin_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    reason = format!(
                        "provider conflict for {}: multiple providers with priority {} ({})",
                        import.path, best_priority, ids
                    );
                } else {
                    let chosen = candidates[0].clone();
                    provider = Some(chosen.clone());
                    if chosen.plugin_id == *plugin_id {
                        status = DEP_STATUS_CONFLICT;
                        reason = format!(
                            "plugin {} imports its own interface {}",
                            plugin_id, import.path
                        );
                    } else if chosen.version != import.version {
                        status = DEP_STATUS_VERSION_MISMATCH;
                        reason = format!(
                            "imports {} v{} but provider {} provides v{}",
                            import.path, import.version, chosen.plugin_id, chosen.version
                        );
                    } else {
                        status = DEP_STATUS_ACTIVE;
                    }
                }
            }
            if status.is_empty() {
                status = DEP_STATUS_ACTIVE;
            }
            imports.push(DependencyImport {
                path: import.path.clone(),
                version: import.version,
                optional: import.optional,
                status: status.to_string(),
                reason,
                provider,
                candidates: all_candidates,
            });
        }
        resolved.insert(
            plugin_id.clone(),
            PluginDependencies {
                status: DEP_STATUS_ACTIVE.into(),
                reason: String::new(),
                imports,
            },
        );
    }

    // Required import issues block the plugin; propagation marks dependents.
    let mut pending: BTreeSet<String> = BTreeSet::new();
    let mut pending_reasons: HashMap<String, String> = HashMap::new();
    for plugin_id in &manifest_ids {
        if !loadable.contains(plugin_id) {
            continue;
        }
        let Some(info) = resolved.get(plugin_id) else {
            continue;
        };
        if let Some(import) = info.imports.iter().find(|import| {
            !import.optional
                && matches!(
                    import.status.as_str(),
                    DEP_STATUS_PENDING_MISSING | DEP_STATUS_VERSION_MISMATCH | DEP_STATUS_CONFLICT
                )
        }) {
            pending.insert(plugin_id.clone());
            pending_reasons.insert(plugin_id.clone(), import.reason.clone());
        }
    }

    if !pending.is_empty() || !manifest_ids.is_empty() {
        loop {
            let snapshot = pending_reasons.clone();
            let mut changed = false;
            for plugin_id in &manifest_ids {
                let Some(info) = resolved.get_mut(plugin_id) else {
                    continue;
                };
                for import in info.imports.iter_mut() {
                    if import.status != DEP_STATUS_ACTIVE {
                        continue;
                    }
                    let Some(provider) = &import.provider else {
                        continue;
                    };
                    let Some(provider_reason) = snapshot.get(&provider.plugin_id) else {
                        continue;
                    };
                    import.status = DEP_STATUS_PROVIDER_PENDING.into();
                    import.reason = format!(
                        "provider {} is pending: {}",
                        provider.plugin_id, provider_reason
                    );
                    changed = true;
                    if !import.optional && loadable.contains(plugin_id) {
                        if pending.insert(plugin_id.clone()) {
                            pending_reasons.insert(plugin_id.clone(), import.reason.clone());
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    let provider_state = |plugin_id: &str| -> String {
        if active.contains(plugin_id) {
            "active".into()
        } else if pending.contains(plugin_id) {
            "pending".into()
        } else if loadable.contains(plugin_id) {
            "inactive".into()
        } else {
            "disabled".into()
        }
    };
    for info in resolved.values_mut() {
        for import in info.imports.iter_mut() {
            if let Some(provider) = &mut import.provider {
                provider.state = provider_state(&provider.plugin_id);
            }
            for candidate in &mut import.candidates {
                candidate.state = provider_state(&candidate.plugin_id);
            }
        }
        let blocking = info
            .imports
            .iter()
            .find(|import| !import.optional && import.status != DEP_STATUS_ACTIVE);
        let degraded = info
            .imports
            .iter()
            .find(|import| import.optional && import.status != DEP_STATUS_ACTIVE);
        if let Some(import) = blocking.or(degraded) {
            info.status = import.status.clone();
            info.reason = import.reason.clone();
        } else {
            info.status = DEP_STATUS_ACTIVE.into();
            info.reason.clear();
        }
    }

    let mut order_deps: HashMap<String, Vec<String>> = HashMap::new();
    for plugin_id in &manifest_ids {
        if !loadable.contains(plugin_id) || pending.contains(plugin_id) {
            continue;
        }
        let mut deps = Vec::new();
        if let Some(info) = resolved.get(plugin_id) {
            for import in &info.imports {
                if import.status != DEP_STATUS_ACTIVE {
                    continue;
                }
                if let Some(provider) = &import.provider {
                    if loadable.contains(&provider.plugin_id) {
                        deps.push(provider.plugin_id.clone());
                    }
                }
            }
        }
        deps.sort();
        deps.dedup();
        order_deps.insert(plugin_id.clone(), deps);
    }
    let mut sorted_loadable: Vec<String> = loadable
        .iter()
        .filter(|plugin_id| !pending.contains(*plugin_id))
        .cloned()
        .collect();
    sorted_loadable.sort_by(|left, right| {
        let rank = |id: &str| if id == "cli-control" { 0 } else { 1 };
        rank(left).cmp(&rank(right)).then_with(|| left.cmp(right))
    });
    let mut order = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut visiting: HashSet<String> = HashSet::new();
    for plugin_id in &sorted_loadable {
        visit_dependency(
            plugin_id,
            &order_deps,
            &pending,
            &mut visiting,
            &mut visited,
            &mut order,
        );
    }

    DependencyResolution {
        plugins: resolved,
        pending,
        order,
    }
}

fn visit_dependency(
    plugin_id: &str,
    deps: &HashMap<String, Vec<String>>,
    pending: &BTreeSet<String>,
    visiting: &mut HashSet<String>,
    visited: &mut HashSet<String>,
    order: &mut Vec<String>,
) {
    if visited.contains(plugin_id) {
        return;
    }
    if !visiting.insert(plugin_id.to_string()) {
        // Service dependencies resolve dynamically through the router, so a
        // cycle is allowed; break it deterministically instead of deadlocking.
        return;
    }
    if let Some(plugin_deps) = deps.get(plugin_id) {
        for dep in plugin_deps {
            if pending.contains(dep) || !deps.contains_key(dep) {
                continue;
            }
            visit_dependency(dep, deps, pending, visiting, visited, order);
        }
    }
    visiting.remove(plugin_id);
    visited.insert(plugin_id.to_string());
    order.push(plugin_id.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_manifest::{ImportSpec, MethodKind, MethodSpec, PluginMeta, ProvideSpec};
    use std::collections::HashMap;

    fn manifest(
        id: &str,
        priority: u32,
        imports: Vec<ImportSpec>,
        provides: Vec<ProvideSpec>,
    ) -> Manifest {
        Manifest {
            plugin: PluginMeta {
                id: id.into(),
                version: "0.1.0".into(),
                description: id.into(),
                mount: Some(format!("/{id}")),
                layer: clevis_manifest::Layer::VKernel,
                requires: Vec::new(),
                state_schema: 1,
                priority,
                concurrency: 1,
                backend: "native".into(),
                build_backend: None,
                artifact: None,
            },
            types: Vec::new(),
            imports,
            provides,
            direct_provides: Vec::new(),
            direct_imports: Vec::new(),
        }
    }

    fn import(path: &str, version: u32, optional: bool) -> ImportSpec {
        ImportSpec {
            path: path.into(),
            version,
            description: path.into(),
            optional,
            methods: Vec::new(),
            method_specs: vec![MethodSpec {
                name: "ping".into(),
                input: "bytes".into(),
                output: "bytes".into(),
                kind: MethodKind::Rpc,
            }],
        }
    }

    fn provide(path: &str, version: u32) -> ProvideSpec {
        ProvideSpec {
            path: path.into(),
            version,
            description: path.into(),
            methods: Vec::new(),
        }
    }

    fn maps(items: Vec<Manifest>) -> HashMap<String, Manifest> {
        items
            .into_iter()
            .map(|item| (item.plugin.id.clone(), item))
            .collect()
    }

    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    #[test]
    fn resolves_active_provider_and_load_order() {
        let manifests = maps(vec![
            manifest("provider", 0, vec![], vec![provide("/svc", 1)]),
            manifest("consumer", 0, vec![import("/svc", 1, false)], vec![]),
        ]);
        let loadable = set(&["provider", "consumer"]);
        let resolution = resolve_dependencies(&manifests, &loadable, &set(&[]));
        assert!(resolution.pending.is_empty());
        assert_eq!(
            resolution.order,
            vec!["provider".to_string(), "consumer".to_string()]
        );
        let consumer = &resolution.plugins["consumer"];
        assert_eq!(consumer.status, DEP_STATUS_ACTIVE);
        let dep = &consumer.imports[0];
        assert_eq!(dep.status, DEP_STATUS_ACTIVE);
        assert_eq!(dep.provider.as_ref().unwrap().plugin_id, "provider");
        assert_eq!(dep.provider.as_ref().unwrap().version, 1);
        assert_eq!(dep.provider.as_ref().unwrap().priority, 0);
    }

    #[test]
    fn required_missing_blocks_plugin_and_propagates() {
        let manifests = maps(vec![
            manifest(
                "blocked",
                0,
                vec![import("/missing", 1, false)],
                vec![provide("/blocked", 1)],
            ),
            manifest("dependent", 0, vec![import("/blocked", 1, false)], vec![]),
            manifest("healthy", 0, vec![], vec![]),
        ]);
        let loadable = set(&["blocked", "dependent", "healthy"]);
        let resolution = resolve_dependencies(&manifests, &loadable, &set(&[]));
        assert!(resolution.pending.contains("blocked"));
        assert!(resolution.pending.contains("dependent"));
        assert!(!resolution.pending.contains("healthy"));
        assert_eq!(resolution.order, vec!["healthy".to_string()]);
        let blocked = &resolution.plugins["blocked"];
        assert_eq!(blocked.status, DEP_STATUS_PENDING_MISSING);
        assert_eq!(blocked.imports[0].status, DEP_STATUS_PENDING_MISSING);
        assert!(blocked.imports[0].provider.is_none());
        assert!(blocked.imports[0].reason.contains("/missing"));
        let dependent = &resolution.plugins["dependent"];
        assert_eq!(dependent.status, DEP_STATUS_PROVIDER_PENDING);
        assert!(dependent.reason.contains("blocked"));
    }

    #[test]
    fn optional_missing_is_reported_without_blocking() {
        let manifests = maps(vec![manifest(
            "agent-tools",
            0,
            vec![import("/common/clevis-gateway", 1, true)],
            vec![],
        )]);
        let loadable = set(&["agent-tools"]);
        let resolution = resolve_dependencies(&manifests, &loadable, &set(&[]));
        assert!(resolution.pending.is_empty());
        assert_eq!(resolution.order, vec!["agent-tools".to_string()]);
        let info = &resolution.plugins["agent-tools"];
        assert_eq!(info.status, DEP_STATUS_OPTIONAL_MISSING);
        assert_eq!(info.imports[0].status, DEP_STATUS_OPTIONAL_MISSING);
        assert!(info.imports[0].optional);
        assert!(info.reason.contains("/common/clevis-gateway"));
    }

    #[test]
    fn version_mismatch_is_reported_for_required_and_optional() {
        let manifests = maps(vec![
            manifest("provider", 0, vec![], vec![provide("/svc", 2)]),
            manifest("required", 0, vec![import("/svc", 1, false)], vec![]),
            manifest("optional", 0, vec![import("/svc", 1, true)], vec![]),
        ]);
        let loadable = set(&["provider", "required", "optional"]);
        let resolution = resolve_dependencies(&manifests, &loadable, &set(&[]));
        assert!(resolution.pending.contains("required"));
        assert!(!resolution.pending.contains("optional"));
        let required = &resolution.plugins["required"];
        assert_eq!(required.status, DEP_STATUS_VERSION_MISMATCH);
        assert_eq!(required.imports[0].status, DEP_STATUS_VERSION_MISMATCH);
        let provider = required.imports[0].provider.as_ref().unwrap();
        assert_eq!(provider.plugin_id, "provider");
        assert_eq!(provider.version, 2);
        assert!(required.imports[0].reason.contains("v1"));
        assert!(required.imports[0].reason.contains("v2"));
        let optional = &resolution.plugins["optional"];
        assert_eq!(optional.status, DEP_STATUS_VERSION_MISMATCH);
        assert_eq!(optional.imports[0].status, DEP_STATUS_VERSION_MISMATCH);
    }

    #[test]
    fn provider_conflict_and_priority_are_resolved() {
        let manifests = maps(vec![
            manifest("low", 0, vec![], vec![provide("/svc", 1)]),
            manifest("high-a", 5, vec![], vec![provide("/svc", 1)]),
            manifest("high-b", 5, vec![], vec![provide("/svc", 1)]),
            manifest("consumer", 0, vec![import("/svc", 1, false)], vec![]),
        ]);
        let loadable = set(&["low", "high-a", "high-b", "consumer"]);
        let resolution = resolve_dependencies(&manifests, &loadable, &set(&[]));
        assert!(resolution.pending.contains("consumer"));
        let consumer = &resolution.plugins["consumer"];
        assert_eq!(consumer.status, DEP_STATUS_CONFLICT);
        assert_eq!(consumer.imports[0].status, DEP_STATUS_CONFLICT);
        assert!(consumer.imports[0].reason.contains("high-a"));
        assert!(consumer.imports[0].reason.contains("high-b"));

        let manifests = maps(vec![
            manifest("low", 0, vec![], vec![provide("/svc", 1)]),
            manifest("high", 5, vec![], vec![provide("/svc", 1)]),
            manifest("consumer", 0, vec![import("/svc", 1, false)], vec![]),
        ]);
        let loadable = set(&["low", "high", "consumer"]);
        let resolution = resolve_dependencies(&manifests, &loadable, &set(&[]));
        assert!(!resolution.pending.contains("consumer"));
        let provider = resolution.plugins["consumer"].imports[0]
            .provider
            .as_ref()
            .unwrap();
        assert_eq!(provider.plugin_id, "high");
        assert_eq!(provider.priority, 5);
    }

    #[test]
    fn disabled_provider_is_reported_as_missing_candidate() {
        let manifests = maps(vec![
            manifest("provider", 0, vec![], vec![provide("/svc", 1)]),
            manifest("consumer", 0, vec![import("/svc", 1, true)], vec![]),
        ]);
        let loadable = set(&["consumer"]);
        let resolution = resolve_dependencies(&manifests, &loadable, &set(&[]));
        let consumer = &resolution.plugins["consumer"];
        assert_eq!(consumer.status, DEP_STATUS_OPTIONAL_MISSING);
        let dep = &consumer.imports[0];
        assert_eq!(dep.status, DEP_STATUS_OPTIONAL_MISSING);
        assert!(dep.provider.is_none());
        assert_eq!(dep.candidates.len(), 1);
        assert_eq!(dep.candidates[0].plugin_id, "provider");
        assert_eq!(dep.candidates[0].state, "disabled");
        assert!(dep.reason.contains("disabled provider: provider"));
    }

    #[test]
    fn prefix_namespace_import_resolves_union_of_child_providers() {
        let manifests = maps(vec![
            manifest("bridge", 0, vec![import("/ui", 1, true)], vec![]),
            manifest("renderer", 0, vec![], vec![provide("/ui/render/r-gpui", 1)]),
            manifest(
                "agent-banana",
                0,
                vec![],
                vec![provide("/ui/agent-banana", 1)],
            ),
        ]);
        let loadable = set(&["bridge", "renderer", "agent-banana"]);
        let resolution = resolve_dependencies(&manifests, &loadable, &set(&[]));
        let info = &resolution.plugins["bridge"];
        assert_eq!(info.status, DEP_STATUS_ACTIVE);
        let dep = &info.imports[0];
        assert_eq!(dep.status, DEP_STATUS_ACTIVE);
        assert!(dep.provider.is_some());
        assert_eq!(dep.candidates.len(), 2);
    }

    #[test]
    fn active_preloaded_provider_satisfies_import() {
        let manifests = maps(vec![
            manifest("system-provider", 0, vec![], vec![provide("/sys", 1)]),
            manifest("consumer", 0, vec![import("/sys", 1, false)], vec![]),
        ]);
        let loadable = set(&["consumer"]);
        let resolution = resolve_dependencies(&manifests, &loadable, &set(&["system-provider"]));
        assert!(resolution.pending.is_empty());
        assert_eq!(resolution.order, vec!["consumer".to_string()]);
        let provider = resolution.plugins["consumer"].imports[0]
            .provider
            .as_ref()
            .unwrap();
        assert_eq!(provider.plugin_id, "system-provider");
        assert_eq!(provider.state, "active");
    }
}
