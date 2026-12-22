//! One profile per engine ([`EngineProfile`]): what the translator knows about it, one table
//! entry each ([`ENGINES`]). Engines that translate alike share an entry ([`profile`]).

mod profile;
mod table;

pub(crate) use profile::EngineProfile;
#[cfg(feature = "sqlrender")]
pub(crate) use profile::TargetSide;
pub(crate) use table::{profile, ENGINES};
#[cfg(feature = "sqlrender")]
pub(crate) use table::{target_side, target_sides};
