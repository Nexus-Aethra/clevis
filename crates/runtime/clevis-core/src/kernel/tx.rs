use clevis_kernel_api::VKernelId;

/// Kernel-owned binding for one active explicit transaction. The engine binds
/// the actual transaction to one store; the kernel additionally binds it to
/// the v-kernel and calling plugin that began it.
#[derive(Debug, Clone)]
pub(crate) struct ActiveTxBinding {
    pub tx_id: u64,
    pub store_uid: String,
}

pub(crate) type TxKey = (String, String);

pub(crate) fn tx_key(vk_id: &VKernelId, caller: &str) -> TxKey {
    (vk_id.as_str().to_string(), caller.to_string())
}
