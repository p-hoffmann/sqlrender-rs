//! OHDSI transforms per target.
//!
//! *Source* transforms run on the parsed T-SQL AST before polyglot's own tsql → target
//! rewrites; *target* transforms run on polyglot's result right before generation (see the
//! hook description in [`super`]). Each module exports
//! `rewrite(e, ctx) -> polyglot_sql::Result<Expression>`, applied with `transform_recursive`.

mod build;
mod concat;
mod dates;
pub(crate) mod expand;
mod functions;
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
            spelling::mark,
            statements::rewrite,
            temp_tables::rewrite,
            types::rewrite,
            concat::mark,
            dates::rewrite,
            functions::rewrite,
        ],
        _ => &[],
    }
}

/// Pre-target transforms for `target` (before the target dialect's own transform).
pub(crate) fn pre_target_for(target: TargetDialect) -> &'static [Transform] {
    match target {
        TargetDialect::DuckDb | TargetDialect::TrexDb | TargetDialect::PostgreSql => {
            &[spelling::strip_added_null_ordering]
        }
        _ => &[],
    }
}

/// Target-side transforms for `target`, in application order.
pub(crate) fn target_for(target: TargetDialect) -> &'static [Transform] {
    match target {
        TargetDialect::DuckDb | TargetDialect::TrexDb | TargetDialect::PostgreSql => {
            &[concat::rewrite, spelling::rewrite, spelling::unmark]
        }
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
