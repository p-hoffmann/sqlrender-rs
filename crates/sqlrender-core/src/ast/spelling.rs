//! The pair's spelling: a tree the semantic pass rebuilt for the source, rewritten into the
//! target's forms of its calls and operators. One arm per pair with rewrites of its own; the
//! rest take the target dialect's own transform. Moves into the polyglot fork (PR 10).

use crate::ast::engines;
use crate::engine::Engine;
use polyglot_sql::expressions::{DataType, DateTimeField, ExtractFunc, HanaDataType};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, Expression};

/// `e`, `from`'s tree, in `to`'s spelling: DuckDB to HANA through polyglot's
/// `duckdb_to_hana` rewrites (which own the HANA spelling of each call and operator), any
/// other pair through the target dialect's transform; to PostgreSQL, which has no `year`,
/// `month` or `day`, each written `EXTRACT(… FROM d)` first ([`date_parts_extracted`]); to
/// HANA from another source, each `CAST` to a common type HANA's writer takes only in HANA's
/// own spelling written so first ([`hana_casts`]).
pub(crate) fn normalise_pair(
    e: Expression,
    from: Engine,
    to: Engine,
) -> polyglot_sql::Result<Expression> {
    match (engines::profile(from).engine, engines::profile(to).engine) {
        (Engine::DuckDb, Engine::Hana) => polyglot_sql::dialects::duckdb_to_hana(e),
        (_, Engine::PostgreSql) => {
            Dialect::get(engines::profile(to).base).transform(date_parts_extracted(e)?)
        }
        (_, Engine::Hana) => Dialect::get(engines::profile(to).base).transform(hana_casts(e)?),
        _ => Dialect::get(engines::profile(to).base).transform(e),
    }
}

/// `e` with each `CAST` to `SMALLINT`, `INTEGER` or `BIGINT` written as HANA's type of that
/// name (HANA's writer refuses a common integer type, whose conversion it cannot know), and
/// each to unbounded text as `NVARCHAR(5000)` (HANA's writer gives it as `TEXT`, a large
/// object; `NVARCHAR(5000)` is HANA's text of a parameter, `ParamSyntax::text_cast`, and what
/// polyglot's `duckdb_to_hana` writes for a DuckDB `VARCHAR`). The walker has judged each cast
/// by the pair's rules; this only spells the type.
fn hana_casts(e: Expression) -> polyglot_sql::Result<Expression> {
    let hana = |name: &str, parameters: Vec<u32>| DataType::Hana {
        hana_type: HanaDataType {
            name: name.to_string(),
            parameters,
        },
    };
    transform_all(e, &|node| {
        Ok(match node {
            Expression::Cast(mut c) => {
                let to = match &c.to {
                    DataType::VarChar { length: None, .. }
                    | DataType::String { length: None }
                    | DataType::Text => Some(hana("NVARCHAR", vec![5000])),
                    DataType::SmallInt { length: None } => Some(hana("SMALLINT", Vec::new())),
                    DataType::Int { length: None, .. } => Some(hana("INTEGER", Vec::new())),
                    DataType::BigInt { length: None } => Some(hana("BIGINT", Vec::new())),
                    _ => None,
                };
                if let Some(to) = to {
                    c.to = to;
                }
                c.double_colon_syntax = false;
                Expression::Cast(c)
            }
            other => other,
        })
    })
}

/// `e` with every `year(d)`, `month(d)` and `day(d)` written `EXTRACT(YEAR | MONTH | DAY FROM
/// d)` (PostgreSQL's spelling; its result type is the pair's rule's, `Rewrite::CastResult`).
fn date_parts_extracted(e: Expression) -> polyglot_sql::Result<Expression> {
    let extract = |this: Expression, field: DateTimeField| {
        Expression::Extract(Box::new(ExtractFunc { this, field }))
    };
    transform_all(e, &|node| {
        Ok(match node {
            Expression::Year(f) => extract(f.this, DateTimeField::Year),
            Expression::Month(f) => extract(f.this, DateTimeField::Month),
            Expression::Day(f) => extract(f.this, DateTimeField::Day),
            other => other,
        })
    })
}

/// A type polyglot keeps in an engine's own spelling, having no common type for it (a HANA
/// `INT`, `TINYINT` or `NVARCHAR(5000)` as HANA's reader gives them): its name and its
/// parameters (sizes). `None` for a common type (`DataType::Int`, `VarChar`, …).
pub(crate) fn engine_type(t: &DataType) -> Option<(&str, &[u32])> {
    match t {
        DataType::Hana { hana_type } => {
            Some((hana_type.name.as_str(), hana_type.parameters.as_slice()))
        }
        _ => None,
    }
}
