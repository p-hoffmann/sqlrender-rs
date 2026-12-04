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
pub(super) mod snowflake;
pub(super) mod spelling;
pub(super) mod sqlite;
pub(super) mod statements;
pub(super) mod temp_tables;
pub(super) mod tsql;
pub(super) mod types;

/// Every marker a pass puts into polyglot's tree (names, type tags, comments, table
/// properties). None may reach the output; `tests/leak.rs` checks each through
/// [`crate::__internal_markers`], and `every_marker_is_listed` keeps this list complete.
pub(crate) const MARKERS: &[&str] = &[
    concat::CONCAT_MARK,
    spelling::NULLS_MARK,
    spelling::SHIELD_MARK,
    tsql::DEFAULT_DISTRIBUTION,
    sqlite::FROM_SELECT_INTO,
    redshift::TEMP_MARK,
    redshift::XOR_MARK,
    redshift::VERBATIM,
    redshift::VERBATIM_CAST,
    redshift::FROM_SELECT_INTO,
    redshift::DEFAULT_DISTRIBUTION,
    snowflake::FROM_SELECT_INTO,
    snowflake::EXTRACT_MARK,
];

#[cfg(test)]
mod marker_tests {
    use super::MARKERS;

    /// Every string literal in the transforms that starts like a marker (`"ohdsi:` or
    /// `"ohdsi_`) is one of [`MARKERS`], so a new marker cannot escape the leak test.
    #[test]
    fn every_marker_is_listed() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ast/transforms");
        let mut missing = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            // This file holds the list (and this test's own search strings).
            if path.extension().is_none_or(|e| e != "rs") || path.ends_with("mod.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (i, _) in text.match_indices("\"ohdsi") {
                let literal: String = text[i + 1..].chars().take_while(|c| *c != '"').collect();
                let is_marker = literal.starts_with("ohdsi:") || literal.starts_with("ohdsi_");
                if is_marker && !MARKERS.contains(&literal.as_str()) {
                    missing.push(format!("{}: {literal}", path.display()));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "markers missing from MARKERS: {missing:?}"
        );
        assert!(MARKERS.iter().all(|m| m.starts_with("ohdsi")));
    }
}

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
