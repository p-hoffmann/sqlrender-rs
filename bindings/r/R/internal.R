# Helpers between the exported functions and the Rust routines in R/extendr-wrappers.R.

# The Rust routines read strings as UTF-8, so every string goes through here first.
.utf8 <- function(x) {
  x <- enc2utf8(as.character(x))
  if (!all(validUTF8(x))) {
    abort("SQL and parameter values must be valid UTF-8 (or convertible to it with enc2utf8())")
  }
  x
}

# A Rust routine returns its value, or an object of class `sqlrenderrs_error` holding the
# core's error message.
.unwrap <- function(x) {
  if (inherits(x, "sqlrenderrs_error")) {
    abort(x$message, call = NULL)
  }
  x
}
