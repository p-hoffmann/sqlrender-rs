//! The `"ohdsi"` read dialect: T-SQL plus the OHDSI pipeline hook.
//!
//! A custom dialect's `preprocess_fn` replaces the base dialect's preprocessing and its
//! `transform_fn` replaces the base per-node transform. polyglot runs both only in the
//! source-side step of `transpile` (`preprocess` then a recursive `transform`), before its
//! cross-dialect normalisation and the target dialect's own transform. So:
//!
//! - `preprocess_fn` = OHDSI pipeline, then `Dialect::get(TSQL).transform` (T-SQL's full
//!   built-in preprocess + per-node transform);
//! - `transform_fn` = identity, so T-SQL's per-node transform is not applied twice.
//!
//! One fixed step sits between the two: [`protect_params`] turns unrendered SqlRender
//! parameters (`@name`, parsed as a column) into `@`-style parameters, so targets that give
//! `@` another meaning (DuckDB's `@x` is `ABS(x)`) still emit `@name`.
//!
//! For SQL without `@name` columns and with an empty pipeline this is exactly the built-in
//! tsql source step, which the `empty_pipeline_matches_polyglot_transpile` test pins.

use polyglot_sql::dialects::transform_recursive;
use polyglot_sql::expressions::{Parameter, ParameterStyle};
use polyglot_sql::{CustomDialectBuilder, Dialect, DialectType, Expression};
use std::sync::OnceLock;

pub(super) const NAME: &str = "ohdsi";

/// Registers `"ohdsi"` once per process. A failed registration (e.g. the name is already
/// taken in this process) is reported on every call instead of panicking.
pub(super) fn ensure_registered() -> polyglot_sql::Result<()> {
    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            CustomDialectBuilder::new(NAME)
                .based_on(DialectType::TSQL)
                .preprocess_fn(|expr| {
                    let expr = super::run_active_pipeline(expr)?;
                    let expr = protect_params(expr)?;
                    Dialect::get(DialectType::TSQL).transform(expr)
                })
                .transform_fn(Ok)
                .register()
                .map_err(|e| e.to_string())
        })
        .clone()
        .map_err(polyglot_sql::Error::Internal)
}

/// `@name` columns (unrendered SqlRender parameters) become `@`-style parameters.
fn protect_params(expr: Expression) -> polyglot_sql::Result<Expression> {
    transform_recursive(expr, &|e| match e {
        Expression::Column(c) if c.table.is_none() && c.name.name.starts_with('@') => {
            Ok(Expression::Parameter(Box::new(Parameter {
                name: Some(c.name.name[1..].to_string()),
                index: None,
                style: ParameterStyle::At,
                quoted: false,
                string_quoted: false,
                expression: None,
            })))
        }
        other => Ok(other),
    })
}
