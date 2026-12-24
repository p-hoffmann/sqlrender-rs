//! What a pair of engines supports: its modes ([`Capabilities`]) and, for a pair with
//! semantics on both sides, how its derived rules judge each of a fixed list of constructs
//! ([`Construct`], [`Verdict`]).

use std::borrow::Cow;

use super::rules::pair;
use super::semantics::{ArgKind, Edge, FnId};
use super::types::{views, NType, Operand, Typed};
use super::Engine;

/// Which modes a pair of engines has.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Capabilities {
    /// Whether [`Mode::Compatible`](super::Mode::Compatible) translates (OHDSI SQL to a
    /// SqlRender dialect).
    pub compatible: bool,
    /// How [`Mode::Preserving`](super::Mode::Preserving) translates.
    pub preserving: Support,
    /// Whether [`Mode::Exact`](super::Mode::Exact) translates (with a catalog).
    pub exact: bool,
    /// How the pair's rules, derived from both engines' semantics, judge each construct of a
    /// fixed list, every value of one type on both engines (no view converts it: an `Exact`
    /// translation through a view, such as trex's HANA scan, judges its columns as the view
    /// gives them); empty for a pair without semantics on both sides.
    pub constructs: Vec<(Construct, Verdict)>,
}

/// How a pair translates in [`Mode::Preserving`](super::Mode::Preserving).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Support {
    /// Through mappings verified on both engines.
    Verified,
    /// Through polyglot's transpilation, which raises on the constructs it knows the target
    /// lacks but proves nothing.
    Polyglot,
    /// Not at all.
    No,
}

/// What a pair's rules say about a construct.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Verdict {
    /// Both engines give the same result as written.
    Agrees,
    /// Both engines give the same result once the construct is rewritten so.
    Rewrite(Rewrite),
    /// The engines may differ: declined, for the reason given.
    Declines(Cow<'static, str>),
}

impl Verdict {
    /// Whether the construct translates: as written or rewritten.
    pub fn agrees(&self) -> bool {
        matches!(self, Verdict::Agrees | Verdict::Rewrite(_))
    }
}

/// How a construct is rewritten so that both engines agree.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Rewrite {
    /// Every order item gets the source's `NULL` order (the engines' defaults differ): an
    /// explicit `NULLS FIRST` or `NULLS LAST` where the target reads one, else the target's
    /// default where it is the source's in that item's direction (declined otherwise:
    /// `Pair::nulls`).
    NullsExplicit,
    /// The target's operands are cast to this type (an integer `/` as the source divides).
    CastDst(NType),
    /// The target's result is cast to this type (`CAST(SUM(x) AS BIGINT)`).
    CastResult(NType),
    /// `avg` is written as the sum over the count, each a `DOUBLE`, as the source computes it.
    SumOverCount,
    /// The target's text is ordered in this collation (`ORDER BY s COLLATE "C"`), which orders
    /// as the source does; the `NULL`s of the item as `Pair::nulls` says.
    Collate(&'static str),
    /// A `WITH` query's or derived table's order is written again where the source keeps it.
    /// Reserved: the rules say when through a flag the walker reads, not through a verdict.
    Hoist,
}

/// A kind of value, for [`Construct`]: each stands for one type on both engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TypeClass {
    /// A 32-bit integer.
    Int,
    /// A decimal of 18 digits, 2 after the point.
    Decimal,
    /// A 64-bit float.
    Float,
    /// A text of unbounded length.
    Text,
    /// A date.
    Date,
    /// A time of day.
    Time,
    /// A timestamp with 6 fractional digits.
    Timestamp,
    /// A boolean.
    Bool,
    /// A type without known semantics.
    Opaque,
}

impl TypeClass {
    /// Every class.
    pub const ALL: [TypeClass; 9] = [
        TypeClass::Int,
        TypeClass::Decimal,
        TypeClass::Float,
        TypeClass::Text,
        TypeClass::Date,
        TypeClass::Time,
        TypeClass::Timestamp,
        TypeClass::Bool,
        TypeClass::Opaque,
    ];

    /// The class's type.
    pub fn ntype(self) -> NType {
        match self {
            TypeClass::Int => NType::Int {
                bits: 32,
                signed: true,
            },
            TypeClass::Decimal => NType::Decimal {
                precision: Some(18),
                scale: Some(2),
            },
            TypeClass::Float => NType::Float { bits: 64 },
            TypeClass::Text => NType::Text {
                max_units: None,
                fixed: false,
            },
            TypeClass::Date => NType::Date,
            TypeClass::Time => NType::Time,
            TypeClass::Timestamp => NType::Timestamp { frac_digits: 6 },
            TypeClass::Bool => NType::Bool,
            TypeClass::Opaque => NType::Opaque("BLOB".to_string()),
        }
    }
}

/// A construct whose translation a pair's rules judge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Construct {
    /// `a = b` of the two classes.
    Compare(TypeClass, TypeClass),
    /// `GROUP BY`, `DISTINCT` and `PARTITION BY` of the class.
    Group(TypeClass),
    /// `ORDER BY` of the class.
    Order(TypeClass),
    /// A call of the function, on arguments of the kinds the source engine's fact gives.
    Function(FnId),
}

/// Every function the constructs list.
const FUNCTIONS: [FnId; 24] = [
    FnId::Count,
    FnId::CountDistinct,
    FnId::Sum,
    FnId::Avg,
    FnId::Min,
    FnId::Max,
    FnId::Trim,
    FnId::Upper,
    FnId::Lower,
    FnId::Year,
    FnId::Month,
    FnId::Day,
    FnId::DateTrunc,
    FnId::DateDiff,
    FnId::RegexpMatch,
    FnId::RowNumber,
    FnId::Rank,
    FnId::DenseRank,
    FnId::Coalesce,
    FnId::CurrentDate,
    FnId::Length,
    FnId::Substring,
    FnId::Replace,
    FnId::Concat,
];

/// How the derived rules of `from` → `to` judge each construct: comparisons of every two
/// classes, grouping and ordering of each, and a call of each function, every value of one
/// type on both engines ([`views::NATIVE`]). Empty for a pair without semantics on both sides.
pub(crate) fn constructs(from: Engine, to: Engine) -> Vec<(Construct, Verdict)> {
    let Some(pair) = pair(from, to, &views::NATIVE) else {
        return Vec::new();
    };
    let operand = |c: TypeClass| {
        let n = c.ntype();
        Operand::Typed(Typed {
            src: n.clone(),
            dst: n,
            cast_dst: None,
        })
    };
    let mut out = Vec::new();
    for a in TypeClass::ALL {
        for b in TypeClass::ALL {
            out.push((
                Construct::Compare(a, b),
                pair.compare(&operand(a), &operand(b)),
            ));
        }
    }
    for c in TypeClass::ALL {
        out.push((Construct::Group(c), pair.groups(&operand(c))));
        out.push((Construct::Order(c), pair.orders(&operand(c))));
    }
    for f in FUNCTIONS {
        let fact = pair.from.functions.iter().find(|fact| fact.id == f);
        let args: Vec<Operand> = fact
            .map(|fact| {
                fact.args
                    .iter()
                    .filter_map(|kind| match kind {
                        ArgKind::Any | ArgKind::Integer => Some(operand(TypeClass::Int)),
                        ArgKind::Text => Some(operand(TypeClass::Text)),
                        ArgKind::Date => Some(operand(TypeClass::Date)),
                        ArgKind::Unit | ArgKind::Pattern | ArgKind::Options => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let unit = fact.and_then(|fact| {
            fact.edges.iter().find_map(|e| match e {
                Edge::Units(units) => units.first().copied(),
                _ => None,
            })
        });
        out.push((Construct::Function(f), pair.function(f, &args, unit)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_of_a_pair_without_semantics_are_empty() {
        assert!(constructs(Engine::Snowflake, Engine::Hana).is_empty());
        #[cfg(all(feature = "engine-postgresql", feature = "engine-hana"))]
        assert!(!constructs(Engine::PostgreSql, Engine::Hana).is_empty());
        assert!(constructs(Engine::DuckDb, Engine::Snowflake).is_empty());
        #[cfg(all(feature = "engine-duckdb", feature = "engine-hana"))]
        assert!(!constructs(Engine::DuckDb, Engine::Hana).is_empty());
    }

    #[cfg(all(feature = "exact", feature = "engine-duckdb", feature = "engine-hana"))]
    #[test]
    fn capabilities_duckdb_hana() {
        let caps = super::super::capabilities(Engine::DuckDb, Engine::Hana);
        assert!(caps.exact);
        assert!(!caps.compatible);
        let verdict = |c: Construct| {
            caps.constructs
                .iter()
                .find(|(k, _)| *k == c)
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| panic!("{c:?} not listed"))
        };
        assert!(matches!(
            verdict(Construct::Order(TypeClass::Text)),
            Verdict::Declines(_)
        ));
        assert!(matches!(
            verdict(Construct::Function(FnId::Lower)),
            Verdict::Declines(_)
        ));
        assert_eq!(
            verdict(Construct::Compare(TypeClass::Int, TypeClass::Float)),
            Verdict::Agrees
        );
        assert_eq!(
            verdict(Construct::Order(TypeClass::Int)),
            Verdict::Rewrite(Rewrite::NullsExplicit)
        );
        assert!(matches!(
            verdict(Construct::Compare(TypeClass::Float, TypeClass::Decimal)),
            Verdict::Declines(_)
        ));
        assert!(caps
            .constructs
            .iter()
            .any(|(c, _)| *c == Construct::Function(FnId::Concat)));
    }
}
