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
