//! Everything that touches polyglot-sql types. The rest of the crate sees strings only.
//!
//! # How the OHDSI pipeline hooks into polyglot
//!
//! `translate_statement` calls polyglot's own `transpile_by_name(stmt, "ohdsi", target)`, so
//! every source- and target-aware rewrite polyglot does for tsql → target still applies.
//! `"ohdsi"` is a custom read dialect based on T-SQL whose whole-tree `preprocess_fn` first
//! runs the per-target OHDSI pipeline on the freshly parsed T-SQL AST and then hands the tree
//! to polyglot's built-in T-SQL source transform (see [`ohdsi_dialect`]). The per-call
//! [`TransformCtx`] reaches that hook through a thread-local set for the duration of the call.

mod ohdsi_dialect;
pub(crate) mod transforms;

use crate::dialect::TargetDialect;
use crate::error::TranslateError;
use polyglot_sql::Expression;
use std::cell::RefCell;

/// Per-call context for OHDSI transforms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransformCtx {
    pub session_id: String,
    pub temp_prefix: String,
    pub target: TargetDialect,
}

/// One OHDSI rewrite over a whole statement tree.
pub(crate) type Transform = fn(Expression, &TransformCtx) -> polyglot_sql::Result<Expression>;

/// The OHDSI transforms for `target`, in application order.
pub(crate) fn pipeline(target: TargetDialect) -> &'static [Transform] {
    transforms::for_target(target)
}

/// The polyglot dialect name generating SQL for `t`.
pub(crate) fn polyglot_target(t: TargetDialect) -> &'static str {
    match t {
        TargetDialect::PostgreSql => "postgresql",
        TargetDialect::DuckDb | TargetDialect::TrexDb => "duckdb",
        // Only supported dialects reach the AST layer; `translate` rejects the rest.
        other => unreachable!(
            "no polyglot target for unsupported dialect {}",
            other.name()
        ),
    }
}

struct Active {
    ctx: TransformCtx,
    pipeline: &'static [Transform],
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

/// Clears the thread-local context on drop, including during unwinding.
struct ActiveGuard(Option<Active>);

impl ActiveGuard {
    fn set(ctx: &TransformCtx, pipeline: &'static [Transform]) -> Self {
        let prev = ACTIVE.with(|a| {
            a.replace(Some(Active {
                ctx: ctx.clone(),
                pipeline,
            }))
        });
        ActiveGuard(prev)
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        ACTIVE.with(|a| *a.borrow_mut() = prev);
    }
}

/// Runs the active OHDSI pipeline on `expr`. Without an active call this is the identity.
fn run_active_pipeline(expr: Expression) -> polyglot_sql::Result<Expression> {
    let active = ACTIVE.with(|a| a.borrow().as_ref().map(|a| (a.ctx.clone(), a.pipeline)));
    let Some((ctx, pipeline)) = active else {
        return Ok(expr);
    };
    pipeline.iter().try_fold(expr, |e, t| t(e, &ctx))
}

/// Translates one statement (no terminator, no hints) for `ctx.target`.
/// `statement` is the 1-based statement number used in parse errors.
pub(crate) fn translate_statement(
    stmt: &str,
    ctx: &TransformCtx,
    statement: usize,
) -> Result<String, TranslateError> {
    translate_statement_with(stmt, ctx, pipeline(ctx.target), statement)
}

pub(crate) fn translate_statement_with(
    stmt: &str,
    ctx: &TransformCtx,
    pipeline: &'static [Transform],
    statement: usize,
) -> Result<String, TranslateError> {
    let _active = ActiveGuard::set(ctx, pipeline);
    let target = polyglot_target(ctx.target);
    let first = match transpile(stmt, target) {
        Ok(sql) => return Ok(sql),
        Err(e) if is_parse_error(&e) => e,
        Err(e) => return Err(TranslateError::Engine(e.to_string())),
    };
    // Not a statement: retry as an expression fragment such as `ISNULL(a, 0)`.
    if let Ok(sql) = transpile(&format!("SELECT {stmt}"), target) {
        if let Some(fragment) = strip_select(&sql) {
            return Ok(fragment.to_string());
        }
    }
    Err(TranslateError::Parse {
        statement,
        message: first.to_string(),
    })
}

fn transpile(stmt: &str, target: &str) -> polyglot_sql::Result<String> {
    ohdsi_dialect::ensure_registered()?;
    let out = polyglot_sql::transpile_by_name(stmt, ohdsi_dialect::NAME, target)?;
    Ok(out.join(";\n"))
}

fn is_parse_error(e: &polyglot_sql::Error) -> bool {
    matches!(
        e,
        polyglot_sql::Error::Tokenize { .. }
            | polyglot_sql::Error::Parse { .. }
            | polyglot_sql::Error::Syntax { .. }
    )
}

fn strip_select(sql: &str) -> Option<&str> {
    let head = sql.get(..7)?;
    head.eq_ignore_ascii_case("SELECT ").then(|| &sql[7..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> TransformCtx {
        TransformCtx {
            session_id: "abcdefgh".into(),
            temp_prefix: String::new(),
            target: TargetDialect::DuckDb,
        }
    }

    fn rename_t(e: Expression, _: &TransformCtx) -> polyglot_sql::Result<Expression> {
        polyglot_sql::dialects::transform_recursive(e, &|n| match n {
            Expression::Table(mut t) if t.name.name == "t" => {
                t.name.name = "renamed".into();
                Ok(Expression::Table(t))
            }
            other => Ok(other),
        })
    }

    #[test]
    fn pipeline_runs_before_polyglot_rewrites() {
        static P: [Transform; 1] = [rename_t];
        let out = translate_statement_with("SELECT TOP 1 a FROM t", &ctx(), &P, 1).unwrap();
        assert_eq!(out, "SELECT a FROM renamed LIMIT 1");
        // The context is cleared after the call.
        assert!(ACTIVE.with(|a| a.borrow().is_none()));
    }

    fn boom(_: Expression, _: &TransformCtx) -> polyglot_sql::Result<Expression> {
        panic!("transform exploded")
    }

    #[test]
    fn panic_inside_polyglot_becomes_engine_error() {
        static P: [Transform; 1] = [boom];
        let c = ctx();
        let res = crate::guarded(|| translate_statement_with("SELECT 1", &c, &P, 1));
        match res {
            Err(TranslateError::Engine(m)) => assert!(m.contains("transform exploded"), "{m}"),
            other => panic!("expected Engine, got {other:?}"),
        }
        assert!(ACTIVE.with(|a| a.borrow().is_none()));
    }

    #[test]
    fn polyglot_targets() {
        assert_eq!(polyglot_target(TargetDialect::PostgreSql), "postgresql");
        assert_eq!(polyglot_target(TargetDialect::DuckDb), "duckdb");
        assert_eq!(polyglot_target(TargetDialect::TrexDb), "duckdb");
        for d in crate::supported_dialects() {
            assert!(pipeline(*d).is_empty());
        }
    }
}
