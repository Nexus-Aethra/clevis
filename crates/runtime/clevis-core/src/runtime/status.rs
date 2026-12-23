use super::routing::*;
use super::*;

impl Runtime {
    /// Returns the capability token bound to the active generation of a plugin.
    pub fn services(&self) -> Vec<String> {
        let snapshot = self.current.load();
        let mut services: Vec<String> = snapshot
            .routes
            .iter()
            .filter(|(_, targets)| {
                targets
                    .iter()
                    .any(|target| target.generation.state() == GenerationState::Accepting)
            })
            .map(|(path, _)| path.clone())
            .collect();
        services.sort();
        services
    }

    pub fn active_interfaces(&self) -> Vec<InterfaceCatalogEntry> {
        let snapshot = self.current.load();
        active_interface_entries(&snapshot)
    }

    pub fn status(&self) -> Result<RuntimeStatus, CoreError> {
        let current: Vec<Arc<Generation>> = {
            let plugins = self.plugins.lock().map_err(lock_error)?;
            let mut values: Vec<_> = plugins.values().map(|meta| meta.current.clone()).collect();
            values.sort_by_key(|generation| generation.id);
            values
        };
        let retired = self.retired.lock().map_err(lock_error)?.clone();
        let streams = {
            let streams = self.streams.lock().map_err(lock_error)?;
            let mut infos: Vec<StreamInfo> = streams
                .iter()
                .map(|(id, entry)| StreamInfo {
                    id: *id,
                    caller_id: entry.caller_id.clone(),
                    service: entry.service.clone(),
                    method: entry.method.clone(),
                    remaining_chunks: entry.chunks.len(),
                })
                .collect();
            infos.sort_by_key(|info| info.id);
            infos
        };
        Ok(RuntimeStatus {
            current: generation_infos(current),
            retired: generation_infos(retired),
            tasks: self.tasks.infos(),
            streams,
        })
    }

    pub fn capability_token(&self, plugin_id: &str) -> Option<CapabilityToken> {
        let plugins = self.plugins.lock().ok()?;
        plugins
            .get(plugin_id)
            .map(|meta| meta.current.capability_token.clone())
    }

    /// Verifies a capability token against the active generation binding and MAC.
    pub fn verify_capability_token(
        &self,
        plugin_id: &str,
        token: &CapabilityToken,
    ) -> Result<(), CoreError> {
        let plugins = self.plugins.lock().map_err(lock_error)?;
        let meta = plugins
            .get(plugin_id)
            .ok_or_else(|| CoreError::NotFound(plugin_id.into()))?;
        self.capability_authority
            .verify(token, plugin_id, meta.current.id, meta.current.backend)
    }

    pub fn event_stats(&self) -> EventBusStats {
        self.events.stats()
    }

    pub fn region_stats(&self) -> RegionStats {
        self.regions.stats()
    }
}
