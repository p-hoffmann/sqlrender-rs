//! Stack safety for deeply nested SQL.
//!
//! The deepest statement polyglot's complexity guard accepts (510 nested `CASE`, 511 nested
//! parentheses) must translate on any thread, whatever its stack size: a stack overflow aborts
//! the whole process, which for the R and Java bindings is the host (R session, JVM). Two
//! measures, both through `stacker`:
//!
//! - [`grow`] at each level of the translator's own recursive functions, with polyglot's own
//!   red zone and segment size (polyglot does the same in its parser, generator and
//!   `transform_recursive`).
//! - [`deep`] around every entry into the translation. Some of polyglot's passes recurse
//!   without growing the stack (for example the T-SQL preprocess's `ensure_bools` on nested
//!   `CASE`, Snowflake's `transform_expr` on nested parentheses), so per-level growth in this
//!   crate cannot reach them. [`deep`] makes sure that much stack is left before they run.
//!   Measured in a debug build, 511 nested parentheses to Snowflake need about 70 MiB, 510
//!   nested `CASE` about 15 MiB; release frames are several times smaller.
//!
//! A segment is allocated only when the stack left is below the red zone, and freed on return.

/// Polyglot's red zone: the stack that must be left before a recursive step runs.
const RED_ZONE: usize = if cfg!(debug_assertions) {
    4 * 1024 * 1024
} else {
    1024 * 1024
};
/// Polyglot's segment size for a recursive step.
const STACK_SIZE: usize = 8 * 1024 * 1024;

/// The stack an entry into the translation needs left (see the module docs).
const DEEP_RED_ZONE: usize = if cfg!(debug_assertions) {
    128 * 1024 * 1024
} else {
    32 * 1024 * 1024
};
/// The segment an entry runs on when less than [`DEEP_RED_ZONE`] is left.
const DEEP_STACK_SIZE: usize = 2 * DEEP_RED_ZONE;

/// Runs one level of a recursive function: on a new segment if less than polyglot's red zone
/// is left.
#[inline]
pub(crate) fn grow<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(RED_ZONE, STACK_SIZE, f)
}

/// Runs an entry into the translation with enough stack for polyglot's non-growing passes at
/// the deepest nesting its complexity guard accepts.
#[inline]
pub(crate) fn deep<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(DEEP_RED_ZONE, DEEP_STACK_SIZE, f)
}
