//! Out-of-process plugin worker for the plugin-bridge system plugin.
//!
//! The worker connects to the bridge through [`clevis_platform::local`] and
//! loads native plugin libraries through [`clevis_platform::library`], so the
//! same implementation runs on Unix and Windows.

mod worker;

pub use worker::run;
