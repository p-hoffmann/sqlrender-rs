//! OHDSI transforms per target.
//!
//! *Source* transforms run on the parsed T-SQL AST before polyglot's own tsql → target
//! rewrites; *target* transforms run on polyglot's result right before generation (see the
//! hook description in [`super`]). Each module exports
//! `rewrite(e, ctx) -> polyglot_sql::Result<Expression>`.
//!
//! The passes walk the tree with `polyglot_sql::traversal::transform_all`, which reaches every
//! `Expression` child. polyglot's own `dialects::transform_recursive` skips some containers
//! (`Insert.with`, `MERGE`; see [`containers`]) and is used only where a pass needs its one
//! extra: it hands `ORDER BY` items to the closure as `Expression::Ordered` (see
//! [`spelling`]).

mod build;
mod concat;
mod containers;
mod dates;
pub(crate) mod expand;
mod functions;
mod set_ops;
mod spelling;
mod statements;
mod temp_tables;
mod types;

use super::Transform;
use crate::dialect::TargetDialect;

/// Source-side transforms for `target`, in application order.
pub(crate) fn source_for(target: TargetDialect) -> &'static [Transform] {
    match target {
        TargetDialect::DuckDb | TargetDialect::TrexDb | TargetDialect::PostgreSql => &[
            statements::check,
            containers::hoist,
            spelling::mark,
            statements::rewrite,
            temp_tables::rewrite,
            types::rewrite,
            concat::mark,
            dates::rewrite,
            functions::rewrite,
            set_ops::balance,
        ],
        _ => &[],
    }
}

/// Pre-target transforms for `target` (before the target dialect's own transform).
pub(crate) fn pre_target_for(target: TargetDialect) -> &'static [Transform] {
    match target {
        TargetDialect::DuckDb | TargetDialect::TrexDb | TargetDialect::PostgreSql => &[
            spelling::strip_added_null_ordering,
            spelling::shield_quoted_at_columns,
        ],
        _ => &[],
    }
}

/// Target-side transforms for `target`, in application order.
pub(crate) fn target_for(target: TargetDialect) -> &'static [Transform] {
    match target {
        TargetDialect::DuckDb | TargetDialect::TrexDb | TargetDialect::PostgreSql => &[
            containers::unhoist,
            concat::rewrite,
            spelling::rewrite,
            spelling::unmark,
            set_ops::flatten,
            // Last: may turn the statement into a `Command`, which no later pass can see into.
            statements::cluster,
        ],
        _ => &[],
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use crate::{translate, TargetDialect, TranslateOptions};

    pub(crate) fn tr(sql: &str, target: TargetDialect) -> String {
        let opts = TranslateOptions {
            temp_emulation_schema: None,
            session_id: Some("abcdefgh".into()),
        };
        translate(sql, target, &opts).unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    pub(crate) fn duck(sql: &str) -> String {
        tr(sql, TargetDialect::DuckDb)
    }

    pub(crate) fn pg(sql: &str) -> String {
        tr(sql, TargetDialect::PostgreSql)
    }
}
