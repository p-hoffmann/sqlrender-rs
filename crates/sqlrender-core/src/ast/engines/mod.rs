//! One profile per engine ([`EngineProfile`]): what the translator knows about it, one table
//! entry each ([`ENGINES`]). Engines that translate alike share an entry ([`profile`]). Its
//! source side ([`SourceSide`]) says where the engine's SQL translates to ([`route`]).

mod profile;
mod table;

#[cfg(feature = "sqlrender")]
pub(crate) use profile::TargetSide;
pub(crate) use profile::{EngineProfile, ExactTo, Protect, SourceSide, Split, Targets};
#[cfg(feature = "sqlrender")]
pub(crate) use table::{exact_targets, target_side, target_sides};
pub(crate) use table::{
    no_route, profile, route, source_named, source_side, transpile_source, Route, ENGINES,
};
