//! OHDSI transforms per target.
//!
//! *Source* transforms run on the parsed T-SQL AST before polyglot's own tsql → target
//! rewrites; *target* transforms run on polyglot's result right before generation (see the
//! hook description in [`super`]).

use super::Transform;
use crate::dialect::TargetDialect;

/// Source-side transforms for `target`, in application order.
pub(crate) fn source_for(target: TargetDialect) -> &'static [Transform] {
    match target {
        TargetDialect::DuckDb | TargetDialect::TrexDb | TargetDialect::PostgreSql => &[],
        _ => &[],
    }
}

/// Target-side transforms for `target`, in application order.
pub(crate) fn target_for(target: TargetDialect) -> &'static [Transform] {
    match target {
        TargetDialect::DuckDb | TargetDialect::TrexDb | TargetDialect::PostgreSql => &[],
        _ => &[],
    }
}
