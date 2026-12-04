//! Everything that touches polyglot-sql types. The rest of the crate sees strings only.
//!
//! # How the OHDSI pipeline hooks into polyglot
//!
//! `translate_statement` calls polyglot's own `transpile_by_name(stmt, "ohdsi", target)`, so
//! every source- and target-aware rewrite polyglot does for tsql → target still applies.
//! There are two hook points, both custom polyglot dialects (see [`ohdsi_dialect`]):
//!
//! 1. **Source side.** `"ohdsi"` is a read dialect based on T-SQL whose whole-tree
//!    `preprocess_fn` first runs the per-target *source* transforms on the freshly parsed
//!    T-SQL AST and then hands the tree to polyglot's built-in T-SQL source transform. Most
//!    OHDSI rules live here: they see T-SQL as written (`DATEADD(day, 1, a)` is still a call).
//! 2. **Target side.** `"ohdsi-duckdb"` / `"ohdsi-postgresql"` are write dialects based on the
//!    built-in ones. Their `preprocess_fn` runs polyglot's built-in target transform and then
//!    the per-target *target* transforms, so these see the tree exactly as the generator
//!    will. They exist for output polyglot's tsql → target pass would otherwise rewrite again
//!    (e.g. it turns `CEILING` into `CEIL` and adds `NULLS FIRST` to every `ORDER BY`). The
//!    write dialects also adjust a few generator settings to SqlRender's spelling, e.g.
//!    function names keep the case they are written in.
//!
//! Before either, a statement the target needs as several statements (DuckDB's one change per
//! `ALTER TABLE`) is expanded on its parse tree and each part translated on its own (see
//! [`transforms::expand`]).
//!
//! The per-call [`TransformCtx`] and [`Pipeline`] reach both hooks through a thread-local set
//! for the duration of the call.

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
    /// The text of the statement being translated; set per statement by
    /// [`translate_statement_with`]. Lets a transform read tokens polyglot keeps only as text.
    pub statement: String,
}

/// One OHDSI rewrite over a whole statement tree.
pub(crate) type Transform = fn(Expression, &TransformCtx) -> polyglot_sql::Result<Expression>;

/// Which OHDSI transforms run for one call, and through which write dialect.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pipeline {
    /// Run on the parsed T-SQL AST, before polyglot's own rewrites, in order.
    pub source: &'static [Transform],
    /// Run after polyglot's cross-dialect normalisation, before the target dialect's own
    /// transform (which can move nodes, e.g. `WITHIN GROUP` orderings into a DuckDB call's
    /// argument list), in order.
    pub pre_target: &'static [Transform],
    /// Run after polyglot's tsql → target rewrites, right before generation, in order.
    pub target: &'static [Transform],
    /// Generate through the OHDSI write dialect (target hook + SqlRender generator settings).
    /// `false` means polyglot's built-in write dialect, which never runs `target`.
    pub ohdsi_writer: bool,
}

impl Pipeline {
    /// No OHDSI transforms and polyglot's own write dialect: plain tsql → target.
    pub(crate) const EMPTY: Pipeline = Pipeline {
        source: &[],
        pre_target: &[],
        target: &[],
        ohdsi_writer: false,
    };
}

/// The OHDSI pipeline for `target`.
pub(crate) fn pipeline(target: TargetDialect) -> Pipeline {
    Pipeline {
        source: transforms::source_for(target),
        pre_target: transforms::pre_target_for(target),
        target: transforms::target_for(target),
        ohdsi_writer: true,
    }
}

/// The polyglot write dialect for `t`: OHDSI's own (`ohdsi == true`) or the built-in one.
pub(crate) fn polyglot_target(t: TargetDialect, ohdsi: bool) -> &'static str {
    match (t, ohdsi) {
        (TargetDialect::PostgreSql, false) => "postgresql",
        (TargetDialect::PostgreSql, true) => ohdsi_dialect::POSTGRESQL_WRITER,
        (TargetDialect::DuckDb | TargetDialect::TrexDb, false) => "duckdb",
        (TargetDialect::DuckDb | TargetDialect::TrexDb, true) => ohdsi_dialect::DUCKDB_WRITER,
        // Only supported dialects reach the AST layer; `translate` rejects the rest.
        (other, _) => unreachable!(
            "no polyglot target for unsupported dialect {}",
            other.name()
        ),
    }
}

struct Active {
    ctx: TransformCtx,
    pipeline: Pipeline,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

/// Clears the thread-local context on drop, including during unwinding.
struct ActiveGuard(Option<Active>);

impl ActiveGuard {
    fn set(ctx: &TransformCtx, pipeline: Pipeline) -> Self {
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

/// Which half of the active pipeline to run.
#[derive(Debug, Clone, Copy)]
enum Side {
    Source,
    PreTarget,
    Target,
}

/// Runs one side of the active OHDSI pipeline on `expr`. Without an active call this is the
/// identity.
fn run_active(side: Side, expr: Expression) -> polyglot_sql::Result<Expression> {
    let active = ACTIVE.with(|a| a.borrow().as_ref().map(|a| (a.ctx.clone(), a.pipeline)));
    let Some((ctx, pipeline)) = active else {
        return Ok(expr);
    };
    let transforms = match side {
        Side::Source => pipeline.source,
        Side::PreTarget => pipeline.pre_target,
        Side::Target => pipeline.target,
    };
    transforms.iter().try_fold(expr, |e, t| t(e, &ctx))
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
    pipeline: Pipeline,
    statement: usize,
) -> Result<String, TranslateError> {
    if pipeline.ohdsi_writer {
        if let Some(parts) = transforms::expand::expand(stmt, ctx) {
            let out = parts
                .iter()
                .map(|p| translate_statement_with(p, ctx, pipeline, statement))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(out.join(transforms::expand::PART_SEPARATOR));
        }
    }
    let ctx = &TransformCtx {
        statement: stmt.to_string(),
        ..ctx.clone()
    };
    let _active = ActiveGuard::set(ctx, pipeline);
    let target = polyglot_target(ctx.target, pipeline.ohdsi_writer);
    let first = match transpile(stmt, target) {
        Ok(sql) => return Ok(sql),
        Err(e) if is_parse_error(&e) => e,
        Err(e) => return Err(engine_error(&e)),
    };
    // Not a statement: retry as an expression fragment such as `ISNULL(a, 0)`.
    let wrapped = format!("SELECT {stmt}");
    if is_fragment(&wrapped) {
        if let Ok(sql) = transpile(&wrapped, target) {
            if let Some(fragment) = strip_select(&sql) {
                return Ok(fragment.to_string());
            }
        }
    }
    Err(TranslateError::Parse {
        statement,
        message: first.to_string(),
    })
}

/// General sqlglot-style transpile between two polyglot dialect names (plus `"ohdsi"` as a
/// read dialect). See [`crate::transpile`] for the contract.
pub(crate) fn transpile_general(
    sql: &str,
    read: &str,
    write: &str,
) -> Result<Vec<String>, TranslateError> {
    use polyglot_sql::Dialect;
    let is_ohdsi = read.eq_ignore_ascii_case(ohdsi_dialect::NAME);
    for name in [read, write] {
        if name.eq_ignore_ascii_case(ohdsi_dialect::NAME) && name != read {
            return Err(TranslateError::UnknownDialect(name.to_string()));
        }
        if !name.eq_ignore_ascii_case(ohdsi_dialect::NAME) && Dialect::get_by_name(name).is_none() {
            return Err(TranslateError::UnknownDialect(name.to_string()));
        }
    }
    let engine = |e: polyglot_sql::Error| {
        if is_parse_error(&e) {
            TranslateError::Parse {
                statement: 1,
                message: e.to_string(),
            }
        } else {
            engine_error(&e)
        }
    };
    ohdsi_dialect::ensure_registered().map_err(engine)?;
    if !is_ohdsi {
        return polyglot_sql::transpile_by_name(sql, read, write).map_err(engine);
    }
    // read == "ohdsi": run the OHDSI pipeline for the SqlRender target `write` names.
    let target = TargetDialect::from_name(write)?;
    if !crate::supported_dialects().contains(&target) {
        return Err(TranslateError::UnsupportedDialect(
            target.name().to_string(),
        ));
    }
    let ctx = TransformCtx {
        session_id: crate::global_session_id().to_string(),
        temp_prefix: String::new(),
        target,
        statement: sql.to_string(),
    };
    let _active = ActiveGuard::set(&ctx, pipeline(target));
    transpile_ohdsi(sql, polyglot_target(target, true)).map_err(engine)
}

fn transpile(stmt: &str, target: &str) -> polyglot_sql::Result<String> {
    let out = transpile_ohdsi(stmt, target)?;
    Ok(out.join(";\n"))
}

/// The AST depth limit for OHDSI SQL. polyglot's default (512) stops a left-deep chain of
/// 513 `UNION`s, which generated OHDSI SQL (one branch per concept set or analysis)
/// reaches; polyglot itself allows 4096 for ClickHouse. Its traversals and the parser are
/// stack-safe at that depth (`stacker` feature).
const MAX_AST_DEPTH: usize = 4096;

/// polyglot's complexity guard with [`MAX_AST_DEPTH`].
fn complexity_guard() -> polyglot_sql::ComplexityGuardOptions {
    polyglot_sql::ComplexityGuardOptions {
        max_ast_depth: Some(MAX_AST_DEPTH),
        ..Default::default()
    }
}

/// `polyglot_sql::transpile_by_name(sql, "ohdsi", target)` under [`complexity_guard`].
fn transpile_ohdsi(sql: &str, target: &str) -> polyglot_sql::Result<Vec<String>> {
    ohdsi_dialect::ensure_registered()?;
    let opts = polyglot_sql::TranspileOptions::default().with_complexity_guard(complexity_guard());
    polyglot_sql::transpile_with_by_name(sql, ohdsi_dialect::NAME, target, &opts)
}

/// `polyglot_sql::parse_by_name(sql, dialect)` under [`complexity_guard`].
pub(crate) fn parse(sql: &str, dialect: &str) -> polyglot_sql::Result<Vec<Expression>> {
    ohdsi_dialect::ensure_registered()?;
    let d = polyglot_sql::Dialect::get_by_name(dialect).ok_or_else(|| {
        polyglot_sql::Error::Internal(format!("dialect {dialect} is not registered"))
    })?;
    d.parse_with_options(
        sql,
        &polyglot_sql::ParseOptions {
            complexity_guard: Some(complexity_guard()),
        },
    )
}

/// A syntax error in the input. polyglot reports its complexity limits (`E_GUARD_…`) as
/// parse errors too; those are not syntax errors (see [`to_error`]).
fn is_parse_error(e: &polyglot_sql::Error) -> bool {
    match e {
        polyglot_sql::Error::Parse { message, .. } => !is_guard_error(message),
        polyglot_sql::Error::Tokenize { .. } | polyglot_sql::Error::Syntax { .. } => true,
        _ => false,
    }
}

fn is_guard_error(message: &str) -> bool {
    message.starts_with("E_GUARD_")
}

/// A non-syntax polyglot error as [`TranslateError::Engine`]; a complexity limit says so.
fn engine_error(e: &polyglot_sql::Error) -> TranslateError {
    match e {
        polyglot_sql::Error::Parse { message, .. } if is_guard_error(message) => {
            TranslateError::Engine(format!(
                "statement exceeds the SQL engine's complexity limits: {message}"
            ))
        }
        other => TranslateError::Engine(other.to_string()),
    }
}

/// Whether `wrapped` (`SELECT <stmt>`) reads as a single expression fragment: one projection
/// that is not an alias written without `AS`, and no clause at all. Otherwise the `SELECT`
/// retry would turn broken statements into confident garbage (`SELEC a FROM t` read as
/// `SELECT SELEC AS a FROM t`).
fn is_fragment(wrapped: &str) -> bool {
    let Ok(mut parsed) = parse(wrapped, ohdsi_dialect::NAME) else {
        return false;
    };
    let (1, Some(Expression::Select(s))) = (parsed.len(), parsed.pop()) else {
        return false;
    };
    let implicit_alias =
        matches!(&s.expressions[..], [Expression::Alias(a)] if !a.alias_explicit_as);
    s.expressions.len() == 1
        && !implicit_alias
        && s.from.is_none()
        && s.joins.is_empty()
        && s.where_clause.is_none()
        && s.group_by.is_none()
        && s.having.is_none()
        && s.qualify.is_none()
        && s.order_by.is_none()
        && s.limit.is_none()
        && s.offset.is_none()
        && s.fetch.is_none()
        && s.top.is_none()
        && s.into.is_none()
        && s.with.is_none()
        && !s.distinct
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
            statement: String::new(),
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

    fn source_only(source: &'static [Transform]) -> Pipeline {
        Pipeline {
            source,
            ..Pipeline::EMPTY
        }
    }

    #[test]
    fn source_pipeline_runs_before_polyglot_rewrites() {
        static P: [Transform; 1] = [rename_t];
        let out =
            translate_statement_with("SELECT TOP 1 a FROM t", &ctx(), source_only(&P), 1).unwrap();
        assert_eq!(out, "SELECT a FROM renamed LIMIT 1");
        // The context is cleared after the call.
        assert!(ACTIVE.with(|a| a.borrow().is_none()));
    }

    /// Replaces every `CEIL` node (polyglot's rewrite of T-SQL `CEILING`) with a call `FLOOR`.
    fn ceil_to_floor(e: Expression, _: &TransformCtx) -> polyglot_sql::Result<Expression> {
        polyglot_sql::dialects::transform_recursive(e, &|n| match n {
            Expression::Ceil(c) => Ok(Expression::Function(Box::new(
                polyglot_sql::expressions::Function::new("FLOOR", vec![c.this]),
            ))),
            other => Ok(other),
        })
    }

    #[test]
    fn target_pipeline_runs_after_polyglot_rewrites() {
        static P: [Transform; 1] = [ceil_to_floor];
        let pipe = Pipeline {
            target: &P,
            ohdsi_writer: true,
            ..Pipeline::EMPTY
        };
        // The source side sees a T-SQL call `CEILING`, the target side polyglot's `CEIL`.
        let out = translate_statement_with("SELECT CEILING(a)", &ctx(), pipe, 1).unwrap();
        assert_eq!(out, "SELECT FLOOR(a)");
        // The target pipeline needs the OHDSI write dialect.
        let plain = Pipeline {
            ohdsi_writer: false,
            ..pipe
        };
        let out = translate_statement_with("SELECT CEILING(a)", &ctx(), plain, 1).unwrap();
        assert_eq!(out, "SELECT CEIL(a)");
    }

    #[test]
    fn ohdsi_writer_keeps_function_name_case() {
        let pipe = Pipeline {
            ohdsi_writer: true,
            ..Pipeline::EMPTY
        };
        let out = translate_statement_with("SELECT my_udf(a), Count(*)", &ctx(), pipe, 1).unwrap();
        assert_eq!(out, "SELECT my_udf(a), Count(*)");
    }

    fn boom(_: Expression, _: &TransformCtx) -> polyglot_sql::Result<Expression> {
        panic!("transform exploded")
    }

    #[test]
    fn panic_inside_polyglot_becomes_engine_error() {
        static P: [Transform; 1] = [boom];
        let c = ctx();
        for pipe in [
            source_only(&P),
            Pipeline {
                target: &P,
                ohdsi_writer: true,
                ..Pipeline::EMPTY
            },
        ] {
            let res = crate::guarded(|| translate_statement_with("SELECT 1", &c, pipe, 1));
            match res {
                Err(TranslateError::Engine(m)) => assert!(m.contains("transform exploded"), "{m}"),
                other => panic!("expected Engine, got {other:?}"),
            }
            assert!(ACTIVE.with(|a| a.borrow().is_none()));
        }
    }

    #[test]
    fn polyglot_targets() {
        assert_eq!(
            polyglot_target(TargetDialect::PostgreSql, false),
            "postgresql"
        );
        assert_eq!(polyglot_target(TargetDialect::DuckDb, false), "duckdb");
        assert_eq!(polyglot_target(TargetDialect::TrexDb, false), "duckdb");
        assert_eq!(
            polyglot_target(TargetDialect::PostgreSql, true),
            "ohdsi-postgresql"
        );
        assert_eq!(polyglot_target(TargetDialect::DuckDb, true), "ohdsi-duckdb");
        assert_eq!(polyglot_target(TargetDialect::TrexDb, true), "ohdsi-duckdb");
        for d in crate::supported_dialects() {
            assert!(pipeline(*d).ohdsi_writer);
        }
    }
}
