use super::routing::*;
use super::*;

struct GenerationCleanupGuard {
    generation: Arc<Generation>,
    armed: bool,
}

impl GenerationCleanupGuard {
    fn new(generation: Arc<Generation>) -> Self {
        Self {
            generation,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for GenerationCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.generation.close_all();
        }
    }
}

impl Runtime {
    pub(super) fn begin_handoff(&self, generation: &Generation) -> Result<(), CoreError> {
        // Keep the old generation in `Accepting` while it drains so existing
        // requests and route lookup still see it; the handoff set is what
        // blocks new leases until the reload commits or aborts.
        let mut handoff = self.handoff.lock().map_err(lock_error)?;
        handoff.insert(generation.id);
        Ok(())
    }

    pub(super) fn end_handoff(&self, generation_id: u64) {
        if let Ok(mut handoff) = self.handoff.lock() {
            handoff.remove(&generation_id);
        }
        self.handoff_cv.notify_all();
    }

    pub(super) fn wait_generation_drained(
        &self,
        generation: &Generation,
        timeout: Duration,
    ) -> bool {
        let start = Instant::now();
        loop {
            if generation.active_calls() == 0 {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(super) fn run_initial_hook(
        &self,
        generation: &Generation,
        reason: &str,
        previous_version: Option<&str>,
    ) -> Result<(), CoreError> {
        let _imports = PendingImportsGuard::for_imports(
            self,
            &generation.plugin_id,
            generation.imports.clone(),
        );
        match generation.notify_initial(reason, previous_version, self.drain_timeout) {
            InitialNotification::NotDeclared | InitialNotification::Completed => Ok(()),
            InitialNotification::TimedOut => Err(CoreError::Timeout(format!(
                "plugin {} initial hook timed out",
                generation.plugin_id
            ))),
            InitialNotification::Failed(error) => Err(CoreError::Plugin(format!(
                "plugin {} initial hook failed: {error}",
                generation.plugin_id
            ))),
        }
    }

    pub(super) fn run_close_hook(
        &self,
        generation: &Generation,
        reason: &str,
        timeout: Duration,
    ) -> CloseNotification {
        let _imports = PendingImportsGuard::for_imports(
            self,
            &generation.plugin_id,
            generation.imports.clone(),
        );
        generation.notify_close(reason, timeout)
    }

    /// Stops accepting new calls and closes every loaded plugin (invoking the
    /// manifest `close` lifecycle hook) before releasing library references.
    pub fn shutdown(self: &Arc<Self>) -> Result<(), CoreError> {
        let mut ids: Vec<String> = self
            .plugins
            .lock()
            .map_err(lock_error)?
            .keys()
            .cloned()
            .collect();
        ids.sort();
        ids.reverse();
        let mut first_error = None;
        for plugin_id in ids {
            if let Err(error) = self.unload_plugin(&plugin_id, false) {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Installs the Unix-socket client used to reach the `plugin-bridge`
    /// system plugin. Without a client every generation stays local.
    pub fn set_bridge_client(&self, client: clevis_bridge_protocol::BridgeClient) {
        *self
            .bridge_client
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Some(client);
    }

    pub fn clear_bridge_client(&self) {
        *self
            .bridge_client
            .write()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }

    pub(crate) fn bridge_client(&self) -> Option<clevis_bridge_protocol::BridgeClient> {
        self.bridge_client
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn register_pending_remote(&self, plugin_id: &str, generation_id: u64) {
        self.pending_remote
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert((plugin_id.to_string(), generation_id));
    }

    fn unregister_pending_remote(&self, plugin_id: &str, generation_id: u64) {
        self.pending_remote
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&(plugin_id.to_string(), generation_id));
    }

    fn register_remote_epoch(&self, plugin_id: &str, generation_id: u64, worker_epoch: u64) {
        self.remote_epochs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert((plugin_id.to_string(), generation_id), worker_epoch);
    }

    /// Advances the worker incarnation epoch for a remote generation. A higher
    /// epoch proves the previous worker incarnation is gone, so stale event,
    /// stream and task resources owned by that generation are released before
    /// the new worker's operations are accepted. Calls from an older epoch are
    /// rejected so a restarted worker cannot be manipulated by a stale peer.
    pub(crate) fn advance_remote_epoch(
        &self,
        plugin_id: &str,
        generation_id: u64,
        worker_epoch: u64,
    ) -> Result<bool, CoreError> {
        let changed = {
            let mut epochs = self
                .remote_epochs
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let key = (plugin_id.to_string(), generation_id);
            match epochs.get(&key).copied() {
                Some(current) if worker_epoch < current => {
                    return Err(CoreError::GenerationRetired(format!(
                        "{plugin_id} generation {generation_id} worker epoch {worker_epoch} is older than {current}"
                    )))
                }
                Some(current) if worker_epoch == current => false,
                Some(_) => {
                    epochs.insert(key, worker_epoch);
                    true
                }
                None => {
                    epochs.insert(key, worker_epoch);
                    true
                }
            }
        };
        if changed {
            self.cleanup_remote_worker_resources(plugin_id, generation_id);
        }
        Ok(changed)
    }

    fn cleanup_remote_worker_resources(&self, plugin_id: &str, generation_id: u64) {
        self.events.unsubscribe_generation(generation_id);
        let removed_streams: Vec<StreamEntry> = {
            let mut streams = self
                .streams
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut removed = Vec::new();
            let keys: Vec<u64> = streams
                .iter()
                .filter(|(_, entry)| entry.generation_id == generation_id)
                .map(|(id, _)| *id)
                .collect();
            for key in keys {
                if let Some(entry) = streams.remove(&key) {
                    removed.push(entry);
                }
            }
            removed
        };
        drop(removed_streams);
        self.tasks.cancel_owner(plugin_id);
        // Only drop idempotency responses owned by this retired generation;
        // other remote generations (and their worker epochs) keep their cache.
        self.bridge_call_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|(_, cached_generation, _, _), _| *cached_generation != generation_id);
    }

    pub(crate) fn cached_bridge_response(
        &self,
        plugin_id: &str,
        generation_id: u64,
        worker_epoch: u64,
        call_id: u64,
    ) -> Option<Vec<u8>> {
        self.bridge_call_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&(plugin_id.to_string(), generation_id, worker_epoch, call_id))
            .cloned()
    }

    pub(crate) fn cache_bridge_response(
        &self,
        plugin_id: &str,
        generation_id: u64,
        worker_epoch: u64,
        call_id: u64,
        bytes: &[u8],
    ) {
        let mut cache = self
            .bridge_call_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if cache.len() >= 8 {
            if let Some(key) = cache.keys().next().cloned() {
                cache.remove(&key);
            }
        }
        cache.insert(
            (plugin_id.to_string(), generation_id, worker_epoch, call_id),
            bytes.to_vec(),
        );
    }

    /// Validates that a bridge host call originates from a worker-hosted
    /// generation that is either still loading or currently owns the plugin.
    pub(crate) fn validate_bridge_identity(&self, plugin_id: &str, generation_id: u64) -> bool {
        if self
            .pending_remote
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(&(plugin_id.to_string(), generation_id))
        {
            return true;
        }
        let Ok(plugins) = self.plugins.lock() else {
            return false;
        };
        let Some(meta) = plugins.get(plugin_id) else {
            return false;
        };
        meta.current.id == generation_id && meta.current.is_remote()
    }

    /// Returns (effective config, whether it should be written back to the store).
    /// Explicit config is always persisted; inherited config is reused untouched.
    pub(super) fn resolve_config(&self, plugin_id: &str, config: &[u8]) -> (Vec<u8>, bool) {
        if !config.is_empty() {
            return (config.to_vec(), true);
        }
        if let Some(store) = &self.state_store {
            if let Ok(Some(value)) = store.get(&crate::config_key(plugin_id)) {
                return (value, false);
            }
        }
        (b"{}".to_vec(), true)
    }

    pub(super) fn persist_config(&self, plugin_id: &str, config: &[u8]) {
        if let Some(store) = &self.state_store {
            if let Err(error) = store.set(&crate::config_key(plugin_id), config) {
                eprintln!("persist config for {plugin_id} failed: {error}");
            }
        }
    }

    pub(super) fn load_generation_arc(
        self: &Arc<Self>,
        path: impl AsRef<Path>,
        spec: &PluginSpec,
        config: &[u8],
    ) -> Result<Arc<Generation>, CoreError> {
        let path = path.as_ref().to_path_buf();
        let backend = BackendKind::parse(&spec.backend)?;
        if !backend.runtime_supported() {
            return Err(CoreError::NotSupported(format!(
                "backend {} is not available in this host build; capability token policy is defined but execution requires Stage 3 backend runtime",
                backend.as_str()
            )));
        }
        let id = self.next_generation.fetch_add(1, Ordering::AcqRel);
        if let Some(client) = self.bridge_client() {
            match client.resolve_target(&spec.services) {
                Ok(clevis_bridge_protocol::ExecutionTarget::Group(group)) => {
                    let artifact_hash = clevis_trust::artifact_hash_hex(&path)
                        .map_err(|error| CoreError::Load(error.to_string()))?;
                    let remote_spec = clevis_bridge_protocol::RemotePluginSpec {
                        plugin_id: spec.id.clone(),
                        version: spec.version.clone(),
                        library_path: path.to_string_lossy().into_owned(),
                        artifact_hash: artifact_hash.clone(),
                        interface_hash: spec.interface_hash,
                        state_schema: spec.state_schema,
                        concurrency: spec.concurrency.min(u32::MAX as usize) as u32,
                        config: config.to_vec(),
                        services: spec.services.clone(),
                        logical_services: normalized_logical_services(spec),
                        imports: spec.imports.clone(),
                        interfaces: spec.interfaces.clone(),
                        generation_id: id,
                    };
                    self.register_pending_remote(&spec.id, id);
                    let ready = match client.ensure_remote(&group, remote_spec) {
                        Ok(ready) => ready,
                        Err(error) => {
                            self.unregister_pending_remote(&spec.id, id);
                            return Err(bridge_to_core_error(error, &spec.id));
                        }
                    };
                    self.register_remote_epoch(&spec.id, id, ready.worker_epoch);
                    let capabilities = ready.capabilities;
                    let token = self.capability_authority.issue(
                        &spec.id,
                        id,
                        backend,
                        capabilities,
                        DEFAULT_TOKEN_TTL_MS,
                    );
                    return Ok(Arc::new(Generation::new_remote(
                        id,
                        spec,
                        path,
                        artifact_hash,
                        config.to_vec(),
                        backend,
                        capabilities,
                        token,
                        client,
                        group,
                    )));
                }
                Ok(clevis_bridge_protocol::ExecutionTarget::Local) => {}
                Err(error) => {
                    return Err(bridge_to_core_error(error, &spec.id));
                }
            }
        }
        let loaded = NativeLoader::load(&path, spec, self, config, id, &self.library_cache)?;
        let capabilities = loaded.info.capabilities;
        let token = self.capability_authority.issue(
            &spec.id,
            id,
            backend,
            capabilities,
            DEFAULT_TOKEN_TTL_MS,
        );
        Ok(Arc::new(Generation::new(
            id,
            spec,
            path,
            loaded.info.artifact_hash.clone(),
            config.to_vec(),
            loaded.instances,
            loaded.library,
            backend,
            capabilities,
            token,
        )))
    }

    pub fn load_plugin(
        self: &Arc<Self>,
        path: impl AsRef<Path>,
        spec: PluginSpec,
        config: &[u8],
    ) -> Result<(), CoreError> {
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            if plugins.contains_key(&spec.id) {
                return Err(CoreError::Plugin(format!(
                    "plugin {} is already loaded",
                    spec.id
                )));
            }
        }
        let spec = normalize_spec(spec);
        let _pending = PendingImportsGuard::new(self, &spec);
        let (config, config_is_new) = self.resolve_config(&spec.id, config);
        let generation = self.load_generation_arc(&path, &spec, &config)?;
        let _pending_remote = generation.is_remote().then(|| PendingRemoteGuard {
            runtime: self,
            plugin_id: spec.id.clone(),
            generation_id: generation.id,
        });
        let mut cleanup = GenerationCleanupGuard::new(generation.clone());
        generation.health()?;

        let mut snapshot = (*self.current.load_full()).clone();
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
        }
        insert_plugin_routes(
            &mut snapshot,
            &generation,
            &spec.services,
            &spec.logical_services,
        )?;
        // Run state migration only after all routing/conflict validation
        // succeeded, so a rejected candidate cannot migrate durable state.
        if let Some(from_schema) = spec.migrate_from_schema {
            self.migrate_state_for_candidate(from_schema, &spec, &generation)?;
        }
        self.run_initial_hook(&generation, "load", None)?;
        generation.set_state(GenerationState::Accepting);
        self.current.store(Arc::new(snapshot));
        self.plugins.lock().map_err(lock_error)?.insert(
            spec.id.clone(),
            PluginMeta {
                current: generation.clone(),
                services: spec.services.clone(),
                logical_services: spec.logical_services.clone(),
                mount: spec.mount.clone(),
                reloadable: spec.reloadable,
                persist_config: spec.persist_config,
            },
        );
        cleanup.disarm();
        if spec.persist_config && config_is_new {
            self.persist_config(&spec.id, &config);
        }
        Ok(())
    }

    /// Registers a kernel-implemented virtual plugin (handler-backed) in this
    /// runtime. It goes through the same route, mount, import and permission
    /// checks as an artifact plugin, but executes in-process without loading a
    /// native library or touching durable state/config.
    pub(crate) fn load_virtual_plugin(
        self: &Arc<Self>,
        spec: PluginSpec,
        handler: Arc<dyn VirtualPluginHandler>,
    ) -> Result<(), CoreError> {
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            if plugins.contains_key(&spec.id) {
                return Err(CoreError::Plugin(format!(
                    "plugin {} is already loaded",
                    spec.id
                )));
            }
        }
        let spec = normalize_spec(spec);
        let id = self.next_generation.fetch_add(1, Ordering::AcqRel);
        let token = self.capability_authority.issue(
            &spec.id,
            id,
            BackendKind::Native,
            0,
            DEFAULT_TOKEN_TTL_MS,
        );
        let generation = Arc::new(Generation::new_virtual(id, &spec, handler, 0, token));
        generation.health()?;
        let mut snapshot = (*self.current.load_full()).clone();
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
        }
        insert_plugin_routes(
            &mut snapshot,
            &generation,
            &spec.services,
            &spec.logical_services,
        )?;
        generation.set_state(GenerationState::Accepting);
        self.current.store(Arc::new(snapshot));
        self.plugins.lock().map_err(lock_error)?.insert(
            spec.id.clone(),
            PluginMeta {
                current: generation.clone(),
                services: spec.services.clone(),
                logical_services: spec.logical_services.clone(),
                mount: spec.mount.clone(),
                reloadable: spec.reloadable,
                persist_config: spec.persist_config,
            },
        );
        Ok(())
    }

    pub(super) fn ensure_remote_generation(
        &self,
        generation: &Arc<Generation>,
    ) -> Result<(), CoreError> {
        let GenerationExecution::Remote { client, group, .. } = &generation.execution else {
            return Ok(());
        };
        let spec = clevis_bridge_protocol::RemotePluginSpec {
            plugin_id: generation.plugin_id.clone(),
            version: generation.version.clone(),
            library_path: generation.artifact_path.to_string_lossy().into_owned(),
            artifact_hash: generation.artifact_hash.clone(),
            interface_hash: generation.interface_hash,
            state_schema: generation.state_schema,
            concurrency: generation.concurrency.min(u32::MAX as usize) as u32,
            config: generation.config().to_vec(),
            services: generation.services(),
            logical_services: generation.logical_services.clone(),
            imports: generation.imports.clone(),
            interfaces: generation.interfaces(),
            generation_id: generation.id,
        };
        client
            .ensure_remote(group, spec)
            .map(|_| ())
            .map_err(|error| bridge_to_core_error(error, &generation.plugin_id))
    }

    /// Blocks new leases, waits for in-flight calls to drain and invokes the
    /// old generation's `close` hook. Returns whether the hook actually ran.
    fn close_old_for_reload(&self, old_generation: &Arc<Generation>) -> Result<bool, CoreError> {
        self.begin_handoff(old_generation)?;
        if !self.wait_generation_drained(old_generation, self.drain_timeout) {
            old_generation.set_state(GenerationState::Accepting);
            self.end_handoff(old_generation.id);
            return Err(CoreError::Timeout(format!(
                "plugin {} did not drain in-flight calls before reload",
                old_generation.plugin_id
            )));
        }
        match self.run_close_hook(old_generation, "reload", self.drain_timeout) {
            CloseNotification::TimedOut => {
                old_generation.set_state(GenerationState::ResidentRetired);
                self.end_handoff(old_generation.id);
                Err(CoreError::Timeout(format!(
                    "plugin {} close hook timed out during reload",
                    old_generation.plugin_id
                )))
            }
            CloseNotification::Failed(error) => {
                old_generation.reset_close_notified();
                old_generation.set_state(GenerationState::Accepting);
                self.end_handoff(old_generation.id);
                Err(CoreError::Plugin(format!(
                    "plugin {} close hook failed during reload: {error}",
                    old_generation.plugin_id
                )))
            }
            CloseNotification::NotDeclared | CloseNotification::AlreadyNotified => Ok(false),
            CloseNotification::Completed => Ok(true),
        }
    }

    /// Best-effort rollback of a candidate that was never committed. Restores
    /// the old generation (including re-loading a remote worker slot replaced
    /// by the candidate) and asks its standard `initial` hook to reload the
    /// state that `close` persisted before this failed reload.
    fn abort_candidate_reload(
        &self,
        old_generation: &Arc<Generation>,
        candidate: &Arc<Generation>,
        handoff_started: bool,
        old_close_completed: bool,
        remote_worker_replaced: bool,
    ) -> Result<(), CoreError> {
        let _ = candidate.close_all();
        if old_close_completed {
            old_generation.reset_close_notified();
        }
        let mut rollback_errors = Vec::new();
        if remote_worker_replaced {
            if let Err(error) = self.ensure_remote_generation(old_generation) {
                rollback_errors.push(format!("restore remote worker slot: {error}"));
            }
        }
        if rollback_errors.is_empty() && (old_close_completed || remote_worker_replaced) {
            if let Err(error) =
                self.run_initial_hook(old_generation, "rollback", Some(&candidate.version))
            {
                rollback_errors.push(format!("old generation initial: {error}"));
            }
        }
        if !rollback_errors.is_empty() {
            old_generation.set_state(GenerationState::ResidentRetired);
            if handoff_started {
                self.end_handoff(old_generation.id);
            }
            return Err(CoreError::Plugin(format!(
                "rollback failed: {}",
                rollback_errors.join("; ")
            )));
        }
        old_generation.set_state(GenerationState::Accepting);
        if handoff_started {
            self.end_handoff(old_generation.id);
        }
        Ok(())
    }

    pub fn reload_plugin(
        self: &Arc<Self>,
        request: ReloadRequest,
    ) -> Result<ReloadReport, CoreError> {
        if request.services.is_empty() {
            return Err(CoreError::Plugin(
                "reload requires at least one service".into(),
            ));
        }
        let (old_generation, old_services, old_schema, reloadable, persist_config) = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            let meta = plugins
                .get(&request.plugin_id)
                .ok_or_else(|| CoreError::NotFound(request.plugin_id.clone()))?;
            if !meta.reloadable {
                return Err(CoreError::Plugin(format!(
                    "plugin {} is not reloadable",
                    request.plugin_id
                )));
            }
            (
                meta.current.clone(),
                meta.services.clone(),
                meta.current.state_schema,
                meta.reloadable,
                meta.persist_config,
            )
        };
        let _ = old_services;

        let mut spec = PluginSpec {
            id: request.plugin_id.clone(),
            version: if request.version.is_empty() {
                old_generation.version.clone()
            } else {
                request.version.clone()
            },
            services: request.services.clone(),
            logical_services: if request.logical_services.is_empty() {
                request.services.clone()
            } else {
                request.logical_services.clone()
            },
            imports: request
                .imports
                .clone()
                .unwrap_or_else(|| old_generation.imports.clone()),
            interfaces: if request.interfaces.is_empty() {
                old_generation.interfaces()
            } else {
                request.interfaces.clone()
            },
            declared_mount: request.declared_mount.clone(),
            mount: request.mount.clone(),
            interface_hash: request.interface_hash,
            state_schema: if request.state_schema == 0 {
                old_generation.state_schema
            } else {
                request.state_schema
            },
            priority: request.priority,
            concurrency: if request.concurrency == 0 {
                1
            } else {
                request.concurrency
            },
            system: request.system,
            layer: old_generation.layer,
            backend: if request.backend.is_empty() {
                old_generation.backend.as_str().to_string()
            } else {
                request.backend.clone()
            },
            reloadable,
            persist_config,
            migrate_from_schema: None,
        };
        // Preserve the old declared/effective mount when the caller omitted it.
        if spec.declared_mount.is_none() {
            spec.declared_mount = old_generation.declared_mount.clone();
        }
        if spec.mount.is_none() {
            spec.mount = old_generation.mount();
        }
        if spec.system == false && old_generation.system {
            spec.system = true;
        }
        let mut spec = normalize_spec(spec);
        if spec.state_schema != old_schema {
            spec.migrate_from_schema = Some(old_schema);
        }
        let _pending = PendingImportsGuard::new(self, &spec);

        let config_explicit = !request.config.is_empty();
        let config = if config_explicit {
            request.config.clone()
        } else {
            old_generation.config().to_vec()
        };

        let old_is_remote = old_generation.is_remote();
        let mut handoff_started = false;
        let mut old_close_completed = false;
        if old_is_remote {
            // A worker keeps one slot per plugin, and loading the candidate
            // replaces it. Close the old remote generation before that slot is
            // overwritten so its in-memory state can be persisted first.
            {
                let plugins = self.plugins.lock().map_err(lock_error)?;
                let snapshot = (*self.current.load_full()).clone();
                validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
            }
            old_close_completed = self.close_old_for_reload(&old_generation)?;
            handoff_started = true;
        }

        let candidate = match self.load_generation_arc(&request.library_path, &spec, &config) {
            Ok(candidate) => candidate,
            Err(error) => {
                if handoff_started {
                    if old_close_completed {
                        old_generation.reset_close_notified();
                        if let Err(rollback_error) =
                            self.run_initial_hook(&old_generation, "rollback", Some(&spec.version))
                        {
                            old_generation.set_state(GenerationState::ResidentRetired);
                            self.end_handoff(old_generation.id);
                            return Err(CoreError::Plugin(format!(
                                "reload {} failed: {error}; rollback failed: old generation initial: {rollback_error}",
                                old_generation.plugin_id
                            )));
                        }
                    }
                    old_generation.set_state(GenerationState::Accepting);
                    self.end_handoff(old_generation.id);
                }
                return Err(error);
            }
        };
        let _pending_remote = candidate.is_remote().then(|| PendingRemoteGuard {
            runtime: self,
            plugin_id: spec.id.clone(),
            generation_id: candidate.id,
        });
        let remote_worker_replaced = old_is_remote && candidate.is_remote();

        if let Err(error) = candidate.health() {
            if let Err(rollback_error) = self.abort_candidate_reload(
                &old_generation,
                &candidate,
                handoff_started,
                old_close_completed,
                remote_worker_replaced,
            ) {
                return Err(CoreError::Plugin(format!(
                    "reload {} failed: {error}; rollback failed: {rollback_error}",
                    old_generation.plugin_id
                )));
            }
            return Err(error);
        }
        let mut snapshot = (*self.current.load_full()).clone();
        remove_plugin_routes(&mut snapshot, &spec.id);
        if let Err(error) = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)
        } {
            if let Err(rollback_error) = self.abort_candidate_reload(
                &old_generation,
                &candidate,
                handoff_started,
                old_close_completed,
                remote_worker_replaced,
            ) {
                return Err(CoreError::Plugin(format!(
                    "reload {} failed: {error}; rollback failed: {rollback_error}",
                    old_generation.plugin_id
                )));
            }
            return Err(error);
        }
        if let Err(error) = insert_plugin_routes(
            &mut snapshot,
            &candidate,
            &spec.services,
            &spec.logical_services,
        ) {
            if let Err(rollback_error) = self.abort_candidate_reload(
                &old_generation,
                &candidate,
                handoff_started,
                old_close_completed,
                remote_worker_replaced,
            ) {
                return Err(CoreError::Plugin(format!(
                    "reload {} failed: {error}; rollback failed: {rollback_error}",
                    old_generation.plugin_id
                )));
            }
            return Err(error);
        }

        if !old_is_remote {
            old_close_completed = match self.close_old_for_reload(&old_generation) {
                Ok(completed) => completed,
                Err(error) => {
                    let _ = candidate.close_all();
                    return Err(error);
                }
            };
            handoff_started = true;
        }

        // Migrate durable state only after old close succeeded and route
        // construction for the candidate succeeded. On failure restore the
        // old generation so the failed update remains a no-op.
        if let Some(from_schema) = spec.migrate_from_schema {
            if let Err(error) = self.migrate_state_for_candidate(from_schema, &spec, &candidate) {
                if let Err(rollback_error) = self.abort_candidate_reload(
                    &old_generation,
                    &candidate,
                    handoff_started,
                    old_close_completed,
                    remote_worker_replaced,
                ) {
                    return Err(CoreError::Plugin(format!(
                        "reload {} failed: {error}; rollback failed: {rollback_error}",
                        old_generation.plugin_id
                    )));
                }
                return Err(error);
            }
        }
        if let Err(error) =
            self.run_initial_hook(&candidate, "reload", Some(&old_generation.version))
        {
            if let Err(rollback_error) = self.abort_candidate_reload(
                &old_generation,
                &candidate,
                handoff_started,
                old_close_completed,
                remote_worker_replaced,
            ) {
                return Err(CoreError::Plugin(format!(
                    "reload {} failed: {error}; rollback failed: {rollback_error}",
                    old_generation.plugin_id
                )));
            }
            return Err(error);
        }
        candidate.set_state(GenerationState::Accepting);
        self.current.store(Arc::new(snapshot));
        self.plugins.lock().map_err(lock_error)?.insert(
            spec.id.clone(),
            PluginMeta {
                current: candidate.clone(),
                services: spec.services.clone(),
                logical_services: spec.logical_services.clone(),
                mount: spec.mount.clone(),
                reloadable: spec.reloadable,
                persist_config: spec.persist_config,
            },
        );

        old_generation.set_state(GenerationState::Draining);
        self.retired
            .lock()
            .map_err(lock_error)?
            .push(old_generation.clone());
        self.end_handoff(old_generation.id);
        self.spawn_reaper(old_generation.clone(), self.retire_delay, "reload");
        if spec.persist_config && config_explicit {
            self.persist_config(&spec.id, &config);
        }

        Ok(ReloadReport {
            plugin_id: spec.id.clone(),
            old_generation: old_generation.id,
            new_generation: candidate.id,
            status: "committed".into(),
            services: spec.services.clone(),
            version: spec.version.clone(),
        })
    }

    pub fn remount_plugin(
        &self,
        plugin_id: &str,
        new_mount: Option<String>,
        new_services: Vec<String>,
    ) -> Result<(), CoreError> {
        let (generation, logical_services, declared_mount, reloadable, persist_config) = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            let meta = plugins
                .get(plugin_id)
                .ok_or_else(|| CoreError::NotFound(plugin_id.into()))?;
            (
                meta.current.clone(),
                meta.logical_services.clone(),
                generation_declared_mount(&meta.current),
                meta.reloadable,
                meta.persist_config,
            )
        };
        if new_services.len() != logical_services.len() {
            return Err(CoreError::Plugin(format!(
                "remount service count mismatch for {plugin_id}: {} vs {}",
                new_services.len(),
                logical_services.len()
            )));
        }
        let spec = normalize_spec(PluginSpec {
            id: plugin_id.into(),
            version: generation.version.clone(),
            services: new_services.clone(),
            logical_services,
            imports: generation.imports.clone(),
            interfaces: generation.interfaces(),
            declared_mount,
            mount: new_mount.clone(),
            interface_hash: generation.interface_hash,
            state_schema: generation.state_schema,
            priority: generation.priority,
            concurrency: 1,
            system: generation.system,
            layer: generation.layer,
            backend: generation.backend.as_str().to_string(),
            reloadable,
            persist_config,
            migrate_from_schema: None,
        });
        let mut snapshot = (*self.current.load_full()).clone();
        remove_plugin_routes(&mut snapshot, plugin_id);
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
        }
        insert_plugin_routes(
            &mut snapshot,
            &generation,
            &spec.services,
            &spec.logical_services,
        )?;
        *generation
            .services
            .write()
            .map_err(|_| CoreError::Poisoned("generation services lock poisoned".into()))? =
            spec.services.clone();
        *generation
            .mount
            .write()
            .map_err(|_| CoreError::Poisoned("generation mount lock poisoned".into()))? =
            spec.mount.clone();
        generation.set_interfaces(spec.interfaces.clone())?;
        self.current.store(Arc::new(snapshot));
        if let Some(meta) = self.plugins.lock().map_err(lock_error)?.get_mut(plugin_id) {
            meta.services = spec.services;
            meta.mount = spec.mount;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_epoch_cleans_worker_resources_and_rejects_stale_epoch() {
        let runtime = Runtime::with_policy(
            PermissionStore::default(),
            Duration::from_millis(10),
            Duration::from_millis(50),
        );
        runtime.register_remote_epoch("remote", 7, 1);
        let stream_id = 99u64;
        runtime.streams.lock().unwrap().insert(
            stream_id,
            StreamEntry {
                caller_id: "remote".into(),
                generation_id: 7,
                service: "/demo".into(),
                method: "stream".into(),
                chunks: VecDeque::new(),
                _lease: None,
                cancelled: false,
            },
        );
        let subscription = runtime
            .events
            .subscribe("remote", Some(7), "/demo/events")
            .expect("subscribe event");
        let (task, _cancel) = runtime.tasks.allocate("remote", "/demo", "slow");
        assert!(runtime.advance_remote_epoch("remote", 7, 2).unwrap());
        assert!(!runtime.streams.lock().unwrap().contains_key(&stream_id));
        assert!(runtime.events.owner_of(subscription).is_none());
        assert_eq!(
            runtime.tasks.state(task),
            Some(crate::tasks::TaskState::Cancelled)
        );
        assert!(!runtime.advance_remote_epoch("remote", 7, 2).unwrap());
        assert!(matches!(
            runtime.advance_remote_epoch("remote", 7, 1),
            Err(CoreError::GenerationRetired(_))
        ));
    }

    #[test]
    fn rollback_pin_prevents_reaper_from_retiring_generation() {
        let runtime = Arc::new(Runtime::with_policy(
            PermissionStore::default(),
            Duration::from_millis(10),
            Duration::from_millis(200),
        ));
        let generation = Arc::new(Generation::test_stub(
            11,
            "demo",
            vec!["/demo".into()],
            vec!["/demo".into()],
            Vec::new(),
        ));
        generation.set_state(GenerationState::Draining);
        assert!(generation.pin_rollback());
        runtime.spawn_reaper(generation.clone(), Duration::from_millis(5), "reload");
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(generation.state(), GenerationState::Draining);

        generation.unpin_rollback();
        runtime.spawn_reaper(generation.clone(), Duration::ZERO, "rollback");
        for _ in 0..100 {
            if generation.state() == GenerationState::Unloaded {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(generation.state(), GenerationState::Unloaded);
    }

    #[test]
    fn handoff_blocks_new_leases_until_reload_finishes() {
        let runtime = Arc::new(Runtime::with_policy(
            PermissionStore::default(),
            Duration::from_millis(10),
            Duration::from_millis(50),
        ));
        let generation = Arc::new(Generation::test_stub(
            1,
            "demo",
            vec!["/demo".into()],
            vec!["/demo".into()],
            Vec::new(),
        ));
        let mut snapshot = RegistrySnapshot::default();
        snapshot.routes.insert(
            "/demo".into(),
            vec![RouteTarget {
                generation: generation.clone(),
                logical_path: "/demo".into(),
            }],
        );
        runtime.current.store(Arc::new(snapshot));
        runtime.begin_handoff(&generation).unwrap();
        assert!(matches!(
            runtime.acquire_for_caller("/demo", Some("demo")),
            Err(CoreError::Policy(_))
        ));

        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = runtime.clone();
        std::thread::spawn(move || {
            let lease = waiter.acquire("/demo");
            let _ = tx.send(lease.map(|lease| lease.generation.id));
        });
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(50)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        assert_eq!(generation.active_calls(), 0);

        runtime.end_handoff(generation.id);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap().unwrap(),
            generation.id
        );
        assert_eq!(generation.active_calls(), 0);
    }
}
