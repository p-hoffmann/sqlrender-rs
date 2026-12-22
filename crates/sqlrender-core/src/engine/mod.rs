//! The database engines the translator knows, as one identifier type ([`Engine`]), and the
//! modes a translation between two of them runs in ([`Mode`]).

mod id;

pub use id::Engine;

/// How a translation treats what the source engine's SQL means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// SqlRender's output, byte for byte: OHDSI SQL (T-SQL with `@parameters`) input only.
    Compatible,
    /// The source's statements written for the target, through verified mappings; a construct
    /// without one is declined.
    Preserving,
    /// Results proven identical on both engines; needs the target's catalog.
    Exact,
}
