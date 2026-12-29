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
            pending_imports: Mutex::new(HashMap::new()),
            retired: Mutex::new(Vec::new()),
            handoff: Mutex::new(HashSet::new()),
            handoff_cv: Condvar::new(),
            reaper_gate: Mutex::new(()),
            next_generation: AtomicU64::new(1),
            retire_delay,
            drain_timeout,
            events: EventBus::new(1024),
            regions: SharedRegionManager::new(),
            tasks: TaskManager::new(),
            streams: Mutex::new(HashMap::new()),
            next_stream: AtomicU64::new(1),
            capability_authority: CapabilityAuthority::new(),
            library_cache: Arc::new(LibraryCache::new()),
            kernel_core: None,
            vkernel_id: None,
            bridge_client: RwLock::new(None),
            pending_remote: Mutex::new(HashSet::new()),
            remote_epochs: Mutex::new(HashMap::new()),
            bridge_call_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Shares one process/kernel LibraryCache across runtimes/generations.
    pub fn with_library_cache(mut self, cache: Arc<LibraryCache>) -> Self {
        self.library_cache = cache;
        self
    }

    /// Binds this v-kernel runtime to the kernel-backed data plane.
    pub(crate) fn with_kernel(
        mut self,
        kernel_core: Arc<crate::kernel::KernelCore>,
        vkernel_id: clevis_kernel_api::VKernelId,
    ) -> Self {
        self.kernel_core = Some(kernel_core);
        self.vkernel_id = Some(vkernel_id);
        self
    }

    /// Binds a kernel-layer runtime (kernel-public services) to the kernel
    /// core without assigning a home v-kernel: data calls must get their
    /// v-kernel from the active invocation scope.
    pub(crate) fn with_kernel_public(
        mut self,
        kernel_core: Arc<crate::kernel::KernelCore>,
    ) -> Self {
        self.kernel_core = Some(kernel_core);
        self.vkernel_id = None;
        self
    }

    pub(crate) fn kernel_core(&self) -> Option<&Arc<crate::kernel::KernelCore>> {
        self.kernel_core.as_ref()
    }

    pub fn vkernel_id(&self) -> Option<&clevis_kernel_api::VKernelId> {
        self.vkernel_id.as_ref()
    }

    pub fn library_cache(&self) -> Arc<LibraryCache> {
        self.library_cache.clone()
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

/// Temporarily installs the declared imports of one generation. Nested guards
/// restore the previous entry, so a candidate's imports never leak into the
/// old generation's `close`/rollback `initial` hooks (or vice versa).
pub(crate) struct PendingImportsGuard<'a> {
    runtime: &'a Runtime,
    plugin_id: String,
    previous: Option<Vec<String>>,
}

impl<'a> PendingImportsGuard<'a> {
    pub(crate) fn new(runtime: &'a Runtime, spec: &PluginSpec) -> Self {
        Self::for_imports(runtime, &spec.id, spec.imports.clone())
    }

    pub(crate) fn for_imports(runtime: &'a Runtime, plugin_id: &str, imports: Vec<String>) -> Self {
        let previous = runtime.set_pending_imports(plugin_id, imports);
        Self {
            runtime,
            plugin_id: plugin_id.to_string(),
            previous,
        }
    }
}

impl Drop for PendingImportsGuard<'_> {
    fn drop(&mut self) {
        self.runtime
            .restore_pending_imports(&self.plugin_id, self.previous.take());
    }
}

impl Runtime {
    /// Registers the imports of a plugin generation that is currently loading
    /// or running a lifecycle hook, returning the previous entry so nested
    /// scopes can be restored exactly.
    pub(super) fn set_pending_imports(
        &self,
        plugin_id: &str,
        imports: Vec<String>,
    ) -> Option<Vec<String>> {
        let mut pending = self
            .pending_imports
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        pending.insert(plugin_id.to_string(), imports)
    }

    pub(super) fn restore_pending_imports(&self, plugin_id: &str, previous: Option<Vec<String>>) {
        let mut pending = self
            .pending_imports
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match previous {
            Some(imports) => {
                pending.insert(plugin_id.to_string(), imports);
            }
            None => {
                pending.remove(plugin_id);
            }
        }
    }

    /// Interfaces the caller declared in its manifest import blocks.
    /// Loaded, loading and draining plugins all answer from their manifest;
    /// `None` means the caller is not a plugin identity at all.
    pub fn declared_imports(&self, plugin_id: &str) -> Option<Vec<String>> {
        // A loading generation must already answer with its own manifest, so
        // pending wins over the generation that is still serving traffic.
        {
            let pending = self
                .pending_imports
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(imports) = pending.get(plugin_id) {
                return Some(imports.clone());
            }
        }
        {
            let plugins = self
                .plugins
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(meta) = plugins.get(plugin_id) {
                return Some(meta.current.imports.clone());
            }
        }
        let retired = self
            .retired
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        retired
            .iter()
            .rev()
            .find(|generation| generation.plugin_id == plugin_id)
            .map(|generation| generation.imports.clone())
    }

    /// Fail-closed guard for every interface call. A plugin may only call an
    /// interface it declared in its manifest imports (or one it provides
    /// itself). The decision is made on the resolved interface identity, so a
    /// remounted interface stays reachable through its effective path. Callers
    /// that are not plugins are left to the permission store because the host
    /// chooses their identity and a plugin cannot forge one.
    pub fn authorize_interface(&self, caller_id: &str, service: &str) -> Result<(), CoreError> {
        let Some(normalized) = clevis_manifest::normalize_path(service) else {
            return Err(CoreError::Policy(format!(
                "caller {caller_id} requested an invalid interface path: {service}"
            )));
        };
        let Some(imports) = self.declared_imports(caller_id) else {
            // Not a plugin identity: the host and CLI impersonate callers for
            // administration and tests, and their access stays governed by the
            // permission store because a plugin cannot choose its caller id.
            return Ok(());
        };
        if let Some((owner, logical)) = self.resolve_interface_owner(&normalized) {
            if owner == caller_id || import_covers(&imports, &logical) {
                return Ok(());
            }
            return Err(CoreError::Policy(format!(
                "plugin {caller_id} called {normalized} ({logical}), which is missing from its manifest imports"
            )));
        }
        // Nothing is routed yet: keep the declared-name check so a missing
        // provider still surfaces as NOT_FOUND from the router.
        if import_covers(&imports, &normalized) || self.own_covers(caller_id, &normalized) {
            return Ok(());
        }
        Err(CoreError::Policy(format!(
            "plugin {caller_id} called {normalized}, which is missing from its manifest imports"
        )))
    }

    /// Provided interfaces of the caller, matched on path segment boundaries.
    fn own_covers(&self, caller_id: &str, service: &str) -> bool {
        self.plugins
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(caller_id)
            .map(|meta| {
                meta.services
                    .iter()
                    .chain(meta.logical_services.iter())
                    .any(|own| {
                        clevis_manifest::normalize_path(own)
                            .map(|own| clevis_manifest::is_path_within(&own, service))
                            .unwrap_or(false)
                    })
            })
            .unwrap_or(false)
    }

    /// Accepting provider and logical interface name behind a routed path.
    fn resolve_interface_owner(&self, service: &str) -> Option<(String, String)> {
        let snapshot = self.current.load_full();
        // Same precedence as the router: effective routes first, then the
        // declared logical names, so authorization matches where the call goes.
        for routes in [&snapshot.routes, &snapshot.logical_routes] {
            if let Some(target) = routes.get(service).and_then(|targets| {
                targets
                    .iter()
                    .find(|target| target.generation.state() == GenerationState::Accepting)
            }) {
                return Some((
                    target.generation.plugin_id.clone(),
                    target.logical_path.clone(),
                ));
            }
        }
        None
    }
}

fn import_covers(imports: &[String], service: &str) -> bool {
    imports.iter().any(|import| {
        clevis_manifest::normalize_path(import)
            .map(|import| clevis_manifest::is_path_within(&import, service))
            .unwrap_or(false)
    })
}

/// A call is declared when the resolved interface is covered by a declared
/// import. Coverage follows path segment boundaries, so /demo/b covers
/// /demo/b/x but never /demo/b2.
#[cfg(test)]
pub(crate) fn interface_declared(imports: &[String], own: &[String], service: &str) -> bool {
    let Some(normalized) = clevis_manifest::normalize_path(service) else {
        return false;
    };
    import_covers(imports, &normalized)
        || own.iter().any(|own| {
            clevis_manifest::normalize_path(own)
                .map(|own| clevis_manifest::is_path_within(&own, &normalized))
                .unwrap_or(false)
        })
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
    fn nested_pending_imports_restore_previous_manifest() {
        let runtime = Runtime::with_policy(
            PermissionStore::default(),
            Duration::from_millis(10),
            Duration::from_millis(50),
        );
        let mut candidate = PluginSpec::new("demo", vec!["/demo".into()]);
        candidate.imports = paths(&["/common/storage"]);
        {
            let _candidate = PendingImportsGuard::new(&runtime, &candidate);
            assert_eq!(
                runtime.declared_imports("demo"),
                Some(vec!["/common/storage".to_string()])
            );
            {
                let _old = PendingImportsGuard::for_imports(&runtime, "demo", paths(&["/demo/b"]));
                assert_eq!(
                    runtime.declared_imports("demo"),
                    Some(vec!["/demo/b".to_string()])
                );
            }
            assert_eq!(
                runtime.declared_imports("demo"),
                Some(vec!["/common/storage".to_string()])
            );
        }
        assert_eq!(runtime.declared_imports("demo"), None);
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

impl Runtime {
    /// Control-plane reads are interface calls of the cli-control plugin, so
    /// they follow the same declaration check as any other interface call.
    pub fn authorize_control_read(&self, caller_id: &str) -> Result<(), CoreError> {
        for path in ["/system/cli/status", "/system/cli/snapshot"] {
            if self.allows(caller_id, path) {
                return self.authorize_interface(caller_id, path);
            }
        }
        Err(CoreError::PermissionDenied {
            caller: caller_id.to_string(),
            service: "/system/cli/status".into(),
        })
    }
}
