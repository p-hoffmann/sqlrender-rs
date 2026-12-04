//! Source side (pre-target on the T-SQL family, which has no source hook): OHDSI
//! distribution hints.
//!
//! `--HINT DISTRIBUTE_ON_KEY(col)` / `--HINT DISTRIBUTE_ON_RANDOM` on the line before a
//! `CREATE TABLE` (or a `SELECT … INTO`, which the target's profile has made a
//! `CREATE TABLE … AS` by then) asks for the table's distribution on targets that distribute
//! tables. The crate-level [`crate::hints`] takes hint lines out before parsing and puts them
//! back in front of the output; [`place`] reads them from `TransformCtx::hints` and records
//! the distribution on the table as a `DISTRIBUTION` table property (`HASH(col)` or
//! `ROUND_ROBIN`, PDW's spelling), which each target's own pass renders. A distribution
//! written in the statement wins over a hint.
//!
//! `SORT_ON_KEY(...)` and other hint words are not distributions; they are ignored here.

use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use polyglot_sql::expressions::CreateTable;
use polyglot_sql::Expression;

/// The table property [`place`] sets.
pub(crate) const DISTRIBUTION: &str = "DISTRIBUTION";

/// A distribution asked for by a hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Distribution {
    /// `DISTRIBUTE_ON_KEY(col)`
    Key(String),
    /// `DISTRIBUTE_ON_RANDOM`
    Random,
}

impl Distribution {
    /// The value of a `DISTRIBUTION` table property: `HASH(col)` or `ROUND_ROBIN`.
    pub(crate) fn property(&self) -> String {
        match self {
            Self::Key(k) => format!("HASH({k})"),
            Self::Random => "ROUND_ROBIN".to_string(),
        }
    }
}

/// The distribution the hint lines ask for, if any (the first one written).
pub(crate) fn distribution(hints: &[String]) -> Option<Distribution> {
    hints.iter().find_map(|h| {
        // `--HINT` itself is 6 bytes (case-insensitive, see `crate::hints`).
        let rest = h.trim().get(6..)?;
        rest.split_whitespace().find_map(parse_word)
    })
}

fn parse_word(word: &str) -> Option<Distribution> {
    if word.eq_ignore_ascii_case("DISTRIBUTE_ON_RANDOM") {
        return Some(Distribution::Random);
    }
    let head = word.get(..18)?;
    if !head.eq_ignore_ascii_case("DISTRIBUTE_ON_KEY(") {
        return None;
    }
    let key = word[18..].strip_suffix(')')?.trim();
    let valid = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '@' | '[' | ']' | '"'));
    valid.then(|| Distribution::Key(key.to_string()))
}

/// The `DISTRIBUTION` property written on (or placed on) `ct`.
pub(crate) fn written(ct: &CreateTable) -> Option<&str> {
    ct.with_properties
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(DISTRIBUTION))
        .map(|(_, v)| v.as_str())
}

/// Targets whose profile renders the `DISTRIBUTION` property [`place`] sets. On any other
/// target the hint only stays in the output as a comment, as in SqlRender.
fn distributes(t: TargetDialect) -> bool {
    matches!(t, TargetDialect::Pdw)
}

/// Records the hinted distribution on the statement's `CREATE TABLE` (with a column list or
/// `AS` query) unless it already has one.
pub(crate) fn place(e: Expression, ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    if !distributes(ctx.target) {
        return Ok(e);
    }
    let Some(d) = distribution(&ctx.hints) else {
        return Ok(e);
    };
    Ok(match e {
        Expression::CreateTable(mut ct)
            if (!ct.columns.is_empty() || ct.as_select.is_some()) && written(&ct).is_none() =>
        {
            ct.with_properties
                .push((DISTRIBUTION.to_string(), d.property()));
            Expression::CreateTable(ct)
        }
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::transforms::test_util::{duck, tr};

    #[test]
    fn hint_words() {
        let h = |s: &str| distribution(&[s.to_string()]);
        assert_eq!(
            h("--HINT DISTRIBUTE_ON_KEY(row_id)"),
            Some(Distribution::Key("row_id".into()))
        );
        assert_eq!(
            h("--hint sort_on_key(d) distribute_on_key(person_id)"),
            Some(Distribution::Key("person_id".into()))
        );
        assert_eq!(h("--HINT DISTRIBUTE_ON_RANDOM"), Some(Distribution::Random));
        assert_eq!(h("--HINT SORT_ON_KEY(start_date)"), None);
        assert_eq!(h("--HINT DISTRIBUTE_ON_KEY()"), None);
        assert_eq!(h("--HINT DISTRIBUTE_ON_KEY(a; DROP)"), None);
    }

    #[test]
    fn distribute_hint_placement() {
        let sql = "--HINT DISTRIBUTE_ON_KEY(person_id)\nSELECT * INTO #t FROM p;";
        // test-translate-pdw:19, with SqlRender's spacing tidied.
        assert_eq!(
            tr(sql, TargetDialect::Pdw),
            "--HINT DISTRIBUTE_ON_KEY(person_id)\nIF XACT_STATE() = 1 COMMIT; CREATE TABLE #t \
             WITH (LOCATION = USER_DB, DISTRIBUTION = HASH(person_id)) AS\nSELECT\n*\nFROM\np;"
        );
        assert_eq!(
            tr(
                "--HINT DISTRIBUTE_ON_RANDOM\nCREATE TABLE t (person_id INT);",
                TargetDialect::Pdw
            ),
            "--HINT DISTRIBUTE_ON_RANDOM\nIF XACT_STATE() = 1 COMMIT; CREATE TABLE t \
             (person_id INT)\nWITH (DISTRIBUTION = ROUND_ROBIN);"
        );
        // SqlRender has no hint rules (and no CTAS rewrite) for synapse: the statement and
        // its hint pass through, as real SqlRender translates it.
        assert_eq!(tr(sql, TargetDialect::Synapse), sql);
        assert_eq!(tr(sql, TargetDialect::SqlServer), sql);
        // DuckDB is unchanged from M1.
        assert_eq!(
            duck(sql),
            "--HINT DISTRIBUTE_ON_KEY(person_id)\nCREATE TEMPORARY TABLE t AS SELECT * FROM p;\
             \nANALYZE t;"
        );
    }
}
