//! HANA input's protect stage: `$$NAME$$` placeholders and `?` parameters rewritten on the
//! tokens of polyglot's HANA tokenizer before parsing, for the HANA read path (see
//! `hana_dialect`) and for `Exact` mode (`ast::exact`).

use crate::engine::Engine;
use polyglot_sql::{Dialect, DialectType, TokenType};
use std::collections::BTreeMap;

/// Marks a `$$NAME$$` placeholder without a value while polyglot works: the quoted identifier
/// `"<mark>NAME"`. Listed in `transforms::MARKERS`.
pub(crate) const PLACEHOLDER_MARK: &str = "ohdsi:schema-placeholder:";

/// `stmt` as polyglot's HANA dialect reads it (see the module docs), and the number of `?`
/// parameters in it. The first `?` becomes `$<params_before + 1>`. A numbered parameter in
/// the input (`$1`, not HANA) would collide with that numbering and is unsupported.
pub(crate) fn protect(
    stmt: &str,
    schemas: &BTreeMap<String, String>,
    params_before: usize,
    target: Engine,
) -> polyglot_sql::Result<(String, usize)> {
    let tokens = Dialect::get(DialectType::HANA).tokenize(stmt)?;
    let offsets = char_offsets(stmt);
    let mut out = String::with_capacity(stmt.len());
    let mut copied = 0;
    let mut params = 0;
    for token in &tokens {
        let (Some(&start), Some(&end)) =
            (offsets.get(token.span.start), offsets.get(token.span.end))
        else {
            continue;
        };
        let replacement = match token.token_type {
            TokenType::Parameter if token.text == "?" => {
                params += 1;
                let mut n = format!("${}", params_before + params);
                if stmt[end..].starts_with(|c: char| c.is_ascii_digit()) {
                    n.push(' ');
                }
                n
            }
            TokenType::Parameter
                if !token.text.is_empty() && token.text.bytes().all(|b| b.is_ascii_digit()) =>
            {
                return Err(polyglot_sql::Error::unsupported(
                    format!("numbered parameter ${} in HANA input", token.text),
                    target.name(),
                ));
            }
            TokenType::DollarString => match placeholder_name(&stmt[start..end]) {
                Some(name) => match schemas.get(name) {
                    Some(value) => quoted(value),
                    None => quoted(&format!("{PLACEHOLDER_MARK}{name}")),
                },
                None => continue,
            },
            _ => continue,
        };
        out.push_str(&stmt[copied..start]);
        out.push_str(&replacement);
        copied = end;
    }
    out.push_str(&stmt[copied..]);
    Ok((out, params))
}

/// Token spans count characters: the byte offset of each character of `s`, and of its end.
pub(crate) fn char_offsets(s: &str) -> Vec<usize> {
    s.char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(s.len()))
        .collect()
}

/// `NAME` of a `$$NAME$$` placeholder token: letters, digits and `_`, not starting with a digit.
fn placeholder_name(token: &str) -> Option<&str> {
    let name = token.strip_prefix("$$")?.strip_suffix("$$")?;
    let mut chars = name.chars();
    let first = chars.next()?;
    ((first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then_some(name)
}

/// `name` as a HANA quoted identifier.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only `?` and `$$NAME$$` tokens change; literals, quoted names and comments do not.
    #[test]
    fn protect_rewrites_tokens_only() {
        let schemas = BTreeMap::from([("SCHEMA".to_string(), "c\"dm".to_string())]);
        let sql = "SELECT '?', '$$SCHEMA$$', \"$$SCHEMA$$\", \"a?\" FROM $$SCHEMA$$.t, $$X$$.u \
                   WHERE a = ? -- ? $$SCHEMA$$\n AND b = 'it''s?' AND c = ?";
        let (out, n) = protect(sql, &schemas, 2, Engine::DuckDb).unwrap();
        assert_eq!(
            out,
            format!(
                "SELECT '?', '$$SCHEMA$$', \"$$SCHEMA$$\", \"a?\" FROM \"c\"\"dm\".t, \
                 \"{PLACEHOLDER_MARK}X\".u WHERE a = $3 -- ? $$SCHEMA$$\n AND b = 'it''s?' AND c = $4"
            )
        );
        assert_eq!(n, 2);
        assert_eq!(placeholder_name("$$A_1$$"), Some("A_1"));
        assert_eq!(placeholder_name("$$1A$$"), None);
        assert_eq!(placeholder_name("$$a b$$"), None);
    }
}
