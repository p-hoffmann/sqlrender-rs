//! Pair overrides: what two engines' semantics cannot say, found by the probes. Each names the
//! probes that justify it (`tests/overrides.rs` checks they exist and that their expectations
//! fit the rule).

#![allow(dead_code)] // read by the generic walker

use super::semantics::FnId;
use super::Engine;

/// `upper` or `lower` other than as the case-mapping override allows (DuckDB → HANA).
pub(crate) const CASE_MAPPING: &str =
    "DuckDB upper or lower other than upper of text compared by =, <> or \
     IN with ASCII constants without lower-case letters (DuckDB and HANA map case differently \
     beyond ASCII)";

/// `upper` or `lower` other than as the case-mapping override allows (HANA → DuckDB).
pub(crate) const HANA_CASE_MAPPING: &str =
    "HANA upper or lower other than upper of text compared by =, <> or \
     IN with ASCII constants without lower-case letters (HANA and DuckDB map case differently \
     beyond ASCII)";

/// A `FULL JOIN` whose plan on the source is unverified (DuckDB → HANA).
pub(crate) const FULL_JOIN_DECORRELATION: &str =
    "DuckDB FULL JOIN directly in an IN or EXISTS subquery, or with a subquery in its ON \
     (whether DuckDB plans those as written is unverified)";

/// A fact about one pair of engines that their semantics cannot express.
#[derive(Debug)]
pub(crate) struct PairOverride {
    /// A stable name: `"hana-lower"`.
    pub id: &'static str,
    /// The source engine.
    pub from: Engine,
    /// The target engine.
    pub to: Engine,
    /// What it is about.
    pub construct: OverrideConstruct,
    /// What it rules.
    pub rule: OverrideRule,
    /// The probes that justify it.
    pub probes: Probes,
    /// Why.
    pub reason: &'static str,
}

/// What an override is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverrideConstruct {
    /// A call of a function.
    Function(FnId),
    /// A `FULL JOIN` directly in an `IN` or `EXISTS` subquery, or with a subquery in its `ON`.
    FullJoinDecorrelation,
    /// A target decimal the view gives the source as a float, cast to that float on the target
    /// wherever it is computed or compared.
    DecimalCastToFloat,
}

/// What an override rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverrideRule {
    /// The construct is declined, with this message.
    Decline(&'static str),
    /// The construct is accepted only in the form the condition says (and declined otherwise).
    AllowOnly(Condition),
    /// The construct is accepted though the engines differ as the text says.
    AcceptedDifference(&'static str),
}

/// The form an [`OverrideRule::AllowOnly`] construct is accepted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Condition {
    /// `upper(s)` of text compared by `=`, `<>` or `IN` with ASCII constants without a
    /// lower-case letter (or `upper` of such constants); with `params_ascii`, every text
    /// parameter of the statement ASCII.
    UpperAgainstAsciiUpperConstant {
        /// Whether the statement then admits ASCII text parameters only.
        params_ascii: bool,
        /// The message of `upper` or `lower` in any other form.
        declines: &'static str,
    },
    /// `lower(s)` checked on the target: its value where `s` is printable ASCII, a target
    /// error elsewhere (`Pair::checked_lower`).
    PrintableAsciiChecked,
}

impl Condition {
    /// The message of the construct outside the condition.
    pub(crate) fn declines(&self) -> &'static str {
        match self {
            Condition::UpperAgainstAsciiUpperConstant { declines, .. } => declines,
            Condition::PrintableAsciiChecked => CASE_MAPPING,
        }
    }
}

/// The probes that justify an override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Probes {
    /// These probe ids.
    Ids(&'static [&'static str]),
    /// Every probe whose SQL contains this text.
    SqlContains(&'static str),
}

/// The overrides of every pair.
pub(crate) static OVERRIDES: [PairOverride; 6] = [
    // The derived rule (HANA's `case_map` and `LOWER` unverified) declines `lower` as written;
    // the override keeps the observed mismatch on record and admits `lower` checked: of
    // printable ASCII only, which both map alike (`ascii_case`), a HANA error elsewhere.
    PairOverride {
        id: "hana-lower",
        from: Engine::DuckDb,
        to: Engine::Hana,
        construct: OverrideConstruct::Function(FnId::Lower),
        rule: OverrideRule::AllowOnly(Condition::PrintableAsciiChecked),
        probes: Probes::Ids(&[
            "lower",
            "lower-map",
            "lower-dotted-i",
            "lower-kelvin",
            "lower-dotless-i-long-s",
            "lower-sharp-s",
            "lower-compatibility",
            "lower-literal",
            "lower-non-ascii",
            "lower-literal-only",
            "lower-ascii",
            "lower-ascii-where",
        ]),
        reason: "HANA's LOWER in a WHERE matched U+0131 and U+017F as i and s and not U+0130 \
                 or KELVIN SIGN as i and k, the reverse of DuckDB's lower (db-exec run \
                 50822841778); over printable ASCII both map A-Z to a-z (lower-ascii, \
                 lower-ascii-where), so lower is written checked, a HANA error on other text",
    },
    PairOverride {
        id: "hana-upper-ascii-constant",
        from: Engine::DuckDb,
        to: Engine::Hana,
        construct: OverrideConstruct::Function(FnId::Upper),
        rule: OverrideRule::AllowOnly(Condition::UpperAgainstAsciiUpperConstant {
            params_ascii: true,
            declines: CASE_MAPPING,
        }),
        probes: Probes::SqlContains("upper"),
        reason: "the characters DuckDB's upper maps to ASCII (U+0131, U+017F) HANA maps \
                 alike, and every other character a case mapping, folding or NFKC takes to \
                 ASCII HANA leaves non-ASCII, in every position the comparison may take",
    },
    PairOverride {
        id: "hana-decimal-as-double",
        from: Engine::DuckDb,
        to: Engine::Hana,
        construct: OverrideConstruct::DecimalCastToFloat,
        rule: OverrideRule::AcceptedDifference(
            "HANA's CAST(DECIMAL AS DOUBLE) may differ by one ulp from trex's correctly \
             rounded scan; a bare DECIMAL output column is written uncast",
        ),
        probes: Probes::Ids(&[
            "where-double-vs-decimal-col",
            "order-decimal",
            "decimal-times-integer",
            "decimal-as-double",
            "decimal-min-max",
            "decimal-case-coalesce",
        ]),
        reason: "trex's scan reads a HANA DECIMAL as DOUBLE; the probes compare, order, \
                 multiply and return such columns alike",
    },
    PairOverride {
        id: "duckdb-full-join-decorrelation",
        from: Engine::DuckDb,
        to: Engine::Hana,
        construct: OverrideConstruct::FullJoinDecorrelation,
        rule: OverrideRule::Decline(FULL_JOIN_DECORRELATION),
        probes: Probes::Ids(&["full-join-subquery-in-on", "full-join-in-subquery"]),
        reason: "DuckDB may decorrelate through a FULL JOIN in an IN or EXISTS subquery, or \
                 one with a subquery in its ON; whether it plans those as written is \
                 unverified",
    },
    // The two case-mapping overrides of DuckDB → HANA, for HANA → DuckDB: what they rule is
    // what both engines' `upper` and `lower` give on the same text, whichever is the source.
    // `lower` stays declined: DuckDB fails on no value a check builds (`checks`), so it
    // cannot be written checked as for HANA.
    PairOverride {
        id: "hana-to-duckdb-lower",
        from: Engine::Hana,
        to: Engine::DuckDb,
        construct: OverrideConstruct::Function(FnId::Lower),
        rule: OverrideRule::Decline(HANA_CASE_MAPPING),
        probes: Probes::Ids(&[
            "lower",
            "lower-map",
            "lower-dotted-i",
            "lower-kelvin",
            "lower-dotless-i-long-s",
            "lower-sharp-s",
            "lower-compatibility",
            "lower-literal",
            "lower-non-ascii",
            "lower-literal-only",
            "lower-ascii",
            "lower-ascii-where",
        ]),
        reason: "HANA's LOWER in a WHERE matched U+0131 and U+017F as i and s and not U+0130 \
                 or KELVIN SIGN as i and k, the reverse of DuckDB's lower (db-exec run \
                 50822841778)",
    },
    PairOverride {
        id: "hana-to-duckdb-upper-ascii-constant",
        from: Engine::Hana,
        to: Engine::DuckDb,
        construct: OverrideConstruct::Function(FnId::Upper),
        rule: OverrideRule::AllowOnly(Condition::UpperAgainstAsciiUpperConstant {
            params_ascii: true,
            declines: HANA_CASE_MAPPING,
        }),
        probes: Probes::SqlContains("upper"),
        reason: "the characters DuckDB's upper maps to ASCII (U+0131, U+017F) HANA maps \
                 alike, and every other character a case mapping, folding or NFKC takes to \
                 ASCII HANA leaves non-ASCII, in every position the comparison may take: \
                 upper(s) equals an ASCII constant on the same rows on both engines, \
                 whichever is the source",
    },
];

/// The overrides of `from` → `to`.
pub(crate) fn for_pair(from: Engine, to: Engine) -> Vec<&'static PairOverride> {
    OVERRIDES
        .iter()
        .filter(|o| o.from == from && o.to == to)
        .collect()
}

/// The probes that justify an override (`Probes`, public for the tests).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverrideProbes {
    /// These probe ids.
    Ids(Vec<&'static str>),
    /// Every probe whose SQL contains this text.
    SqlContains(&'static str),
}

/// What an override rules, without its details (public for the tests).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverrideKind {
    /// Declines the construct: its probes are all declined.
    Decline,
    /// Accepts the construct in one form only: some probes agree, some are declined.
    AllowOnly,
    /// Accepts a known difference: its probes all agree.
    AcceptedDifference,
}

/// Every override's id and probes, for the tests.
#[doc(hidden)]
pub fn __overrides() -> Vec<(&'static str, OverrideProbes)> {
    OVERRIDES
        .iter()
        .map(|o| {
            let probes = match o.probes {
                Probes::Ids(ids) => OverrideProbes::Ids(ids.to_vec()),
                Probes::SqlContains(s) => OverrideProbes::SqlContains(s),
            };
            (o.id, probes)
        })
        .collect()
}

/// Every override's id and its pair (source, target), for the tests: its probes' expectations
/// are the pair's.
#[doc(hidden)]
pub fn __override_pairs() -> Vec<(&'static str, Engine, Engine)> {
    OVERRIDES.iter().map(|o| (o.id, o.from, o.to)).collect()
}

/// Every override's id and the kind of its rule, for the tests.
#[doc(hidden)]
pub fn __override_kinds() -> Vec<(&'static str, OverrideKind)> {
    OVERRIDES
        .iter()
        .map(|o| {
            let kind = match o.rule {
                OverrideRule::Decline(_) => OverrideKind::Decline,
                OverrideRule::AllowOnly(_) => OverrideKind::AllowOnly,
                OverrideRule::AcceptedDifference(_) => OverrideKind::AcceptedDifference,
            };
            (o.id, kind)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<&str> = OVERRIDES.iter().map(|o| o.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), OVERRIDES.len());
        assert_eq!(for_pair(Engine::DuckDb, Engine::Hana).len(), 4);
        assert_eq!(for_pair(Engine::Hana, Engine::DuckDb).len(), 2);
    }

    #[test]
    fn case_mapping_keeps_its_text() {
        assert_eq!(
            CASE_MAPPING,
            "DuckDB upper or lower other than upper of text compared by =, <> or IN with ASCII \
             constants without lower-case letters (DuckDB and HANA map case differently beyond \
             ASCII)"
        );
    }
}
