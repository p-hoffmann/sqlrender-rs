//! OHDSI transforms. Which ones run for a target, and in which order, is its
//! [`TargetProfile`](super::profile::TargetProfile).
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
pub(super) mod concat;
pub(super) mod containers;
pub(super) mod dates;
pub(crate) mod expand;
pub(super) mod functions;
pub(super) mod hints;
pub(super) mod redshift;
pub(super) mod set_ops;
pub(super) mod spelling;
pub(super) mod sqlite;
pub(super) mod statements;
pub(super) mod temp_tables;
pub(super) mod tsql;
pub(super) mod types;

#[cfg(test)]
pub(crate) mod test_util {
    use crate::{TargetDialect, TranslateOptions};

    /// `sql` translated for `target`, which may still be unsupported.
    pub(crate) fn tr(sql: &str, target: TargetDialect) -> String {
        let opts = TranslateOptions {
            temp_emulation_schema: None,
            session_id: Some("abcdefgh".into()),
        };
        crate::translate::translate_any_target(sql, target, &opts)
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    pub(crate) fn duck(sql: &str) -> String {
        tr(sql, TargetDialect::DuckDb)
    }

    pub(crate) fn pg(sql: &str) -> String {
        tr(sql, TargetDialect::PostgreSql)
    }
}
