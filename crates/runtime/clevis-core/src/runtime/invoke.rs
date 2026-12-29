use super::routing::*;
use super::*;

impl Runtime {
    /// Kernel-layer dispatch into a kernel-public service runtime. Route and
    /// permission checks are performed by the kernel service registry; this
    /// preserves the active v-kernel/caller/mount scope for HostApi callbacks.
    pub(crate) fn invoke_direct(
        &self,
        caller_id: &str,
        request: RpcRequest,
    ) -> Result<RpcResponse, CoreError> {
        validate_request_version(&request)?;
        let lease = self.acquire_for_caller(&request.service, Some(caller_id))?;
        let mut request = request;
        request.service = lease.logical_path.clone();
        let _caller_scope = crate::host_api::enter_invocation_caller(caller_id);
        lease.generation.invoke(request)
    }

    pub fn invoke(&self, caller_id: &str, request: RpcRequest) -> Result<RpcResponse, CoreError> {
        validate_request_version(&request)?;
        let requested_service = request.service.clone();
        if !self.allows(caller_id, &requested_service) {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.to_string(),
                service: requested_service,
            });
        }
        self.authorize_interface(caller_id, &requested_service)?;
        let lease = self.acquire_for_caller(&requested_service, Some(caller_id))?;
        let mut request = request;
        request.service = lease.logical_path.clone();
        let _caller_scope = crate::host_api::enter_invocation_caller(caller_id);
        lease.generation.invoke(request)
    }

    pub fn invoke_async(
        self: &Arc<Self>,
        caller_id: &str,
        request: RpcRequest,
    ) -> Result<TaskHandle, CoreError> {
        validate_request_version(&request)?;
        let requested_service = request.service.clone();
        if !self.allows(caller_id, &requested_service) {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.to_string(),
                service: requested_service,
            });
        }
        self.authorize_interface(caller_id, &requested_service)?;
        let lease = self.acquire_for_caller(&requested_service, Some(caller_id))?;
        let mut request = request;
        request.service = lease.logical_path.clone();
        let (task_id, cancel) = self
            .tasks
            .allocate(caller_id, &requested_service, &request.method);
        let runtime = Arc::clone(self);
        let request_id = request.id;
        let thread_caller = caller_id.to_string();
        let thread_cancel = cancel.clone();
        let inherited_scope = crate::invocation::current_invocation_scope();
        let spawn = std::thread::Builder::new()
            .name(format!("clevis-task-{task_id}"))
            .spawn(move || {
                let _inherited_scope =
                    inherited_scope.map(crate::invocation::enter_invocation_scope);
                if !runtime.tasks.try_start(task_id, &thread_cancel) {
                    runtime.tasks.complete(
                        task_id,
                        error_response(request_id, "CANCELLED", "task cancelled before start"),
                        false,
                        true,
                    );
                    return;
                }
                let result = runtime.invoke_with_lease(lease, request, &thread_caller);
                let cancelled = thread_cancel.load(Ordering::Acquire);
                let failed = result.is_err();
                let response = match result {
                    Ok(response) => response,
                    Err(error) => {
                        let rpc_error = rpc_error_from_core(&error);
                        error_response(request_id, &rpc_error.code, &rpc_error.message)
                    }
                };
                runtime.tasks.complete(task_id, response, failed, cancelled);
            });
        if let Err(error) = spawn {
            self.tasks.complete(
                task_id,
                error_response(request_id, "SPAWN_FAILED", &error.to_string()),
                true,
                false,
            );
            return Err(CoreError::Plugin(format!("spawn async task: {error}")));
        }
        Ok(task_id)
    }

    pub(super) fn invoke_with_lease(
        &self,
        lease: Lease,
        request: RpcRequest,
        caller_id: &str,
    ) -> Result<RpcResponse, CoreError> {
        let _caller_scope = crate::host_api::enter_invocation_caller(caller_id);
        lease.generation.invoke(request)
    }

    pub fn await_task(
        &self,
        caller_id: &str,
        task_id: TaskHandle,
    ) -> Result<RpcResponse, CoreError> {
        match self.tasks.owner(task_id) {
            Some(owner) if owner == caller_id => {}
            _ => return Err(CoreError::NotFound(format!("task {task_id}"))),
        }
        self.tasks.await_task(task_id, None)
    }

    pub fn await_task_timeout(
        &self,
        caller_id: &str,
        task_id: TaskHandle,
        timeout: Duration,
    ) -> Result<RpcResponse, CoreError> {
        match self.tasks.owner(task_id) {
            Some(owner) if owner == caller_id => {}
            _ => return Err(CoreError::NotFound(format!("task {task_id}"))),
        }
        self.tasks.await_task(task_id, Some(timeout))
    }

    pub fn task_status(&self, caller_id: &str, task_id: TaskHandle) -> Option<TaskState> {
        match self.tasks.owner(task_id) {
            Some(owner) if owner == caller_id => self.tasks.state(task_id),
            _ => None,
        }
    }

    pub fn cancel_task(&self, caller_id: &str, task_id: TaskHandle) -> Option<bool> {
        match self.tasks.owner(task_id) {
            Some(owner) if owner == caller_id => self.tasks.cancel(task_id),
            _ => None,
        }
    }

    pub fn open_stream(
        &self,
        caller_id: &str,
        mut request: RpcRequest,
    ) -> Result<StreamHandle, CoreError> {
        validate_request_version(&request)?;
        let requested_service = request.service.clone();
        if !self.allows(caller_id, &requested_service) {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.to_string(),
                service: requested_service,
            });
        }
        self.authorize_interface(caller_id, &requested_service)?;
        let lease = self.acquire_for_caller(&requested_service, Some(caller_id))?;
        let method = request.method.clone();
        request.service = lease.logical_path.clone();
        let _caller_scope = crate::host_api::enter_invocation_caller(caller_id);
        let chunks = lease.generation.stream(request)?;
        let generation_id = lease.generation.id;
        let id = self.next_stream.fetch_add(1, Ordering::Relaxed);
        let entry = StreamEntry {
            caller_id: caller_id.to_string(),
            generation_id,
            service: requested_service,
            method,
            chunks: chunks.into(),
            _lease: Some(lease),
            cancelled: false,
        };
        self.streams.lock().map_err(lock_error)?.insert(id, entry);
        Ok(id)
    }

    pub fn peek_stream(
        &self,
        caller_id: &str,
        stream_id: StreamHandle,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        let mut streams = self.streams.lock().map_err(lock_error)?;
        let Some(entry) = streams.get(&stream_id) else {
            return Ok(None);
        };
        if entry.caller_id != caller_id {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.into(),
                service: format!("stream {stream_id}"),
            });
        }
        if entry.cancelled {
            return Err(CoreError::Cancelled(format!("stream {stream_id}")));
        }
        if let Some(chunk) = entry.chunks.front() {
            return Ok(Some(chunk.clone()));
        }
        let removed = streams.remove(&stream_id);
        drop(streams);
        drop(removed);
        Ok(None)
    }

    pub fn advance_stream(
        &self,
        caller_id: &str,
        stream_id: StreamHandle,
    ) -> Result<(), CoreError> {
        let removed = {
            let mut streams = self.streams.lock().map_err(lock_error)?;
            let Some(entry) = streams.get_mut(&stream_id) else {
                return Ok(());
            };
            if entry.caller_id != caller_id {
                return Err(CoreError::PermissionDenied {
                    caller: caller_id.into(),
                    service: format!("stream {stream_id}"),
                });
            }
            let _ = entry.chunks.pop_front();
            if entry.chunks.is_empty() {
                streams.remove(&stream_id)
            } else {
                None
            }
        };
        drop(removed);
        Ok(())
    }

    pub fn stream_next(
        &self,
        caller_id: &str,
        stream_id: StreamHandle,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        let chunk = self.peek_stream(caller_id, stream_id)?;
        if chunk.is_some() {
            self.advance_stream(caller_id, stream_id)?;
        }
        Ok(chunk)
    }

    pub fn cancel_stream(
        &self,
        caller_id: &str,
        stream_id: StreamHandle,
    ) -> Result<bool, CoreError> {
        let removed = {
            let mut streams = self.streams.lock().map_err(lock_error)?;
            let Some(entry) = streams.get(&stream_id) else {
                return Ok(false);
            };
            if entry.caller_id != caller_id {
                return Err(CoreError::PermissionDenied {
                    caller: caller_id.into(),
                    service: format!("stream {stream_id}"),
                });
            }
            streams.remove(&stream_id)
        };
        drop(removed);
        Ok(true)
    }

    pub(super) fn acquire(&self, service: &str) -> Result<Lease, CoreError> {
        self.acquire_for_caller(service, None)
    }

    pub(super) fn acquire_for_caller(
        &self,
        service: &str,
        caller_id: Option<&str>,
    ) -> Result<Lease, CoreError> {
        loop {
            let snapshot = self.current.load_full();
            let (generation, logical_path) = resolve_provider(&snapshot, service)?;
            let handoff = self.handoff.lock().map_err(lock_error)?;
            if handoff.contains(&generation.id) {
                if caller_id == Some(generation.plugin_id.as_str()) {
                    return Err(CoreError::Policy(format!(
                        "plugin {} cannot call its own service {service} during lifecycle handoff",
                        generation.plugin_id
                    )));
                }
                let _guard = self
                    .handoff_cv
                    .wait(handoff)
                    .map_err(|_| CoreError::Poisoned("handoff wait poisoned".into()))?;
                continue;
            }
            if generation.state() != GenerationState::Accepting {
                return Err(CoreError::GenerationRetired(service.into()));
            }
            generation.active_calls.fetch_add(1, Ordering::AcqRel);
            if generation.state() != GenerationState::Accepting {
                generation.active_calls.fetch_sub(1, Ordering::AcqRel);
                drop(handoff);
                continue;
            }
            drop(handoff);
            return Ok(Lease {
                _snapshot: snapshot,
                generation,
                logical_path,
            });
        }
    }
}
