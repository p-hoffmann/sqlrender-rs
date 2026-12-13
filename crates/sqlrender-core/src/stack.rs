//! Stack safety for deeply nested SQL.
//!
//! The deepest statement polyglot's complexity guard accepts (510 nested `CASE`, 511 nested
//! parentheses) must translate on any thread, whatever its stack size: a stack overflow aborts
//! the whole process, which for the R and Java bindings is the host (R session, JVM). Polyglot
//! grows the stack (`stacker::maybe_grow`) at each level of its recursive passes: the parser,
//! the generator, `transform_recursive`, and (in the pinned fork) the dialect passes that
//! recurse on their own and `Expression`'s `Clone` and `PartialEq`. This crate does the same
//! with [`grow`], with polyglot's red zone and segment size:
//!
//! - at each level of the translator's own recursive functions;
//! - around every entry into polyglot ([`crate::guarded`], and `translate_check`'s walks), so
//!   that the code before polyglot's first growth point, and the one recursion that cannot
//!   grow (dropping a nested expression), have at least the red zone. Measured without growth
//!   at the guard's maximum depth, dropping 510 nested `CASE` takes about 45 KB in release and
//!   110 KB in debug.
//!
//! A segment is allocated only when the stack left is below the red zone, and freed on return.
//! Calls that never enter polyglot (rendering, splitting, session ids) run on the caller's
//! stack.

/// Polyglot's red zone: the stack that must be left before a recursive step runs.
pub(crate) const RED_ZONE: usize = if cfg!(debug_assertions) {
    4 * 1024 * 1024
} else {
    1024 * 1024
};
/// Polyglot's segment size for a recursive step.
const STACK_SIZE: usize = 8 * 1024 * 1024;

/// Runs one level of a recursive function, or an entry into polyglot: on a new segment if less
/// than polyglot's red zone is left.
///
/// On wasm32 there is no stack to switch to: the call runs in place, and the WebAssembly
/// binding bounds the nesting depth instead.
#[inline]
pub(crate) fn grow<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(target_arch = "wasm32")]
    {
        f()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        stacker::maybe_grow(RED_ZONE, STACK_SIZE, f)
    }
}
