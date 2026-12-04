//! Port of SqlRender's `SqlRender.renderSql` (parameter substitution, `{DEFAULT ...}` and
//! `{cond} ? {a} : {b}` blocks). Behaviour follows the Java implementation exactly, including
//! its quirks. Offsets are byte offsets; every delimiter involved is ASCII so this matches
//! Java's UTF-16 offsets.
//!
//! Deviations: where Java would throw an index exception on malformed templates this returns
//! `RenderError::Syntax`; parameter names are matched literally (Java feeds them to a regex).

use crate::error::RenderError;
use crate::tokenize::is_java_whitespace;

type Result<T> = std::result::Result<T, RenderError>;

#[derive(Debug, Clone)]
struct Span {
    start: isize,
    end: isize,
    valid: bool,
}

struct IfThenElse {
    condition: usize, // index into spans
    if_true: usize,
    if_false: Option<usize>,
}

fn err(msg: impl Into<String>) -> RenderError {
    RenderError::Syntax(msg.into())
}

/// Java `String.trim()`: strips all chars <= U+0020.
fn jtrim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

/// Java `substring(a, b)` with bounds checking.
fn sub(s: &str, a: isize, b: isize) -> Result<&str> {
    if a < 0 || b < a || b as usize > s.len() {
        return Err(err(format!("string index out of range: {a}..{b}")));
    }
    s.get(a as usize..b as usize).ok_or_else(|| {
        err(format!(
            "string index not on a character boundary: {a}..{b}"
        ))
    })
}

/// Java `String.split(regex)` for a single literal delimiter: trailing empty strings dropped.
fn jsplit(s: &str, delim: char) -> Vec<&str> {
    let mut parts: Vec<&str> = s.split(delim).collect();
    while parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
    }
    if parts.len() == 1 && parts[0].is_empty() && !s.is_empty() {
        parts.clear(); // e.g. "&".split("&") -> []
    }
    parts
}

fn replace_char_at(s: &str, pos: isize, ch: char) -> Result<String> {
    let head = sub(s, 0, pos)?;
    let tail = sub(s, pos + 1, s.len() as isize)?;
    Ok(format!("{head}{ch}{tail}"))
}

/// StringUtils.replace
fn replace_range(s: &str, start: isize, end: isize, replacement: &str) -> Result<String> {
    let head = sub(s, 0, start)?;
    if end > s.len() as isize {
        Ok(format!("{head}{replacement}"))
    } else {
        Ok(format!(
            "{head}{replacement}{}",
            sub(s, end, s.len() as isize)?
        ))
    }
}

fn find_pairs(s: &str, open: u8, close: u8) -> Vec<Span> {
    let mut starts = Vec::new();
    let mut spans = Vec::new();
    for (i, &b) in s.as_bytes().iter().enumerate() {
        if b == open {
            starts.push(i as isize);
        } else if b == close {
            if let Some(st) = starts.pop() {
                spans.push(Span {
                    start: st,
                    end: i as isize + 1,
                    valid: true,
                });
            }
        }
    }
    spans
}

fn link_if_then_elses(s: &str, spans: &[Span]) -> Result<Vec<IfThenElse>> {
    let mut out = Vec::new();
    if spans.len() > 1 {
        for i in 0..spans.len() - 1 {
            for j in i + 1..spans.len() {
                if spans[j].start > spans[i].end {
                    let between = jtrim(sub(s, spans[i].end, spans[j].start)?);
                    if between == "?" {
                        let mut ite = IfThenElse {
                            condition: i,
                            if_true: j,
                            if_false: None,
                        };
                        for k in j + 1..spans.len() {
                            if spans[k].start > spans[j].end {
                                let between = jtrim(sub(s, spans[j].end, spans[k].start)?);
                                if between == ":" {
                                    ite.if_false = Some(k);
                                }
                            }
                        }
                        out.push(ite);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn evaluate_condition(s: &str) -> Result<bool> {
    let mut s = jtrim(s).to_string();
    let mut spans = find_pairs(&s, b'(', b')');
    // Spans are in order of closing parenthesis, so nested ones are processed first.
    for idx in 0..spans.len() {
        let (st, en) = (spans[idx].start, spans[idx].end);
        if !preceded_by_in(st, &s) {
            let evaluation = evaluate_boolean_condition(sub(&s, st + 1, en - 1)?)?;
            s = replace_char_at(&s, st, if evaluation { '1' } else { '0' })?;
            s = replace(&s, &mut spans, st, en, st, st)?;
        }
    }
    evaluate_boolean_condition(&s)
}

fn evaluate_boolean_condition(s: &str) -> Result<bool> {
    let s = jtrim(s);
    if s.contains('&') {
        for part in jsplit(s, '&') {
            if !evaluate_primitive_condition(part)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if s.contains('|') {
        for part in jsplit(s, '|') {
            if evaluate_primitive_condition(part)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    evaluate_primitive_condition(s)
}

fn preceded_by_in(start: isize, s: &str) -> bool {
    // Java lowercases the string; only ASCII 'n'/'i' matter here, so compare bytes
    // case-insensitively (keeps offsets stable).
    let bytes = s.as_bytes();
    let mut matched = 0;
    let mut i = start - 1;
    while i >= 0 {
        let b = bytes[i as usize];
        let ws = b < 0x80 && is_java_whitespace(b as char);
        if !ws {
            let l = b.to_ascii_lowercase();
            if (matched == 0 && l == b'n') || (matched == 1 && l == b'i') {
                matched += 1;
            } else {
                return false;
            }
        } else if matched == 2 {
            return true;
        }
        i -= 1;
    }
    false
}

fn remove_quotes(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() > 1
        && ((b[0] == b'\'' && b[b.len() - 1] == b'\'') || (b[0] == b'"' && b[b.len() - 1] == b'"'))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn evaluate_primitive_condition(s: &str) -> Result<bool> {
    let s = jtrim(s);
    let lc = s.to_ascii_lowercase();
    if matches!(lc.as_str(), "false" | "0" | "!true" | "!1") {
        return Ok(false);
    }
    if matches!(lc.as_str(), "true" | "1" | "!false" | "!0") {
        return Ok(true);
    }
    if let Some(f) = s.find("==") {
        let left = remove_quotes(jtrim(&s[..f]));
        let right = remove_quotes(jtrim(&s[f + 2..]));
        return Ok(left == right);
    }
    let found = s.find("!=").or_else(|| s.find("<>"));
    if let Some(f) = found {
        let left = remove_quotes(jtrim(&s[..f]));
        let right = remove_quotes(jtrim(&s[f + 2..]));
        return Ok(left != right);
    }
    if let Some(f) = lc.find(" in ") {
        let left = remove_quotes(jtrim(&s[..f]));
        let right = jtrim(&s[f + 4..]);
        if right.len() > 2 && right.starts_with('(') && right.ends_with(')') {
            let inner = &right[1..right.len() - 1];
            for part in jsplit(inner, ',') {
                if left == remove_quotes(part) {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
    }
    Err(err(format!("Error parsing boolean condition: \"{s}\"")))
}

fn replace(
    s: &str,
    spans: &mut [Span],
    to_replace_start: isize,
    to_replace_end: isize,
    replace_with_start: isize,
    replace_with_end: isize,
) -> Result<String> {
    let with = sub(s, replace_with_start, replace_with_end + 1)?.to_string();
    let result = replace_range(s, to_replace_start, to_replace_end, &with)?;
    for span in spans.iter_mut() {
        if span.valid {
            if span.start > to_replace_start {
                if span.start >= replace_with_start && span.start < replace_with_end {
                    let delta = to_replace_start - replace_with_start;
                    span.start += delta;
                    span.end += delta;
                } else if span.start > to_replace_end {
                    let delta = to_replace_start - to_replace_end + with.len() as isize;
                    span.start += delta;
                    span.end += delta;
                } else {
                    span.valid = false;
                }
            } else if span.end > to_replace_end {
                let delta = to_replace_start - to_replace_end + with.len() as isize;
                span.end += delta;
            }
        }
    }
    Ok(result)
}

fn extract_defaults(s: &str) -> Result<Vec<(String, String)>> {
    let pre = "{DEFAULT ";
    let mut defaults: Vec<(String, String)> = Vec::new();
    let mut default_end = 0usize;
    loop {
        let Some(rel) = s[default_end..].find(pre) else {
            break;
        };
        let default_start = default_end + rel;
        let Some(rel_end) = s[default_start + pre.len()..].find('}') else {
            break;
        };
        default_end = default_start + pre.len() + rel_end;
        let span = &s[default_start + pre.len()..default_end];
        if let Some(found) = span.find('=') {
            let mut parameter = jtrim(&span[..found]);
            if let Some(p) = parameter.strip_prefix('@') {
                parameter = p;
            }
            let value = span
                .get(found + 2..)
                .ok_or_else(|| err("malformed DEFAULT block"))?;
            let value = remove_quotes(jtrim(value)).to_string();
            let parameter = parameter.to_string();
            if let Some(e) = defaults.iter_mut().find(|(k, _)| *k == parameter) {
                e.1 = value;
            } else {
                defaults.push((parameter, value));
            }
        }
    }
    Ok(defaults)
}

/// Java: `replaceAll("\\{DEFAULT[^}]*\\}\\s*\n?", "")`.
fn remove_defaults(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(pos) = rest.find("{DEFAULT") {
        let after = &rest[pos + "{DEFAULT".len()..];
        match after.find('}') {
            Some(close) => {
                out.push_str(&rest[..pos]);
                let tail = &after[close + 1..];
                // \s* (Java: [ \t\n\x0B\f\r]) followed by optional \n (already consumed by \s*)
                rest = tail.trim_start_matches([' ', '\t', '\n', '\u{0B}', '\u{0C}', '\r']);
            }
            None => {
                out.push_str(&rest[..pos + "{DEFAULT".len()]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn substitute_parameters(s: &str, params: &[(&str, &str)]) -> Result<String> {
    let defaults = extract_defaults(s)?;
    let mut string = remove_defaults(s);
    let mut map: Vec<(String, String)> = Vec::new();
    for (k, v) in params {
        if let Some(e) = map.iter_mut().find(|(ek, _)| ek == k) {
            e.1 = v.to_string();
        } else {
            map.push((k.to_string(), v.to_string()));
        }
    }
    for (k, v) in defaults {
        if !map.iter().any(|(ek, _)| *ek == k) {
            map.push((k, v));
        }
    }
    // Longest names first so a name that is a prefix of another does not break it (stable).
    map.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    for (key, value) in &map {
        string = string.replace(&format!("@{key}"), value);
    }
    Ok(string)
}

fn parse_if_then_else(s: &str) -> Result<String> {
    let mut spans = find_pairs(s, b'{', b'}');
    let ites = link_if_then_elses(s, &spans)?;
    let mut result = s.to_string();
    for ite in &ites {
        let cond = spans[ite.condition].clone();
        if !cond.valid {
            continue;
        }
        let start = cond.start;
        let t = spans[ite.if_true].clone();
        let end = match ite.if_false {
            Some(f) => spans[f].end,
            None => t.end,
        };
        let cond_str = sub(&result, cond.start + 1, cond.end - 1)?.to_string();
        if evaluate_condition(&cond_str)? {
            result = replace(&result, &mut spans, start, end, t.start + 1, t.end - 2)?;
        } else if let Some(f) = ite.if_false {
            let f = spans[f].clone();
            result = replace(&result, &mut spans, start, end, f.start + 1, f.end - 2)?;
        } else {
            result = replace(&result, &mut spans, start, end, 0, -1)?;
        }
    }
    Ok(result)
}

/// Renders SqlRender-parameterized SQL: substitutes `@param`, applies `{DEFAULT @x = v}`
/// defaults and evaluates `{cond} ? {then} : {else}` blocks.
pub fn render(sql: &str, params: &[(&str, &str)]) -> Result<String> {
    let substituted = substitute_parameters(sql, params)?;
    parse_if_then_else(&substituted)
}

/// Equivalent of SqlRender's `check`: a warning for each supplied parameter that does not
/// occur as `@name` in the SQL.
pub fn render_check(sql: &str, params: &[(&str, &str)]) -> Vec<String> {
    params
        .iter()
        .filter(|(name, _)| !sql.contains(&format!("@{name}")))
        .map(|(name, _)| format!("Parameter '{name}' not found in SQL"))
        .collect()
}
