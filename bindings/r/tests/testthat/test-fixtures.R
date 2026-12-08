# Bindings add no translation behaviour: R translate() must give exactly what the core gives,
# which tests/snapshots.rs pins in fixtures/snapshots/<dialect>.txt.

# The snapshot blocks of one dialect, by the id of the block's input:
# "=== <id>[ temp_emulation_schema=<s>][ single_statement]\n<sql>\n---\n<output>\n".
readSnapshot <- function(path) {
  text <- readChar(path, file.info(path)$size, useBytes = TRUE)
  Encoding(text) <- "UTF-8"
  blocks <- strsplit(text, "(^|\n)=== ", perl = TRUE)[[1]]
  blocks <- blocks[nzchar(blocks)]
  ids <- sub("[ \n].*$", "", blocks)
  bodies <- sub("^[^\n]*\n", "", blocks)
  stats::setNames(bodies, ids)
}

test_that("fixtures_match_core", {
  repo <- repoRoot()
  if (is.null(repo)) {
    skip("sqlrender-rs repository not found (set SQLRENDERRS_REPO)")
  }
  fixture <- jsonlite::fromJSON(
    file.path(repo, "fixtures", "sqlrender", "translate.json"),
    simplifyVector = FALSE
  )
  snapshots <- list()
  firstId <- list()
  prefix <- getTempTablePrefix()
  checked <- 0L
  errors <- 0L
  unknown <- 0L
  for (case in fixture$cases) {
    # tests/snapshots.rs writes each distinct input once, under its first case's id.
    key <- paste(case$sql, deparse(case$temp_emulation_schema), case$single_statement, sep = "\r")
    if (is.null(firstId[[key]])) {
      firstId[[key]] <- case$id
    }
    dialect <- case$dialect
    if (!dialect %in% listSupportedDialects()$dialect) {
      # No snapshot: an unknown dialect is an argument error before any translation.
      expect_error(translate(case$sql, targetDialect = dialect), "Must be element of set")
      unknown <- unknown + 1L
      checked <- checked + 1L
      next
    }
    if (is.null(snapshots[[dialect]])) {
      snapshots[[dialect]] <- readSnapshot(
        file.path(repo, "fixtures", "snapshots", paste0(gsub(" ", "_", dialect), ".txt"))
      )
    }
    body <- snapshots[[dialect]][[firstId[[key]]]]
    head <- paste0(case$sql, "\n---\n")
    expect_true(startsWith(body, head), label = paste(case$id, "snapshot input"))
    expected <- sub("\n$", "", substring(body, nchar(head) + 1))
    # The snapshots use the fixture's session id; R translate() uses the global one.
    expected <- gsub(fixture$session_id, prefix, expected, fixed = TRUE)

    translateFun <- if (isTRUE(case$single_statement)) translateSingleStatement else translate
    got <- tryCatch(
      suppressWarnings(as.character(translateFun(
        case$sql,
        targetDialect = dialect,
        tempEmulationSchema = case$temp_emulation_schema
      ))),
      error = function(e) paste0("ERROR: ", conditionMessage(e))
    )
    if (startsWith(expected, "ERROR: ")) {
      errors <- errors + 1L
    }
    expect_equal(got, expected, label = case$id)
    checked <- checked + 1L
  }
  expect_equal(
    checked, length(fixture$cases),
    label = sprintf(
      "fixtures_match_core: cases checked (%d expected core errors, %d unknown dialects)",
      errors, unknown
    )
  )
})
