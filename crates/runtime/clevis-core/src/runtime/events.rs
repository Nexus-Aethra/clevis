use super::*;

impl Runtime {
    pub fn publish_event(
        &self,
        caller_id: &str,
        topic: &str,
        payload: &[u8],
    ) -> Result<usize, CoreError> {
        let Some(topic) = normalize_path(topic) else {
            return Err(CoreError::Policy(format!("invalid event topic: {topic}")));
        };
        if !self.event_allowed(caller_id, &topic) {
            return Err(CoreError::Policy(format!(
                "event publish denied: {caller_id} -> {topic}"
            )));
        }
        Ok(self.events.publish(&topic, payload))
    }

    pub fn subscribe_event(
        &self,
        caller_id: &str,
        generation_id: Option<u64>,
        topic: &str,
    ) -> Result<u64, CoreError> {
        let Some(topic) = normalize_path(topic) else {
            return Err(CoreError::Policy(format!(
                "invalid subscription topic: {topic}"
            )));
        };
        if !self.event_allowed(caller_id, &topic) {
            return Err(CoreError::Policy(format!(
                "event subscribe denied: {caller_id} -> {topic}"
            )));
        }
        self.events
            .subscribe(caller_id, generation_id, &topic)
            .ok_or_else(|| CoreError::Policy(format!("invalid subscription topic: {topic}")))
    }

    pub fn peek_event(
        &self,
        caller_id: &str,
        subscription_id: u64,
        timeout: Duration,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        match self.events.owner_of(subscription_id) {
            Some((owner, _)) if owner == caller_id => {}
            Some(_) => {
                return Err(CoreError::PermissionDenied {
                    caller: caller_id.into(),
                    service: format!("subscription {subscription_id}"),
                })
            }
            None => {
                return Err(CoreError::NotFound(format!(
                    "subscription {subscription_id}"
                )))
            }
        }
        Ok(self.events.peek(subscription_id, timeout))
    }

    pub fn advance_event(&self, caller_id: &str, subscription_id: u64) -> Result<(), CoreError> {
        match self.events.owner_of(subscription_id) {
            Some((owner, _)) if owner == caller_id => {}
            _ => {
                return Err(CoreError::PermissionDenied {
                    caller: caller_id.into(),
                    service: format!("subscription {subscription_id}"),
                })
            }
        }
        let _ = self.events.pop(subscription_id);
        Ok(())
    }

    pub fn unsubscribe_event(
        &self,
        caller_id: &str,
        subscription_id: u64,
    ) -> Result<bool, CoreError> {
        match self.events.owner_of(subscription_id) {
            Some((owner, _)) if owner == caller_id => Ok(self.events.unsubscribe(subscription_id)),
            Some(_) => Ok(false),
            None => Ok(false),
        }
    }

    pub(super) fn event_allowed(&self, caller_id: &str, topic: &str) -> bool {
        if matches!(caller_id, "host" | "cli" | "cli-control") {
            return true;
        }
        self.allows(caller_id, topic) && self.authorize_interface(caller_id, topic).is_ok()
    }

    pub fn create_region(
        &self,
        caller_id: &str,
        generation_id: u64,
        size: usize,
    ) -> Result<u64, CoreError> {
        self.regions.create(caller_id, generation_id, size)
    }

    pub fn map_region(
        &self,
        region_id: u64,
        caller_id: &str,
        generation_id: u64,
    ) -> Result<(*mut u8, usize), CoreError> {
        self.regions.map(region_id, caller_id, generation_id)
    }

    pub fn unmap_region(&self, region_id: u64, caller_id: &str, generation_id: u64) -> bool {
        self.regions.unmap(region_id, caller_id, generation_id)
    }
}
