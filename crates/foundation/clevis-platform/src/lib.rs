//! Cross-platform host abstractions shared by Clevis crates and plugins.
//!
//! The functions in this crate keep platform-specific behavior in one place:
//! dynamic library loading/naming, private file permissions, control-plane IPC,
//! anonymous shared memory, Windows known folders, locale and console setup.

pub mod console;
pub mod fs;
pub mod ipc;
pub mod library;
pub mod local;
pub mod locale;
pub mod lock;
pub mod memory;
pub mod paths;
pub mod process;
pub mod random;
