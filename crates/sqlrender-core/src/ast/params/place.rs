//! Where each `?` lands in a generated statement: the generator writes no positions, so
//! [`place`] finds them by generating the statement again with one parameter numbered.

use crate::ast::engine_error;
use crate::engine::ParamStyle;
use crate::error::TranslateError;
use polyglot_sql::expressions::Placeholder;
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};
use std::cell::RefCell;

/// The most `?` a statement may have: each takes one generation of the statement to place
/// (see [`place`]).
const MAX_BINDS: usize = 256;

/// The `dialect` text of `e`, each parameter written `?` (with [`ParamStyle::Dollar`]: the
/// `k`-th written `$k`), and the parameter (0-based) each binds, in the order of the text.
///
/// The translation writes parameter `$n` as a `?` numbered `n` (a `Placeholder` with index
/// `n`). Each such node is numbered again by occurrence, and the statement generated once with
/// every `?` bare and once per occurrence with only that one numbered (`?k`): the two texts
/// are the same up to that `?`, so where they first differ places it in the text. The text is
/// never parsed; with [`ParamStyle::Dollar`] each `?` so placed is replaced by `$k`.
pub(crate) fn place(
    e: Expression,
    dialect: DialectType,
    style: ParamStyle,
) -> Result<(String, Vec<usize>), TranslateError> {
    let target = dialect.to_string();
    let dialect = Dialect::get(dialect);
    let render = |e: &Expression| dialect.generate(e).map_err(|e| engine_error(&e));
    // The parameter of each occurrence, by occurrence number (from 1).
    let occurrences: RefCell<Vec<usize>> = RefCell::new(Vec::new());
    let numbered = transform_all(e, &|e| match e {
        Expression::Placeholder(Placeholder { index: Some(n) }) => {
            let mut o = occurrences.borrow_mut();
            o.push(n as usize - 1);
            Ok(Expression::Placeholder(Placeholder {
                index: Some(o.len() as u32),
            }))
        }
        other => Ok(other),
    })
    .map_err(|e| engine_error(&e))?;
    let occurrences = occurrences.into_inner();
    if occurrences.is_empty() {
        return Ok((render(&numbered)?, Vec::new()));
    }
    if occurrences.len() > MAX_BINDS {
        return Err(TranslateError::Unsupported {
            construct: format!(
                "DuckDB statement with more than {MAX_BINDS} parameters in its HANA form"
            ),
            target,
        });
    }
    // The statement with only occurrence `marked` numbered (none: the HANA statement).
    let with_marked = |marked: Option<u32>| -> Result<String, TranslateError> {
        let e = transform_all(numbered.clone(), &|e| match e {
            Expression::Placeholder(p) => Ok(Expression::Placeholder(Placeholder {
                index: p.index.filter(|k| Some(*k) == marked),
            })),
            other => Ok(other),
        })
        .map_err(|e| engine_error(&e))?;
        render(&e)
    };
    let sql = with_marked(None)?;
    let mut placed: Vec<(usize, usize)> = Vec::with_capacity(occurrences.len());
    for (k, &param) in occurrences.iter().enumerate() {
        let marked = with_marked(Some(k as u32 + 1))?;
        // The first byte that differs follows this occurrence's `?`.
        let at = sql
            .bytes()
            .zip(marked.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| sql.len().min(marked.len()));
        if at == 0 || sql.as_bytes()[at - 1] != b'?' || placed.iter().any(|(p, _)| *p == at) {
            return Err(TranslateError::Engine(
                "a parameter could not be placed in the HANA statement".to_string(),
            ));
        }
        placed.push((at, param));
    }
    placed.sort_unstable();
    let sql = match style {
        ParamStyle::Dollar => dollar_numbered(&sql, &placed),
        _ => sql,
    };
    Ok((sql, placed.into_iter().map(|(_, param)| param).collect()))
}

/// `sql` with the `?` before each byte offset of `placed` (in order) written `$k`, `k` its
/// place in that order (from 1).
fn dollar_numbered(sql: &str, placed: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(sql.len() + 2 * placed.len());
    let mut copied = 0;
    for (k, &(at, _)) in placed.iter().enumerate() {
        out.push_str(&sql[copied..at - 1]);
        out.push_str(&format!("${}", k + 1));
        copied = at;
    }
    out.push_str(&sql[copied..]);
    out
}
