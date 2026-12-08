# The deepest SQL the core's complexity guard accepts translates for every target without
# overflowing R's C stack (an overflow would end the R session): the core grows its own stack.
# Mirrors crates/sqlrender-core/tests/deep_nesting.rs.

nestedCase <- function(depth) {
  s <- "1"
  for (i in seq_len(depth)) {
    s <- sprintf("CASE WHEN a = 1 THEN %s ELSE 0 END", s)
  }
  sprintf("SELECT %s FROM t;", s)
}

nestedParens <- function(depth) {
  sprintf("SELECT %s1%s FROM t;", strrep("(", depth), strrep(")", depth))
}

# The guard's maximum depths: 510 nested CASE, 511 nested parentheses.
maxCase <- 510
maxParens <- 511

expectTranslatesEverywhere <- function(sql, marker, depth) {
  dialects <- listSupportedDialects()$dialect
  expect_equal(length(dialects), 17)
  for (dialect in dialects) {
    out <- as.character(translate(sql, dialect))
    # BigQuery lower-cases keywords.
    levels <- lengths(regmatches(out, gregexpr(marker, out, ignore.case = TRUE)))
    expect_true(levels >= depth, label = sprintf("%s keeps %d of %d levels", dialect, levels, depth))
  }
}

test_that("deepest nested CASE translates for every dialect", {
  expectTranslatesEverywhere(nestedCase(maxCase), "CASE", maxCase)
})

test_that("deepest nested parentheses translate for every dialect", {
  expectTranslatesEverywhere(nestedParens(maxParens), "\\(", maxParens)
})

test_that("one level deeper is the guard's error", {
  expect_error(translate(nestedCase(maxCase + 1), "postgresql"), "E_GUARD_")
  expect_error(translate(nestedParens(maxParens + 1), "postgresql"), "E_GUARD_")
  expect_equal(as.character(translate("SELECT 1;", "postgresql")), "SELECT 1;")
})
