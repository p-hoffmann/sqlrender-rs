//! Port of SqlRender's `StringUtils.tokenizeSql`. Offsets are byte offsets into the input
//! (Java uses UTF-16 offsets; all delimiters are ASCII so behaviour is identical).

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub start: usize,
    pub end: usize,
    pub text: String,
    #[allow(dead_code)]
    pub in_quotes: bool,
}

/// Splits SQL into tokens: alphanumeric/underscore/`@` runs are one token, every other
/// non-whitespace char is its own token, whitespace and comments are dropped.
pub(crate) fn tokenize_sql(sql: &str) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut start = 0usize;
    let mut comment1 = false; // -- ... end of line
    let mut comment2 = false; // /* ... */
    let mut in_single = false;
    let mut in_double = false;
    let mut end_cursor = 0usize;
    for (cursor, ch) in sql.char_indices() {
        end_cursor = cursor + ch.len_utf8();
        if comment1 {
            if ch == '\n' {
                comment1 = false;
                start = cursor + 1;
            }
        } else if comment2 {
            if ch == '/' && cursor > 0 && bytes[cursor - 1] == b'*' {
                comment2 = false;
                start = cursor + 1;
            }
        } else if !ch.is_alphanumeric() && ch != '_' && ch != '@' {
            if cursor > start {
                tokens.push(Token {
                    start,
                    end: cursor,
                    text: sql[start..cursor].to_string(),
                    in_quotes: in_single || in_double,
                });
            }
            let next = bytes.get(cursor + 1).copied();
            let is_hint = bytes.get(cursor + 2..cursor + 6) == Some(b"hint");
            // Java would throw at end of input for a trailing '-' or '/'; here it is a plain token.
            if ch == '-' && next == Some(b'-') && !in_single && !in_double && !is_hint {
                comment1 = true;
            } else if ch == '/' && next == Some(b'*') && !in_single && !in_double {
                comment2 = true;
            } else if !is_java_whitespace(ch) {
                tokens.push(Token {
                    start: cursor,
                    end: cursor + ch.len_utf8(),
                    text: ch.to_string(),
                    in_quotes: in_single || in_double,
                });
                if ch == '\'' && !in_double {
                    in_single = !in_single;
                }
                if ch == '"' && !in_single {
                    in_double = !in_double;
                }
            }
            start = cursor + ch.len_utf8();
        }
    }
    if end_cursor > start && !comment1 && !comment2 {
        tokens.push(Token {
            start,
            end: end_cursor,
            text: sql[start..end_cursor].to_string(),
            in_quotes: in_single || in_double,
        });
    }
    tokens
}

/// `Character.isWhitespace`: Unicode space separators except non-breaking ones, plus the
/// ASCII control separators.
pub(crate) fn is_java_whitespace(c: char) -> bool {
    match c {
        '\u{00A0}' | '\u{2007}' | '\u{202F}' => false,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{1C}'..='\u{1F}' => true,
        _ => c.is_whitespace(),
    }
}
