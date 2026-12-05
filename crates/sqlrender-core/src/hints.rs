//! OHDSI `--HINT ...` comments.
//!
//! polyglot attaches comments to tokens and re-emits them as `/* ... */` wherever the token
//! lands, so hint lines are taken out before parsing and put back in front of the translated
//! statement unchanged.

use crate::dialect::TargetDialect;

/// Splits `stmt` into its hint lines and the remaining SQL. A hint line is a line whose
/// first non-blank text is `--HINT` (case-insensitive, as in SqlRender's tokenizer).
pub(crate) fn extract_hints(stmt: &str) -> (Vec<String>, String) {
    let mut hints = Vec::new();
    let mut body = String::with_capacity(stmt.len());
    for line in stmt.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let is_hint = trimmed
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case("--hint"));
        if is_hint {
            hints.push(trimmed.trim_end().to_string());
        } else {
            body.push_str(line);
        }
    }
    (hints, body)
}

/// The hint lines `target` keeps. SqlRender removes `DISTRIBUTE_ON_KEY`, `BUCKET` and
/// `PARTITION` hints on Snowflake, and `BUCKET` and `PARTITION` hints on Spark (its `--HINT …`
/// rows with an empty replacement); every other target, and every other hint, keeps them.
pub(crate) fn kept(hints: &[String], target: TargetDialect) -> Vec<String> {
    let removed: &[&str] = match target {
        TargetDialect::Snowflake => &["DISTRIBUTE_ON_KEY(", "BUCKET(", "PARTITION("],
        TargetDialect::Spark => &["BUCKET(", "PARTITION("],
        _ => return hints.to_vec(),
    };
    hints
        .iter()
        .filter(|h| {
            let rest = h[6..].trim_start().to_ascii_uppercase();
            !removed.iter().any(|p| rest.starts_with(p))
        })
        .cloned()
        .collect()
}

/// Puts hint lines back in front of a translated statement, one per line.
pub(crate) fn reattach(hints: &[String], sql: String) -> String {
    if hints.is_empty() {
        return sql;
    }
    let mut out = hints.join("\n");
    if !sql.is_empty() {
        out.push('\n');
        out.push_str(&sql);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_leading_and_inner_hints() {
        let (hints, body) =
            extract_hints("--HINT DISTRIBUTE_ON_KEY(a)\nCREATE TABLE t (a INT);\n  --hint x\n");
        assert_eq!(hints, vec!["--HINT DISTRIBUTE_ON_KEY(a)", "--hint x"]);
        assert_eq!(body, "CREATE TABLE t (a INT);\n");
    }

    #[test]
    fn plain_comments_stay() {
        let (hints, body) = extract_hints("-- note\nSELECT 1");
        assert!(hints.is_empty());
        assert_eq!(body, "-- note\nSELECT 1");
    }

    #[test]
    fn snowflake_drops_sqlrenders_hints() {
        let hints: Vec<String> = [
            "--HINT DISTRIBUTE_ON_KEY(a)",
            "--hint bucket(a, 4)",
            "--HINT PARTITION(a int)",
            "--HINT DISTRIBUTE_ON_RANDOM",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            kept(&hints, TargetDialect::Snowflake),
            vec!["--HINT DISTRIBUTE_ON_RANDOM"]
        );
        assert_eq!(kept(&hints, TargetDialect::Redshift), hints);
        assert_eq!(
            kept(&hints, TargetDialect::Spark),
            vec!["--HINT DISTRIBUTE_ON_KEY(a)", "--HINT DISTRIBUTE_ON_RANDOM"]
        );
    }

    #[test]
    fn reattach_prefixes_lines() {
        assert_eq!(
            reattach(&["--HINT a".into()], "SELECT 1".into()),
            "--HINT a\nSELECT 1"
        );
        assert_eq!(reattach(&[], "SELECT 1".into()), "SELECT 1");
    }
}
