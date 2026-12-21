use super::routing::*;
use super::*;

impl Runtime {
    pub(super) fn migrate_state_for_candidate(
        &self,
        from_schema: u32,
        spec: &PluginSpec,
        candidate: &Arc<Generation>,
    ) -> Result<(), CoreError> {
        if from_schema == spec.state_schema || from_schema == 0 {
            return Ok(());
        }
        if spec.state_schema < from_schema {
            return Err(CoreError::StateMigration(format!(
                "state schema downgrade {} -> {} for {} is not supported",
                from_schema, spec.state_schema, spec.id
            )));
        }
        let Some(store) = &self.state_store else {
            return Err(CoreError::StateMigration(
                "state store is required for schema migration".into(),
            ));
        };
        let prefix = state_prefix(&spec.id);
        let keys = store.list_prefix(&prefix).map_err(CoreError::Plugin)?;
        let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for key in &keys {
            let value = store
                .get(key)
                .map_err(CoreError::Plugin)?
                .unwrap_or_default();
            let local = key
                .strip_prefix(prefix.as_slice())
                .unwrap_or(key.as_slice())
                .to_vec();
            entries.push((local, value));
        }
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        if entries.is_empty() {
            return Ok(());
        }
        let input = bincode::serialize(&entries)?;
        let output = candidate.migrate_state(from_schema, spec.state_schema, &input)?;
        let migrated: Vec<(Vec<u8>, Vec<u8>)> = bincode::deserialize(&output)?;
        let mut seen = HashSet::new();
        for (key, _) in &migrated {
            if key.is_empty() || !seen.insert(key.clone()) {
                return Err(CoreError::StateMigration(
                    "migration produced an empty or duplicate key".into(),
                ));
            }
        }
        let old_snapshot: Vec<(Vec<u8>, Vec<u8>)> = keys
            .iter()
            .filter_map(|key| {
                store
                    .get(key)
                    .ok()
                    .flatten()
                    .map(|value| (key.clone(), value))
            })
            .collect();
        let outcome = (|| -> Result<(), CoreError> {
            for key in &keys {
                store.delete(key).map_err(CoreError::Plugin)?;
            }
            for (local, value) in &migrated {
                let full = state_full_key(&spec.id, local);
                store.set(&full, value).map_err(CoreError::Plugin)?;
            }
            Ok(())
        })();
        if let Err(error) = outcome {
            for key in &keys {
                let _ = store.delete(key);
            }
            for (local, _) in &migrated {
                let _ = store.delete(&state_full_key(&spec.id, local));
            }
            for (key, value) in &old_snapshot {
                let _ = store.set(key, value);
            }
            return Err(CoreError::StateMigration(format!(
                "apply migrated state: {error}"
            )));
        }
        Ok(())
    }
}
