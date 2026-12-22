//! The shape of an engine's profile.

#[cfg(feature = "sqlrender")]
use crate::ast::profile::TempStrategy;
#[cfg(feature = "sqlrender")]
use crate::ast::{TextTransform, Transform};
use crate::engine::Engine;
use polyglot_sql::DialectType;

/// Everything the translator knows about one engine.
#[derive(Debug)]
pub(crate) struct EngineProfile {
    /// The engine the profile is for; engines that share it name the canonical one (TrexDB's
    /// profile says DuckDB).
    #[allow(dead_code)] // read by the tests only, so far
    pub engine: Engine,
    /// The engine's name as people write it: `"DuckDB"`, `"SQL Server"`, `"HANA"`.
    #[allow(dead_code)] // read by the tests only, so far
    pub display: &'static str,
    /// The polyglot dialect the engine's SQL is read and written through.
    pub base: DialectType,
    /// The engine as a SqlRender target: its OHDSI write dialect and transforms. `None` for an
    /// engine that is not a SqlRender dialect (HANA).
    #[cfg(feature = "sqlrender")]
    pub target: Option<&'static TargetSide>,
}

/// Everything the OHDSI pipeline needs to know about one SqlRender target.
#[cfg(feature = "sqlrender")]
#[derive(Debug)]
pub(crate) struct TargetSide {
    /// The OHDSI write dialect's name: `"ohdsi-<name with spaces as ->"`.
    pub writer: &'static str,
    /// polyglot's built-in write dialect, for a transpile without the OHDSI hooks.
    pub plain: &'static str,
    /// How `#temp` tables are written (read by `temp_tables::rewrite`).
    pub temp: TempStrategy,
    /// Run on the statement text before parsing, in order.
    pub text: &'static [TextTransform],
    /// Run on the parsed T-SQL AST, before polyglot's own rewrites, in order.
    pub source: &'static [Transform],
    /// Run before the target dialect's own transform, in order.
    pub pre_target: &'static [Transform],
    /// Run right before generation, in order.
    pub target: &'static [Transform],
}
