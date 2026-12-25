use super::routing::*;
use super::*;

impl Runtime {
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
        generation.set_state(GenerationState::Accepting);
        self.current.store(Arc::new(snapshot));
        self.plugins.lock().map_err(lock_error)?.insert(
            spec.id.clone(),
            PluginMeta {
                current: generation,
                services: spec.services.clone(),
                logical_services: spec.logical_services.clone(),
                mount: spec.mount.clone(),
                reloadable: spec.reloadable,
                persist_config: spec.persist_config,
            },
        );
        if spec.persist_config && config_is_new {
            self.persist_config(&spec.id, &config);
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
        let candidate = self.load_generation_arc(&request.library_path, &spec, &config)?;
        candidate.health()?;

        let mut snapshot = (*self.current.load_full()).clone();
        remove_plugin_routes(&mut snapshot, &spec.id);
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
        }
        insert_plugin_routes(
            &mut snapshot,
            &candidate,
            &spec.services,
            &spec.logical_services,
        )?;
        // Migrate durable state only after validation and route construction
        // for the candidate succeeded; the old generation remains untouched
        // on any migration failure.
        if let Some(from_schema) = spec.migrate_from_schema {
            self.migrate_state_for_candidate(from_schema, &spec, &candidate)?;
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
