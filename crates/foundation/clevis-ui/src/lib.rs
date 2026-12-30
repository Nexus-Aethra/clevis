//! Declarative UI composition protocol shared by plugins, bridges and renderers.

pub mod api;
pub mod compose;
pub mod media;
pub mod protocol;
pub mod template;
pub mod tokens;
pub mod validate;

pub use api::*;
pub use compose::*;
pub use media::*;
pub use protocol::*;
pub use template::*;
pub use validate::*;

#[cfg(test)]
mod template_tests;
#[cfg(test)]
mod tests;
