use super::routing::*;
use super::*;

struct RollbackPinGuard<'a> {
    runtime: &'a Arc<Runtime>,
    generation: Arc<Generation>,
    armed: bool,
}

impl<'a> RollbackPinGuard<'a> {
    fn new(runtime: &'a Arc<Runtime>, generation: Arc<Generation>) -> Self {
        Self {
            runtime,
            generation,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RollbackPinGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.generation.unpin_rollback();
            self.runtime.spawn_reaper(
                self.generation.clone(),
                self.runtime.retire_delay,
                "rollback",
            );
        }
    }
}

impl Runtime {
    pub fn rollback_plugin(self: &Arc<Self>, plugin_id: &str) -> Result<(), CoreError> {
        let (previous, current_generation, reloadable, persist_config) = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            let meta = plugins
                .get(plugin_id)
                .ok_or_else(|| CoreError::NotFound(plugin_id.into()))?;
            let retired = self.retired.lock().map_err(lock_error)?;
            let previous = retired
                .iter()
                .rev()
                .find(|generation| {
                    generation.plugin_id == plugin_id
                        && matches!(
                            generation.state(),
                            GenerationState::Draining | GenerationState::Retired
                        )
                })
                .cloned()
                .ok_or_else(|| CoreError::Plugin("no rollback generation available".into()))?;
            (
                previous,
                meta.current.clone(),
                meta.reloadable,
                meta.persist_config,
            )
        };
        if current_generation.id == previous.id {
            return Ok(());
        }
        if previous.system || current_generation.system {
            return Err(CoreError::Policy(
                "system plugin trust class cannot be rolled back".into(),
            ));
        }

        let previous_services = previous.services();
        let previous_logical = previous.logical_services.clone();
        let previous_mount = previous.mount();
        let spec = PluginSpec {
            id: plugin_id.into(),
            version: previous.version.clone(),
            services: previous_services.clone(),
            logical_services: previous_logical.clone(),
            imports: previous.imports.clone(),
            interfaces: previous.interfaces(),
            declared_mount: previous.declared_mount.clone(),
            mount: previous_mount.clone(),
            interface_hash: previous.interface_hash,
            state_schema: previous.state_schema,
            priority: previous.priority,
            concurrency: previous.concurrency,
            system: previous.system,
            layer: previous.layer,
            backend: previous.backend.as_str().to_string(),
            reloadable,
            persist_config,
            migrate_from_schema: None,
        };
        let mut snapshot = (*self.current.load_full()).clone();
        remove_plugin_routes(&mut snapshot, plugin_id);
        {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            validate_spec_against_plugins(&spec, &plugins, &snapshot)?;
        }
        insert_plugin_routes(
            &mut snapshot,
            &previous,
            &previous_services,
            &previous_logical,
        )?;

        // Pin the previous generation so its earlier reload reaper cannot
        // close/unload it while rollback drains current, runs close and
        // restores the previous generation's state.
        {
            let _gate = self.reaper_gate.lock().map_err(lock_error)?;
            if previous.is_rollback_pinned()
                || !matches!(
                    previous.state(),
                    GenerationState::Draining | GenerationState::Retired
                )
                || !previous.pin_rollback()
            {
                return Err(CoreError::Plugin(
                    "rollback generation is no longer available".into(),
                ));
            }
        }
        let mut pin_guard = RollbackPinGuard::new(self, previous.clone());

        // Rollback is a synchronized handoff on the current generation: block
        // new leases, drain in-flight calls and persist its state via `close`
        // before restoring the previous generation (including its remote
        // worker slot and `initial` restore).
        self.begin_handoff(&current_generation)?;
        if !self.wait_generation_drained(&current_generation, self.drain_timeout) {
            current_generation.set_state(GenerationState::Accepting);
            self.end_handoff(current_generation.id);
            return Err(CoreError::Timeout(format!(
                "plugin {plugin_id} did not drain in-flight calls before rollback"
            )));
        }
        let current_close_completed =
            match self.run_close_hook(&current_generation, "rollback", self.drain_timeout) {
                CloseNotification::TimedOut => {
                    current_generation.set_state(GenerationState::ResidentRetired);
                    self.end_handoff(current_generation.id);
                    return Err(CoreError::Timeout(format!(
                        "plugin {plugin_id} close hook timed out during rollback"
                    )));
                }
                CloseNotification::Failed(error) => {
                    current_generation.reset_close_notified();
                    current_generation.set_state(GenerationState::Accepting);
                    self.end_handoff(current_generation.id);
                    return Err(CoreError::Plugin(format!(
                        "plugin {plugin_id} close hook failed during rollback: {error}"
                    )));
                }
                CloseNotification::NotDeclared | CloseNotification::AlreadyNotified => false,
                CloseNotification::Completed => true,
            };

        let previous_was_closed = previous.close_notified.load(Ordering::Acquire);
        // A remote current reload replaced any remote previous worker slot; a
        // local current leaves the remote previous slot intact (ensure_remote
        // skips the Load when the slot/desired spec already matches).
        let previous_slot_replaced = previous.is_remote() && current_generation.is_remote();
        let restore_previous = previous_was_closed || previous_slot_replaced;
        let mut current_worker_replaced = false;
        if previous.is_remote() {
            if let Err(error) = self.ensure_remote_generation(&previous) {
                return Err(self.failed_rollback_error(
                    error,
                    &current_generation,
                    &previous,
                    current_close_completed,
                    false,
                ));
            }
            current_worker_replaced = previous_slot_replaced;
        }
        if restore_previous {
            if let Err(error) =
                self.run_initial_hook(&previous, "rollback", Some(&current_generation.version))
            {
                return Err(self.failed_rollback_error(
                    error,
                    &current_generation,
                    &previous,
                    current_close_completed,
                    current_worker_replaced,
                ));
            }
        }

        previous.reset_close_notified();
        previous.set_state(GenerationState::Accepting);
        previous.unpin_rollback();
        pin_guard.disarm();
        self.current.store(Arc::new(snapshot));
        self.retired
            .lock()
            .map_err(lock_error)?
            .retain(|generation| generation.id != previous.id);
        current_generation.set_state(GenerationState::Draining);
        self.plugins.lock().map_err(lock_error)?.insert(
            plugin_id.into(),
            PluginMeta {
                current: previous.clone(),
                services: previous_services,
                logical_services: previous_logical,
                mount: previous_mount,
                reloadable,
                persist_config,
            },
        );
        self.retired
            .lock()
            .map_err(lock_error)?
            .push(current_generation.clone());
        self.end_handoff(current_generation.id);
        self.spawn_reaper(current_generation, self.retire_delay, "rollback");
        if persist_config {
            self.persist_config(plugin_id, previous.config());
        }
        Ok(())
    }

    /// Combines a previous-generation restore failure with best-effort
    /// recovery of the current generation. If current recovery fails too, the
    /// current generation is left `ResidentRetired` (fail-closed).
    fn failed_rollback_error(
        &self,
        error: CoreError,
        current_generation: &Arc<Generation>,
        previous: &Arc<Generation>,
        current_close_completed: bool,
        current_worker_replaced: bool,
    ) -> CoreError {
        let mut errors = vec![format!("restore previous generation: {error}")];
        if current_worker_replaced {
            if let Err(error) = self.ensure_remote_generation(current_generation) {
                errors.push(format!("restore current remote worker slot: {error}"));
            }
        }
        if current_close_completed {
            current_generation.reset_close_notified();
        }
        if errors.len() == 1 && (current_close_completed || current_worker_replaced) {
            if let Err(error) =
                self.run_initial_hook(current_generation, "rollback", Some(&previous.version))
            {
                errors.push(format!("current generation initial recovery: {error}"));
            }
        }
        if errors.len() == 1 {
            current_generation.set_state(GenerationState::Accepting);
            self.end_handoff(current_generation.id);
            CoreError::Plugin(format!(
                "plugin {} rollback failed: {}",
                current_generation.plugin_id, errors[0]
            ))
        } else {
            current_generation.set_state(GenerationState::ResidentRetired);
            self.end_handoff(current_generation.id);
            CoreError::Plugin(format!(
                "plugin {} rollback failed: {}",
                current_generation.plugin_id,
                errors.join("; ")
            ))
        }
    }

    pub fn unload_plugin(
        self: &Arc<Self>,
        plugin_id: &str,
        force: bool,
    ) -> Result<UnloadReport, CoreError> {
        let (generation, timeout) = {
            let mut plugins = self.plugins.lock().map_err(lock_error)?;
            let meta = plugins
                .get(plugin_id)
                .cloned()
                .ok_or_else(|| CoreError::NotFound(plugin_id.into()))?;
            let timeout = if force {
                Duration::ZERO
            } else {
                self.drain_timeout
            };
            // Register the draining generation before the plugin record
            // disappears, so calls from its threads keep their manifest imports.
            self.retired
                .lock()
                .map_err(lock_error)?
                .push(meta.current.clone());
            plugins.remove(plugin_id);
            (meta.current, timeout)
        };
        let mut snapshot = (*self.current.load_full()).clone();
        remove_plugin_routes(&mut snapshot, plugin_id);
        self.current.store(Arc::new(snapshot));
        generation.set_state(GenerationState::Draining);

        let start = Instant::now();
        while generation.active_calls() > 0 {
            if generation.state() != GenerationState::Draining {
                break;
            }
            if start.elapsed() >= timeout {
                generation.set_state(GenerationState::ResidentRetired);
                self.events.unsubscribe_generation(generation.id);
                self.regions.release_generation(generation.id);
                let remaining = self
                    .retired
                    .lock()
                    .map_err(lock_error)?
                    .iter()
                    .filter(|item| item.plugin_id == plugin_id)
                    .count();
                return Ok(UnloadReport {
                    plugin_id: plugin_id.into(),
                    generation: Some(generation.id),
                    status: "resident_retired".into(),
                    active_calls: generation.active_calls(),
                    remaining_generations: remaining,
                });
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let status = match self.finish_generation(&generation, "unload", !force) {
            Ok(status) => status.to_string(),
            Err(error) => {
                eprintln!("unload {plugin_id}: {error}");
                "resident_retired".to_string()
            }
        };
        let remaining = self
            .retired
            .lock()
            .map_err(lock_error)?
            .iter()
            .filter(|item| item.plugin_id == plugin_id)
            .count();
        Ok(UnloadReport {
            plugin_id: plugin_id.into(),
            generation: Some(generation.id),
            status,
            active_calls: generation.active_calls(),
            remaining_generations: remaining,
        })
    }

    pub(super) fn finish_generation(
        &self,
        generation: &Arc<Generation>,
        reason: &str,
        notify_close: bool,
    ) -> Result<&'static str, CoreError> {
        self.events.unsubscribe_generation(generation.id);
        self.regions.release_generation(generation.id);
        if notify_close {
            match self.run_close_hook(generation, reason, self.drain_timeout) {
                CloseNotification::TimedOut => {
                    eprintln!(
                        "plugin {} close hook timed out after {:?}; leaving generation resident",
                        generation.plugin_id, self.drain_timeout
                    );
                    generation.set_state(GenerationState::ResidentRetired);
                    return Ok("resident_retired");
                }
                CloseNotification::Failed(error) => {
                    eprintln!("plugin {} close hook failed: {error}", generation.plugin_id);
                }
                CloseNotification::NotDeclared
                | CloseNotification::Completed
                | CloseNotification::AlreadyNotified => {}
            }
        }
        generation.set_state(GenerationState::Retired);
        match generation.close_all() {
            Ok(()) => {
                generation.set_state(GenerationState::Unloaded);
                Ok("unloaded")
            }
            Err(error) => {
                generation.set_state(GenerationState::ResidentRetired);
                Err(error)
            }
        }
    }

    pub(super) fn spawn_reaper(
        self: &Arc<Self>,
        generation: Arc<Generation>,
        delay: Duration,
        reason: &'static str,
    ) {
        // Hold only a weak reference so a sleeping rollback window never keeps
        // the whole runtime (and its system plugins/DB handles) alive.
        let runtime = Arc::downgrade(self);
        let drain_timeout = self.drain_timeout;
        std::thread::spawn(move || {
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            if let Some(runtime) = runtime.upgrade() {
                let _gate = runtime
                    .reaper_gate
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if generation.state() != GenerationState::Draining
                    || generation.is_rollback_pinned()
                {
                    return;
                }
            }
            let start = Instant::now();
            while generation.active_calls() > 0 {
                if generation.state() != GenerationState::Draining
                    || generation.is_rollback_pinned()
                {
                    return;
                }
                if start.elapsed() >= drain_timeout {
                    if let Some(runtime) = runtime.upgrade() {
                        runtime.events.unsubscribe_generation(generation.id);
                        runtime.regions.release_generation(generation.id);
                    }
                    generation.set_state(GenerationState::ResidentRetired);
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if let Some(runtime) = runtime.upgrade() {
                // Hold the gate across the state check and finish so rollback
                // either pins first (reaper skips) or completes its claim
                // first (rollback sees the generation as no longer available).
                let _gate = runtime
                    .reaper_gate
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if generation.state() != GenerationState::Draining
                    || generation.is_rollback_pinned()
                {
                    return;
                }
                match runtime.finish_generation(&generation, reason, true) {
                    Ok(status) => {
                        if status == "resident_retired" {
                            eprintln!(
                                "reaper: plugin {} left resident after close timeout",
                                generation.plugin_id
                            );
                        }
                    }
                    Err(error) => {
                        eprintln!("reaper: failed to close {}: {error}", generation.plugin_id);
                    }
                }
            } else if generation.state() == GenerationState::Draining
                && !generation.is_rollback_pinned()
            {
                generation.set_state(GenerationState::Retired);
                match generation.close_all() {
                    Ok(()) => generation.set_state(GenerationState::Unloaded),
                    Err(_) => generation.set_state(GenerationState::ResidentRetired),
                }
            }
        });
    }
}
