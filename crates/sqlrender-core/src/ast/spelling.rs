//! The pair's spelling: a tree the semantic pass rebuilt for the source, rewritten into the
//! target's forms of its calls and operators. One arm per pair with rewrites of its own; the
//! rest take the target dialect's own transform. Moves into the polyglot fork (PR 10).

use crate::ast::engines;
use crate::engine::Engine;
use polyglot_sql::expressions::DataType;
use polyglot_sql::{Dialect, Expression};

/// `e`, `from`'s tree, in `to`'s spelling: DuckDB to HANA through polyglot's
/// `duckdb_to_hana` rewrites (which own the HANA spelling of each call and operator), any
/// other pair through the target dialect's transform.
pub(crate) fn normalise_pair(
    e: Expression,
    from: Engine,
    to: Engine,
) -> polyglot_sql::Result<Expression> {
    match (engines::profile(from).engine, engines::profile(to).engine) {
        (Engine::DuckDb, Engine::Hana) => polyglot_sql::dialects::duckdb_to_hana(e),
        _ => Dialect::get(engines::profile(to).base).transform(e),
    }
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
