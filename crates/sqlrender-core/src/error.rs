use thiserror::Error;

/// Why [`crate::translate()`] failed. New variants may be added in minor releases.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum TranslateError {
    #[error("unknown target dialect: {0}")]
    UnknownDialect(String),
    /// Reserved: never returned today, because every SqlRender dialect is supported. A name
    /// SqlRender does not know (such as `pwd`) is [`TranslateError::UnknownDialect`].
    #[error("target dialect not supported: {0}")]
    UnsupportedDialect(String),
    #[error("invalid session id: {0}")]
    InvalidSessionId(String),
    #[error("multiple statements where one was expected: {0}")]
    MultipleStatements(String),
    #[error("parse error in statement {statement}: {message}")]
    Parse { statement: usize, message: String },
    #[error("engine error: {0}")]
    Engine(String),
}

/// Why [`crate::render()`] failed. New variants may be added in minor releases.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum RenderError {
    /// Mirrors the `RuntimeException` SqlRender throws for malformed conditions.
    #[error("{0}")]
    Syntax(String),
}
