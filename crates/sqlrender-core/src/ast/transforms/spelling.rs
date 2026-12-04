//! Target side: SqlRender's spelling where polyglot's tsql → target passes respell what the
//! source transforms built.
//!
//! - A cast built with a pinned type name (see `build::cast`) gets that name back:
//!   polyglot turns `REAL` into `DOUBLE PRECISION` and `NUMERIC` into `DECIMAL` on
//!   PostgreSQL, which SqlRender keeps as written.

use crate::ast::TransformCtx;
use polyglot_sql::dialects::transform_recursive;
use polyglot_sql::expressions::DataType;
use polyglot_sql::Expression;

pub(crate) fn rewrite(e: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_recursive(e, &|n| match n {
        Expression::Cast(mut c) => {
            if let Some(pinned @ DataType::Custom { .. }) = &c.inferred_type {
                c.to = pinned.clone();
            }
            Ok(Expression::Cast(c))
        }
        other => Ok(other),
    })
}
