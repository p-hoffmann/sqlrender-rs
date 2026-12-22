//! The HANA read path's tree and output side: the parameters
//! [`protect`](super::protect::protect) wrote, bound in the requested style, placeholder
//! markers turned back into `$$NAME$$`, and the output's `?` checked (see
//! [`hana_dialect`](crate::ast::hana_dialect)).

use super::protect::{char_offsets, PLACEHOLDER_MARK};
use crate::ast::TransformCtx;
use crate::dialect::TargetDialect;
use crate::options::{ParamStyle, ParamType};
use polyglot_sql::expressions::{
    Cast, DataType, Identifier, Parameter, ParameterStyle, Placeholder, TableRef,
};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, Expression};
use std::cell::RefCell;

/// `out` with each `?n` (see [`parameter`]) written as `?`, read on the tokens of the
/// target's tokenizer, so literals and quoted names are not touched. The parameters must be
/// `?<first + 1>` … `?<first + count>`, each once and in that order: values are bound by
/// position, so anything else would bind them wrongly.
pub(crate) fn question_marks(
    out: String,
    first: usize,
    count: usize,
    target: TargetDialect,
) -> polyglot_sql::Result<String> {
    if count == 0 {
        return Ok(out);
    }
    let tokens = Dialect::get(crate::ast::profile::profile(target).base).tokenize(&out)?;
    let offsets = char_offsets(&out);
    let span =
        |t: &polyglot_sql::Token| Some((*offsets.get(t.span.start)?, *offsets.get(t.span.end)?));
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<usize>().ok())
            .flatten()
    };
    // (start, end, n) of each `?n`; a tokenizer reads it as one token or as `?` and a number.
    let mut found = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let Some((start, end)) = span(&tokens[i]) else {
            i += 1;
            continue;
        };
        match out[start..end].strip_prefix('?') {
            Some("") => {
                let next = tokens
                    .get(i + 1)
                    .filter(|n| n.span.start == tokens[i].span.end);
                match next.and_then(&span) {
                    Some((s, e)) if number(&out[s..e]).is_some() => {
                        found.push((start, e, number(&out[s..e])));
                        i += 1;
                    }
                    _ => found.push((start, end, None)),
                }
            }
            Some(digits) if number(digits).is_some() => found.push((start, end, number(digits))),
            _ => {}
        }
        i += 1;
    }
    let in_order = found.len() == count
        && found
            .iter()
            .enumerate()
            .all(|(k, &(_, _, n))| n == Some(first + k + 1));
    if !in_order {
        return Err(polyglot_sql::Error::unsupported(
            "`?` parameters reordered or repeated by the translation (bind with ParamStyle::Dollar)",
            target.name(),
        ));
    }
    let mut written = String::with_capacity(out.len());
    let mut copied = 0;
    for &(start, end, _) in &found {
        written.push_str(&out[copied..start]);
        written.push('?');
        copied = end;
    }
    written.push_str(&out[copied..]);
    Ok(written)
}

/// How the parameters of the statement being translated are written.
#[derive(Clone)]
pub(crate) struct Binding {
    pub(crate) style: ParamStyle,
    pub(crate) types: Vec<ParamType>,
}

thread_local! {
    static BINDING: RefCell<Option<Binding>> = const { RefCell::new(None) };
}

/// Restores the previous [`BINDING`] on drop, including during unwinding.
pub(crate) struct BindingGuard(Option<Binding>);

impl BindingGuard {
    pub(crate) fn set(binding: Binding) -> Self {
        BindingGuard(BINDING.with(|b| b.replace(Some(binding))))
    }
}

impl Drop for BindingGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        BINDING.with(|b| *b.borrow_mut() = prev);
    }
}

/// Every `$n` [`protect`](super::protect::protect) wrote: `?n` or `$n` as
/// [`Binding::style`] says, cast to `DATE` or `TIMESTAMP` when the `n`-th type is one. Runs
/// before the target's own transform, so the target spells the type.
pub(crate) fn bind(expr: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    let Some(binding) = BINDING.with(|b| b.borrow().clone()) else {
        return Ok(expr);
    };
    transform_all(expr, &|e| {
        Ok(match protected_index(&e) {
            Some(n) => parameter(n, &binding),
            None => e,
        })
    })
}

/// `n` of a parameter `$n` from [`protect`](super::protect::protect). The parser reads `$n`
/// as a numbered parameter, or, where it expects a placeholder, as a named one called `n`.
pub(crate) fn protected_index(e: &Expression) -> Option<u32> {
    let Expression::Parameter(p) = e else {
        return None;
    };
    match (p.style, p.index, p.name.as_deref()) {
        (ParameterStyle::Dollar, Some(n), None) => Some(n),
        (ParameterStyle::Colon, None, Some(name))
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) =>
        {
            name.parse().ok()
        }
        _ => None,
    }
}

pub(crate) fn parameter(n: u32, binding: &Binding) -> Expression {
    let this = match binding.style {
        // `?n`, made plain `?` after generation by [`question_marks`].
        ParamStyle::Question => Expression::Placeholder(Placeholder { index: Some(n) }),
        ParamStyle::Dollar => Expression::Parameter(Box::new(Parameter {
            name: None,
            index: Some(n),
            style: ParameterStyle::Dollar,
            quoted: false,
            string_quoted: false,
            expression: None,
        })),
    };
    let ty = n
        .checked_sub(1)
        .and_then(|i| binding.types.get(i as usize))
        .copied()
        .unwrap_or_default();
    let to = match ty {
        ParamType::Date => DataType::Date,
        ParamType::Timestamp => DataType::Timestamp {
            precision: None,
            timezone: false,
        },
        // A cast of a binary value would read its bytes as text.
        ParamType::Text | ParamType::Number | ParamType::Binary => return this,
    };
    Expression::Cast(Box::new(Cast {
        this,
        to,
        trailing_comments: Vec::new(),
        double_colon_syntax: false,
        format: None,
        default: None,
        inferred_type: None,
    }))
}

/// Every [`PLACEHOLDER_MARK`] identifier in a table, column or function name becomes the
/// unquoted `$$NAME$$`. Runs right before generation, so no target pass sees the name.
pub(crate) fn unprotect(expr: Expression, _ctx: &TransformCtx) -> polyglot_sql::Result<Expression> {
    transform_all(expr, &|mut e| {
        match &mut e {
            Expression::Identifier(id) => unmark(id),
            Expression::Column(c) => {
                unmark(&mut c.name);
                if let Some(t) = &mut c.table {
                    unmark(t);
                }
            }
            Expression::Dot(d) => unmark(&mut d.field),
            Expression::Function(f) => f.qualified_name.iter_mut().for_each(unmark),
            Expression::Table(t) => unmark_table(t),
            Expression::Insert(i) => unmark_table(&mut i.table),
            Expression::Upsert(u) => unmark_table(&mut u.table),
            Expression::Update(u) => {
                unmark_table(&mut u.table);
                u.extra_tables.iter_mut().for_each(unmark_table);
            }
            Expression::Delete(d) => {
                unmark_table(&mut d.table);
                d.using.iter_mut().for_each(unmark_table);
                d.tables.iter_mut().for_each(unmark_table);
            }
            Expression::CreateTable(c) => {
                unmark_table(&mut c.name);
                if let Some(t) = &mut c.clone_source {
                    unmark_table(t);
                }
            }
            Expression::DropTable(d) => d.names.iter_mut().for_each(unmark_table),
            _ => {}
        }
        Ok(e)
    })
}

pub(crate) fn unmark_table(t: &mut TableRef) {
    unmark(&mut t.name);
    for id in [&mut t.schema, &mut t.catalog].into_iter().flatten() {
        unmark(id);
    }
}

pub(crate) fn unmark(id: &mut Identifier) {
    if id.quoted {
        if let Some(name) = id.name.strip_prefix(PLACEHOLDER_MARK) {
            id.name = format!("$${name}$$");
            id.quoted = false;
        }
    }
}

/// `out`, unless a placeholder without a value sits where [`unprotect`] does not look: then
/// it would be printed as a quoted name, not as written.
pub(crate) fn kept_every_placeholder(
    out: String,
    target: TargetDialect,
) -> polyglot_sql::Result<String> {
    match out.find(PLACEHOLDER_MARK) {
        None => Ok(out),
        Some(i) => {
            let name: String = out[i + PLACEHOLDER_MARK.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            Err(polyglot_sql::Error::unsupported(
                format!("schema placeholder $${name}$$ without a value in this position"),
                target.name(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_marks_need_every_parameter_once_in_order() {
        let t = TargetDialect::SqlServer;
        assert_eq!(
            question_marks(
                "SELECT a FROM t WHERE b = ?3 AND c = '?1' AND [?2] = ?4".into(),
                2,
                2,
                t
            )
            .unwrap(),
            "SELECT a FROM t WHERE b = ? AND c = '?1' AND [?2] = ?"
        );
        for (out, first, count) in [
            (
                "SELECT a FROM t ORDER BY a OFFSET ?2 ROWS FETCH NEXT ?1 ROWS ONLY",
                0,
                2,
            ),
            ("SELECT a FROM t WHERE b = ?1 OR b = ?1", 0, 1),
            ("SELECT a FROM t WHERE b = ?1", 0, 2),
            ("SELECT a FROM t WHERE b = ?2", 0, 1),
        ] {
            assert!(
                matches!(
                    question_marks(out.into(), first, count, t),
                    Err(polyglot_sql::Error::Unsupported { .. })
                ),
                "{out}"
            );
        }
        assert_eq!(
            question_marks("SELECT 1".into(), 0, 0, t).unwrap(),
            "SELECT 1"
        );
    }
}
