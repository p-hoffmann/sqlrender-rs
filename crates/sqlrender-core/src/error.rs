use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TranslateError {
    #[error("unknown target dialect: {0}")]
    UnknownDialect(String),
    #[error("target dialect not supported yet: {0}")]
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

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RenderError {
    /// Mirrors the `RuntimeException` SqlRender throws for malformed conditions.
    #[error("{0}")]
    Syntax(String),
}
