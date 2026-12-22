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

pub(super) mod bigquery;
mod build;
pub(super) mod concat;
pub(super) mod containers;
pub(super) mod date_guard;
pub(super) mod dates;
pub(crate) mod expand;
pub(super) mod functions;
pub(super) mod hints;
pub(super) mod hive;
pub(super) mod impala;
pub(super) mod iris;
pub(super) mod netezza;
pub(super) mod oracle;
pub(super) mod postgresql;
pub(super) mod redshift;
pub(super) mod set_ops;
mod shared;
pub(super) mod snowflake;
pub(super) mod spark;
pub(super) mod spelling;
pub(super) mod sqlite;
pub(super) mod statements;
pub(crate) mod temp_tables;
pub(super) mod tsql;
pub(super) mod types;

/// Every marker a pass puts into polyglot's tree (names, type tags, comments, table
/// properties). None may reach the output; `tests/leak.rs` checks each through
/// [`crate::__internal_markers`], and `every_marker_is_listed` keeps this list complete.
pub(crate) const MARKERS: &[&str] = &[
    concat::CONCAT_MARK,
    concat::CONCAT_CALL,
    date_guard::WRITTEN_MARK,
    spelling::NULLS_MARK,
    spelling::SHIELD_MARK,
    spelling::PIN_MARK,
    tsql::DEFAULT_DISTRIBUTION,
    sqlite::FROM_SELECT_INTO,
    redshift::TEMP_MARK,
    redshift::XOR_MARK,
    build::VERBATIM,
    redshift::VERBATIM_CAST,
    redshift::FROM_SELECT_INTO,
    redshift::DEFAULT_DISTRIBUTION,
    snowflake::FROM_SELECT_INTO,
    snowflake::EXTRACT_MARK,
    oracle::FROM_SELECT_INTO,
    temp_tables::EMULATED_TEMP,
    temp_tables::GLOBAL_MARK,
    bigquery::TEMPLATE,
    impala::VARBINARY,
    impala::TYPE_PLACEHOLDER,
    netezza::FROM_OBJECT_ID,
    super::ohdsi_dialect::BOOLEAN_PARKED,
    super::ohdsi_dialect::TRUE_PARKED,
    super::ohdsi_dialect::FALSE_PARKED,
    super::ohdsi_dialect::NOT_TRUE_PARKED,
    super::ohdsi_dialect::NOT_FALSE_PARKED,
    super::ohdsi_dialect::LATERAL_ON_TRUE,
    super::params::protect::PLACEHOLDER_MARK,
];

#[cfg(test)]
mod marker_tests {
    use super::MARKERS;

    /// Every string literal anywhere in the crate's `src/` that starts like a marker
    /// (`ohdsi:` or `ohdsi_` inside double quotes) is one of [`MARKERS`], so a new marker
    /// cannot escape the leak test, wherever it is defined.
    #[test]
    fn every_marker_is_listed() {
        fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    rust_files(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        rust_files(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        assert!(files.iter().any(|f| f.ends_with("ast/transforms/mod.rs")));
        assert!(files.iter().any(|f| f.ends_with("lib.rs")));
        // This test's own search strings are bare prefixes, not markers.
        let needles = ["ohdsi:", "ohdsi_"];
        let mut missing = Vec::new();
        for path in &files {
            let text = std::fs::read_to_string(path).unwrap();
            for (i, _) in text.match_indices("\"ohdsi") {
                let rest = &text[i + 1..];
                let literal: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-'))
                    .collect();
                if !rest[literal.len()..].starts_with('"') || needles.contains(&literal.as_str()) {
                    continue;
                }
                let is_marker = needles.iter().any(|n| literal.starts_with(n));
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
            ..Default::default()
        };
        crate::translate::translate_any_target(sql, target, &opts)
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    /// A context for `target` with the test session id.
    pub(crate) fn ctx(target: TargetDialect) -> crate::ast::TransformCtx {
        crate::ast::TransformCtx {
            session_id: "abcdefgh".into(),
            temp_prefix: String::new(),
            target,
            statement: String::new(),
            hints: Vec::new(),
            terminated: false,
            fragment: false,
        }
    }

    pub(crate) fn duck(sql: &str) -> String {
        tr(sql, TargetDialect::DuckDb)
    }

    pub(crate) fn pg(sql: &str) -> String {
        tr(sql, TargetDialect::PostgreSql)
    }
}
