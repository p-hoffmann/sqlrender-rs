//! `regexp_matches` (the source's regular expression match) as the target's: see "Regular
//! expressions". [`portable_regex`] stays for the tests that compare it with the pair's rule
//! (`Pair::regex`).

#![allow(dead_code)]

use super::build::predicate;
use super::scope::{Clause, Scope};
use super::Result;
use crate::engine::semantics::{Edge, FnId};
use crate::engine::types::Operand;
use polyglot_sql::expressions::{Function, Literal, RegexOptions, RegexpFunc};
use polyglot_sql::Expression;

impl Scope<'_, '_> {
    /// `name(s, pattern[, options])`, the source's regular expression match, as the target's:
    /// a predicate node where the target's fact says so (`Edge::Predicate`: `s LIKE_REGEXPR
    /// pattern [FLAG 'i']`), else the call of the target's name (`regexp_matches(s, pattern[,
    /// 'i'])`): see "Regular expressions".
    pub(super) fn regexp_matches(
        &self,
        args: Vec<Expression>,
        clause: Clause,
        name: &str,
    ) -> Result<(Expression, Operand)> {
        let mut args = args.into_iter();
        let this = self.text(args.next().expect("two or three arguments"), clause, name)?;
        let pattern = args.next().expect("two or three arguments");
        let options = || {
            self.tr
                .decline(format_args!("{name} options other than 'c' or 'i'"))
        };
        let case_insensitive = match args.next() {
            None => false,
            Some(Expression::Literal(l)) => match l.as_ref() {
                Literal::String(o) if o == "c" => false,
                Literal::String(o) if o == "i" => true,
                _ => return options(),
            },
            Some(_) => return options(),
        };
        let pair = self.tr.pair;
        let portable = matches!(&pattern, Expression::Literal(l)
            if matches!(l.as_ref(), Literal::String(p)
                if pair.regex(p, case_insensitive).agrees()));
        let fact = pair.to.functions.iter().find(|f| f.id == FnId::RegexpMatch);
        let target = fact.and_then(|f| f.names.first());
        let (true, Some(fact), Some(target)) = (portable, fact, target) else {
            return self.tr.decline(format_args!(
                "{name} pattern other than a literal of the portable subset"
            ));
        };
        let flag = case_insensitive.then(|| Expression::string("i"));
        if !fact.edges.contains(&Edge::Predicate) {
            // The target's match is a call: `name(s, pattern[, 'i'])`.
            let mut args = vec![this, pattern];
            args.extend(flag);
            return predicate(Expression::Function(Box::new(Function::new(
                target.to_string(),
                args,
            ))));
        }
        predicate(Expression::RegexpLike(Box::new(RegexpFunc {
            options: Some(RegexOptions {
                source_dialect: Some(self.tr.plan.to.base),
                source_name: target.to_string(),
                negated: false,
                start: None,
                occurrence: None,
                flags: None,
                position_after: None,
            }),
            this,
            pattern,
            flags: flag,
        })))
    }

    /// `s [NOT] name pattern FLAG f`, the source's regular expression match as a predicate
    /// (`Translator::match_name`) with a flag other than `'i'`, the only one the source's
    /// predicate takes (without a flag, or with `'i'`, it is read as the plain call:
    /// `Translator::typed_calls`): declined.
    pub(super) fn regexp_like(
        &self,
        r: RegexpFunc,
        clause: Clause,
    ) -> Result<(Expression, Operand)> {
        let name = r.options.as_ref().map_or("", |o| o.source_name.as_str());
        let name = self.tr.key(name);
        self.text(r.this, clause, &name)?;
        self.tr.decline(format_args!("{name} FLAG other than 'i'"))
    }
}

/// Whether `pattern` is in the subset RE2 (DuckDB's `regexp_matches`) and PCRE (HANA's
/// `LIKE_REGEXPR`) match alike, on any text and with or without case-insensitivity (see
/// "Regular expressions"): ASCII only; literal characters (letters, digits, space and
/// ``!"#%&',-/:;<=>@_`~``); a metacharacter escaped with `\`; `^`; `|`; groups `(…)` (not
/// `(?…)`); bracket expressions of letters, digits and ranges within lower case letters, upper
/// case letters or digits (not negated); `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}` (at most
/// [`MAX_REPEAT`]) after a character or bracket expression, not after a group. At most one
/// unbounded quantifier (`*`, `+`, `{m,}`), counted repeats of at most [`MAX_REPEATS`] in all,
/// and at most [`MAX_PATTERN`] characters: RE2 is linear, but HANA's PCRE backtracks (nested
/// or adjacent unbounded repeats can take exponential time or hit its match limit) and RE2
/// limits its program size. Not `.` or a negated bracket expression (a character outside the
/// BMP is one code point on DuckDB and two UTF-16 units on HANA), `$` (HANA's also matches
/// before a final newline), other escapes (`\d`, `\b`, `\p{…}`, backreferences), lookaround,
/// inline options, and lazy (`*?`) or possessive (`*+`) quantifiers.
pub(crate) fn portable_regex(pattern: &str) -> bool {
    #[derive(PartialEq, Clone, Copy)]
    enum Prev {
        /// The start of the pattern, a group or an alternative.
        Start,
        /// `^`.
        Anchor,
        /// A character or bracket expression.
        Atom,
        /// A group.
        Group,
        /// A quantifier.
        Quantifier,
    }
    const META: &[u8] = b".^$|?*+()[]{}\\";
    const LITERAL: &[u8] = b" !\"#%&',-/:;<=>@_`~";
    if !pattern.is_ascii() || pattern.len() > MAX_PATTERN {
        return false;
    }
    let mut unbounded = 0;
    let mut repeats = 0;
    let b = pattern.as_bytes();
    let mut prev = Prev::Start;
    let mut depth = 0usize;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        prev = match c {
            b'\\' => match b.get(i + 1) {
                Some(n) if META.contains(n) => {
                    i += 1;
                    Prev::Atom
                }
                _ => return false,
            },
            b'^' => Prev::Anchor,
            b'|' => Prev::Start,
            b'(' => {
                if b.get(i + 1) == Some(&b'?') {
                    return false;
                }
                depth += 1;
                Prev::Start
            }
            b')' => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                Prev::Group
            }
            b'[' => {
                let Some(len) = bracket(&b[i + 1..]) else {
                    return false;
                };
                i += len + 1;
                Prev::Atom
            }
            b'?' if prev == Prev::Atom => Prev::Quantifier,
            b'*' | b'+' if prev == Prev::Atom => {
                unbounded += 1;
                Prev::Quantifier
            }
            b'{' if prev == Prev::Atom => {
                let Some((len, max)) = bound(&b[i + 1..]) else {
                    return false;
                };
                match max {
                    None => unbounded += 1,
                    Some(n) => repeats += n,
                }
                i += len + 1;
                Prev::Quantifier
            }
            c if c.is_ascii_alphanumeric() || LITERAL.contains(&c) => Prev::Atom,
            _ => return false,
        };
        i += 1;
    }
    depth == 0 && unbounded <= 1 && repeats <= MAX_REPEATS
}

/// The longest pattern [`portable_regex`] takes, in characters.
pub(super) const MAX_PATTERN: usize = 256;
/// The largest count of a `{m}`, `{m,}` or `{m,n}`.
pub(super) const MAX_REPEAT: u32 = 100;
/// The most counted repeats (each bound's largest count) of one pattern.
pub(super) const MAX_REPEATS: u32 = 1000;

/// The length of a bracket expression's items and its closing `]` (`b` starts after the `[`):
/// letters, digits and ranges within one of `a-z`, `A-Z`, `0-9`; None for anything else.
pub(super) fn bracket(b: &[u8]) -> Option<usize> {
    let kind = |c: u8| {
        if c.is_ascii_lowercase() {
            Some(0)
        } else if c.is_ascii_uppercase() {
            Some(1)
        } else if c.is_ascii_digit() {
            Some(2)
        } else {
            None
        }
    };
    let mut i = 0;
    loop {
        let c = *b.get(i)?;
        if c == b']' {
            return (i > 0).then_some(i);
        }
        let k = kind(c)?;
        if b.get(i + 1) == Some(&b'-') {
            let hi = *b.get(i + 2)?;
            if kind(hi) != Some(k) || hi < c {
                return None;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
}

/// The length of a bound's `m`, `m,` or `m,n` and its closing `}` (`b` starts after the `{`),
/// `m <= n <= MAX_REPEAT`, and its largest count (None for `m,`); None for anything else.
pub(super) fn bound(b: &[u8]) -> Option<(usize, Option<u32>)> {
    let len = b.iter().position(|&c| c == b'}')?;
    let text = std::str::from_utf8(&b[..len]).ok()?;
    let count = |s: &str| -> Option<u32> {
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse::<u32>().ok().filter(|&n| n <= MAX_REPEAT)
    };
    match text.split_once(',') {
        None => count(text).map(|m| (len, Some(m))),
        Some((m, "")) => count(m).map(|_| (len, None)),
        Some((m, n)) => {
            let (m, n) = (count(m)?, count(n)?);
            (m <= n).then_some((len, Some(n)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_regexes() {
        for p in [
            "",
            "diab",
            "x' OR '1'='1",
            "^a|b",
            "(dia|sug)b?",
            "()",
            "a|",
            "[0-9]+",
            "[a-cx-zA-Z0-9]{2,3}",
            "a{2}b{1,}",
            "a\\.b\\$\\^\\(\\)\\[\\]\\{\\}\\*\\+\\?\\|\\\\",
            "a{100}b{0,100}",
            "^[a-z]+[0-9]{1,3}",
            "-_ !\"#%&,/:;<=>@`~",
        ] {
            assert!(portable_regex(p), "{p}");
        }
        for p in [
            ".",
            "a$",
            "[^a]",
            "\\d",
            "\\w",
            "\\b",
            "\\1",
            "\\p{L}",
            "\\-",
            "(?:a)",
            "(?=a)",
            "(?i)a",
            "ä",
            "😀",
            "a*?",
            "a*+",
            "a**",
            "*a",
            "^*",
            "|*",
            "(*)",
            "(a){2}",
            "(a+)*",
            "(a)*",
            "(ab)+",
            "(a)?",
            "a+b*",
            "a*|b+",
            "a{2,}b+",
            "a{101}",
            "a{1,101}",
            "a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{1}",
            "a{256}",
            "a{3,2}",
            "a{,2}",
            "a{x}",
            "a{2",
            "[a-Z]",
            "[z-a]",
            "[a-]",
            "[-a]",
            "[]",
            "[]a]",
            "[a",
            "[[:alpha:]]",
            "[\\d]",
            "[ ]",
            "(a",
            "a)",
            "]",
            "}",
            "\t",
        ] {
            assert!(!portable_regex(p), "{p}");
        }
        assert!(portable_regex(&"a".repeat(256)));
        assert!(!portable_regex(&"a".repeat(257)));
    }
}
