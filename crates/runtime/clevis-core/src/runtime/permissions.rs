use super::*;

impl Runtime {
    pub fn new(permissions: PermissionStore) -> Self {
        Self::with_policy(permissions, Duration::from_secs(5), Duration::from_secs(5))
    }

    pub fn with_policy(
        permissions: PermissionStore,
        retire_delay: Duration,
        drain_timeout: Duration,
    ) -> Self {
        Self {
            current: ArcSwap::from_pointee(RegistrySnapshot::default()),
            permissions: ArcSwap::from_pointee(permissions),
            inherited_permissions: ArcSwap::from_pointee(PermissionStore::default()),
            permission_update: Mutex::new(()),
            plugin_mounts: ArcSwap::from_pointee(HashMap::new()),
            state_store: None,
            plugins: Mutex::new(HashMap::new()),
            retired: Mutex::new(Vec::new()),
            next_generation: AtomicU64::new(1),
            retire_delay,
            drain_timeout,
            events: EventBus::new(1024),
            regions: SharedRegionManager::new(),
            tasks: TaskManager::new(),
            streams: Mutex::new(HashMap::new()),
            next_stream: AtomicU64::new(1),
            capability_authority: CapabilityAuthority::new(),
        }
    }

    pub fn with_state_store(mut self, store: Arc<dyn StateStore>) -> Self {
        self.state_store = Some(store);
        self
    }

    pub fn permissions(&self) -> PermissionStore {
        (*self.permissions.load_full()).clone()
    }

    pub fn allows(&self, plugin_id: &str, service: &str) -> bool {
        let Some(service) = clevis_manifest::normalize_path(service) else {
            return false;
        };
        if clevis_rpc::is_system_path(&service) && !self.is_system_identity(plugin_id) {
            return false;
        }
        self.permissions.load().allows(plugin_id, &service)
            || self
                .inherited_permissions
                .load()
                .allows(plugin_id, &service)
    }

    /// Internal identities plus plugins admitted into the system trust class
    /// are the only callers allowed to reach `/system/**`.
    pub fn is_system_identity(&self, plugin_id: &str) -> bool {
        if matches!(plugin_id, "host" | "cli") {
            return true;
        }
        self.plugins
            .lock()
            .ok()
            .and_then(|plugins| plugins.get(plugin_id).map(|meta| meta.current.system))
            .unwrap_or(false)
    }

    pub fn replace_inherited_permissions(&self, permissions: PermissionStore) {
        self.inherited_permissions.store(Arc::new(permissions));
    }

    pub fn inherited_grants(&self, plugin_id: &str) -> Vec<String> {
        self.inherited_permissions.load().direct_grants(plugin_id)
    }

    /// Explicit grants plus grants inherited from aggregate scope policies.
    pub fn effective_permissions(&self) -> PermissionStore {
        let mut merged = (*self.permissions.load_full()).clone();
        let inherited = self.inherited_permissions.load_full();
        for (plugin_id, services) in &inherited.grants {
            for service in services {
                merged.grant(plugin_id.clone(), service.clone());
            }
        }
        merged
    }

    pub fn plugin_mounts(&self) -> HashMap<String, String> {
        (*self.plugin_mounts.load_full()).clone()
    }

    pub fn replace_plugin_mounts(&self, mounts: HashMap<String, String>) {
        self.plugin_mounts.store(Arc::new(mounts));
    }

    pub fn replace_permissions(&self, permissions: PermissionStore) {
        let _guard = self
            .permission_update
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.permissions.store(Arc::new(permissions));
    }

    pub fn grant(&self, plugin_id: impl Into<String>, service: impl Into<String>) {
        let _guard = self
            .permission_update
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut next = (*self.permissions.load_full()).clone();
        next.grant(plugin_id, service);
        self.permissions.store(Arc::new(next));
    }

    pub fn revoke(&self, plugin_id: &str, service: &str) -> bool {
        let _guard = self
            .permission_update
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut next = (*self.permissions.load_full()).clone();
        let removed = next.revoke(plugin_id, service);
        self.permissions.store(Arc::new(next));
        removed
    }
}

impl Runtime {
    /// Interfaces the caller declared in its manifest import blocks.
    /// None means the caller is not a plugin (host, cli or unknown identity).
    pub fn declared_imports(&self, plugin_id: &str) -> Option<Vec<String>> {
        self.plugins.lock().ok().and_then(|plugins| {
            plugins
                .get(plugin_id)
                .map(|meta| meta.current.imports.clone())
        })
    }

    /// Fail-closed guard for every interface call: a plugin may only reach the
    /// interfaces it declared as imports, plus the interfaces it provides
    /// itself. Anything else is rejected instead of being routed.
    pub fn authorize_interface(&self, caller_id: &str, service: &str) -> Result<(), CoreError> {
        let Some(imports) = self.declared_imports(caller_id) else {
            return Ok(());
        };
        if clevis_manifest::normalize_path(service).is_none() {
            return Err(CoreError::Policy(format!(
                "plugin {caller_id} requested an invalid interface path: {service}"
            )));
        }
        let own = self
            .plugins
            .lock()
            .ok()
            .and_then(|plugins| plugins.get(caller_id).cloned())
            .map(|meta| {
                meta.services
                    .iter()
                    .chain(meta.logical_services.iter())
                    .cloned()
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();
        if interface_declared(&imports, &own, service) {
            return Ok(());
        }
        // A remounted interface is reachable through its effective path as well.
        // Resolve the requested route to its logical interface name so the
        // manifest declaration, not the deployment path, decides access.
        if let Some(logical) = self.route_logical_path(service) {
            if interface_declared(&imports, &own, &logical) {
                return Ok(());
            }
        }
        Err(CoreError::Policy(format!(
            "plugin {caller_id} called {service}, which is missing from its manifest imports"
        )))
    }

    /// Logical interface name behind a routed path, used to accept the
    /// effective mount path of an interface the caller did declare.
    fn route_logical_path(&self, service: &str) -> Option<String> {
        let normalized = clevis_manifest::normalize_path(service)?;
        let snapshot = self.current.load_full();
        for routes in [&snapshot.routes, &snapshot.logical_routes] {
            if let Some(logical) = routes
                .get(&normalized)
                .and_then(|targets| targets.first())
                .map(|target| target.logical_path.clone())
            {
                return Some(logical);
            }
        }
        None
    }
}

/// A call is declared when the requested interface is covered by a declared
/// import or by one of the caller's own provided interfaces. Coverage follows
/// path segment boundaries, so /demo/b covers /demo/b/x but never /demo/b2.
pub(crate) fn interface_declared(imports: &[String], own: &[String], service: &str) -> bool {
    let Some(normalized) = clevis_manifest::normalize_path(service) else {
        return false;
    };
    let covers = |path: &str| {
        clevis_manifest::normalize_path(path)
            .map(|path| clevis_manifest::is_path_within(&path, &normalized))
            .unwrap_or(false)
    };
    imports.iter().any(|import| covers(import)) || own.iter().any(|own| covers(own))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn declared_imports_cover_nested_interfaces_on_segment_boundaries() {
        let imports = paths(&["/demo/b"]);
        assert!(interface_declared(&imports, &[], "/demo/b"));
        assert!(interface_declared(&imports, &[], "/demo/b/ping"));
        assert!(!interface_declared(&imports, &[], "/demo/b2"));
        assert!(!interface_declared(&imports, &[], "/demo/a"));
    }

    #[test]
    fn undeclared_and_own_interfaces_are_separated() {
        let imports = paths(&["/demo/b"]);
        assert!(interface_declared(&imports, &[], "/demo/b"));
        let own = paths(&["/demo/a"]);
        assert!(interface_declared(&[], &own, "/demo/a"));
        assert!(!interface_declared(&[], &own, "/demo/c"));
        assert!(!interface_declared(&[], &[], "/demo/a"));
        assert!(!interface_declared(&imports, &own, "/system/nexusdb/kv"));
    }
}
