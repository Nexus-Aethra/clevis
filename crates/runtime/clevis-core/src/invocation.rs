use clevis_kernel_api::VKernelId;
use std::cell::RefCell;

/// Invocation scope carried on a thread-local stack (design §7.2).
///
/// `caller_id` is the plugin identity observed by `host.caller_id()`; the
/// top-level scope on a v-kernel plugin thread normally carries the v-kernel
/// identity, and nested plugin-to-plugin calls push/pop their own caller while
/// preserving the active v-kernel context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvocationScope {
    pub vkernel: Option<VKernelId>,
    pub caller_id: String,
    pub call_id: Option<u64>,
    /// Effective mount for delegated kernel-public service data calls.
    pub mount: Option<String>,
}

impl InvocationScope {
    pub fn new(caller_id: impl Into<String>) -> Self {
        Self {
            vkernel: None,
            caller_id: caller_id.into(),
            call_id: None,
            mount: None,
        }
    }

    pub fn with_vkernel(mut self, vkernel: Option<VKernelId>) -> Self {
        self.vkernel = vkernel;
        self
    }

    pub fn with_mount(mut self, mount: Option<String>) -> Self {
        self.mount = mount;
        self
    }

    pub fn with_call_id(mut self, call_id: Option<u64>) -> Self {
        self.call_id = call_id;
        self
    }
}

thread_local! {
    static INVOCATION_SCOPES: RefCell<Vec<InvocationScope>> = const { RefCell::new(Vec::new()) };
}

/// Pops the current invocation scope on drop, restoring the previous scope.
pub struct InvocationScopeGuard;

impl Drop for InvocationScopeGuard {
    fn drop(&mut self) {
        INVOCATION_SCOPES.with(|scopes| {
            let _ = scopes.borrow_mut().pop();
        });
    }
}

/// Pushes an invocation scope. The scope stack is per-thread; async workers
/// must capture [`current_invocation_scope`] on the spawning thread and enter
/// it again on the worker thread before invoking a plugin (see
/// `Runtime::invoke_async`).
pub fn enter_invocation_scope(scope: InvocationScope) -> InvocationScopeGuard {
    INVOCATION_SCOPES.with(|scopes| scopes.borrow_mut().push(scope));
    InvocationScopeGuard
}

pub fn current_invocation_scope() -> Option<InvocationScope> {
    INVOCATION_SCOPES.with(|scopes| scopes.borrow().last().cloned())
}

pub fn current_invocation_caller() -> Option<String> {
    current_invocation_scope().map(|scope| scope.caller_id)
}

pub fn current_invocation_vkernel() -> Option<VKernelId> {
    current_invocation_scope().and_then(|scope| scope.vkernel)
}

/// Enters the caller identity observed by the next plugin invocation. The
/// active v-kernel context is preserved for nested calls; callers that enter
/// a new v-kernel explicitly should use [`enter_invocation_scope`] with an
/// explicit scope (kernel service dispatch in P3).
pub(crate) fn enter_invocation_caller(caller_id: &str) -> InvocationScopeGuard {
    let scope = current_invocation_scope();
    let vkernel = scope.as_ref().and_then(|scope| scope.vkernel.clone());
    let mount = scope.and_then(|scope| scope.mount);
    enter_invocation_scope(InvocationScope {
        vkernel,
        caller_id: caller_id.to_string(),
        call_id: None,
        mount,
    })
}

/// Resolves the logical v-kernel for the current HostApi call: an active
/// invocation scope wins; otherwise the plugin's `home_vkernel` is used
/// (v-kernel plugins). Kernel-public/host contexts have no home v-kernel and
/// return `None` without an active scope (design §3.2, §7.2–7.3).
pub fn resolve_vkernel(home_vkernel: Option<&VKernelId>) -> Option<VKernelId> {
    current_invocation_vkernel().or_else(|| home_vkernel.cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vk(id: &str) -> VKernelId {
        VKernelId::parse(id).unwrap()
    }

    #[test]
    fn scope_stack_nests_and_restores() {
        assert_eq!(current_invocation_scope(), None);
        {
            let outer = InvocationScope::new("host")
                .with_vkernel(Some(vk("alpha")))
                .with_call_id(Some(11));
            let _outer_guard = enter_invocation_scope(outer.clone());
            assert_eq!(current_invocation_scope(), Some(outer.clone()));
            assert_eq!(current_invocation_caller().as_deref(), Some("host"));
            {
                let inner = InvocationScope::new("plugin-a")
                    .with_vkernel(Some(vk("alpha")))
                    .with_call_id(Some(12));
                let _inner_guard = enter_invocation_scope(inner.clone());
                assert_eq!(current_invocation_scope(), Some(inner));
                assert_eq!(current_invocation_caller().as_deref(), Some("plugin-a"));
            }
            assert_eq!(current_invocation_scope(), Some(outer));
        }
        assert_eq!(current_invocation_scope(), None);
    }

    #[test]
    fn caller_scope_preserves_vkernel_and_home_fallback_resolves() {
        let home = vk("alpha");
        assert_eq!(resolve_vkernel(Some(&home)), Some(vk("alpha")));
        assert_eq!(resolve_vkernel(None), None);
        {
            let _guard =
                enter_invocation_scope(InvocationScope::new("host").with_vkernel(Some(vk("beta"))));
            assert_eq!(resolve_vkernel(Some(&home)), Some(vk("beta")));
            assert_eq!(resolve_vkernel(None), Some(vk("beta")));
            {
                let _nested = enter_invocation_caller("plugin-a");
                assert_eq!(current_invocation_caller().as_deref(), Some("plugin-a"));
                assert_eq!(current_invocation_vkernel(), Some(vk("beta")));
            }
            assert_eq!(current_invocation_caller().as_deref(), Some("host"));
        }
    }

    #[test]
    fn async_thread_can_inherit_captured_scope_explicitly() {
        let captured = {
            let _guard = enter_invocation_scope(
                InvocationScope::new("host")
                    .with_vkernel(Some(vk("alpha")))
                    .with_call_id(Some(99)),
            );
            current_invocation_scope().expect("active scope")
        };
        let expected = captured.clone();
        let handle = std::thread::spawn(move || {
            assert_eq!(current_invocation_scope(), None);
            let _guard = enter_invocation_scope(captured);
            assert_eq!(current_invocation_scope(), Some(expected));
            assert_eq!(current_invocation_vkernel(), Some(vk("alpha")));
        });
        handle.join().unwrap();
        assert_eq!(current_invocation_scope(), None);
    }
}
