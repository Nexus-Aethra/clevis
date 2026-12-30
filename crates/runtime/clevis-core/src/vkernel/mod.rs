//! v-kernel runtime state: isolated routes/permissions/mounts/plugin pools
//! backed by a kernel-mapped logical data view.

pub(crate) mod lifecycle;
pub(crate) mod runtime;
pub(crate) mod state;
pub(crate) mod virtual_plugins;

pub use runtime::{VKernelRuntime, VKernelVirtualPlugin};
