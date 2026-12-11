# Usage: Rscript tools/hades/run_tests.R <package> <tests directory> <output prefix> [dbms option]
#
# Runs the testthat suite in <tests directory> against the installed <package> and writes
# <output prefix>.xml (JUnit) and <output prefix>.json (one record per test_that() block, read
# by compare.py). With a fourth argument, sets options(dbms = ...) first (FeatureExtraction's
# tests pick their database that way).
#
# HADES_VARIANT=stock or ours says which SqlRender must be loaded: the CRAN package, or the shim
# in tools/hades/SqlRender that forwards to SqlRenderRs. A mismatch stops the run.
args <- commandArgs(trailingOnly = TRUE)
stopifnot(length(args) %in% c(3, 4))
package <- args[1]
testsDir <- normalizePath(args[2])
prefix <- args[3]
if (length(args) == 4) {
  options(dbms = args[4])
}
dir.create(dirname(prefix), recursive = TRUE, showWarnings = FALSE)
prefix <- file.path(normalizePath(dirname(prefix)), basename(prefix))

# Which SqlRender? --------------------------------------------------------------------------------
variant <- Sys.getenv("HADES_VARIANT")
description <- packageDescription("SqlRender")
isShim <- !is.null(description$SqlRenderShim)
message(sprintf(
  "SqlRender %s from %s%s",
  description$Version,
  dirname(dirname(attr(description, "file"))),
  if (isShim) sprintf(" (shim, forwards to SqlRenderRs %s)", packageVersion("SqlRenderRs")) else ""
))
if (variant == "ours" && !isShim) {
  stop("HADES_VARIANT=ours but SqlRender is not the SqlRenderRs shim: ", attr(description, "file"))
}
if (variant == "stock" && isShim) {
  stop("HADES_VARIANT=stock but SqlRender is the SqlRenderRs shim: ", attr(description, "file"))
}
if (!variant %in% c("stock", "ours")) {
  stop("set HADES_VARIANT to stock or ours")
}
message(sprintf("%s %s", package, packageVersion(package)))

# The shim appends each failed translation (its statement and input) to this file, which
# compare.py reads to show the SQL a "parse error in statement N" is about.
translateErrors <- paste0(prefix, ".translate-errors.jsonl")
unlink(translateErrors)
Sys.setenv(HADES_TRANSLATE_ERRORS = translateErrors)

# Run the tests -----------------------------------------------------------------------------------
library(testthat)
# ProgressReporter stops the whole run after 10 failures by default.
options(testthat.progress.max_fails = Inf)
junit <- JunitReporter$new(file = paste0(prefix, ".xml"))
reporter <- MultiReporter$new(list(ProgressReporter$new(show_praise = FALSE), junit))
setupError <- NULL
results <- tryCatch(
  test_dir(
    testsDir,
    package = package,
    load_package = "installed",
    reporter = reporter,
    stop_on_failure = FALSE,
    stop_on_warning = FALSE
  ),
  error = function(e) {
    setupError <<- conditionMessage(e)
    NULL
  }
)

# The SqlRender namespace the tests used.
loaded <- getNamespaceInfo(asNamespace("SqlRender"), "path")
message("SqlRender namespace loaded from ", loaded)
if ((variant == "ours") != !is.null(packageDescription("SqlRender", lib.loc = dirname(loaded))$SqlRenderShim)) {
  stop("the SqlRender namespace loaded is not the one for HADES_VARIANT=", variant, ": ", loaded)
}

# One record per test ---------------------------------------------------------------------------
records <- list()
if (!is.null(setupError)) {
  records[[1]] <- list(id = "(test run)", status = "failed", messages = list(setupError))
}
seen <- character()
for (test in results) {
  id <- sprintf("%s::%s", test$file, test$test %||% "(outside test_that)")
  n <- sum(seen == id)
  seen <- c(seen, id)
  if (n > 0) id <- sprintf("%s#%d", id, n + 1)
  failed <- Filter(function(e) inherits(e, c("expectation_failure", "expectation_error")), test$results)
  skipped <- Filter(function(e) inherits(e, "expectation_skip"), test$results)
  status <- if (length(failed) > 0) "failed" else if (length(skipped) > 0) "skipped" else "passed"
  shown <- if (status == "failed") failed else if (status == "skipped") skipped else list()
  records[[length(records) + 1]] <- list(
    id = id,
    status = status,
    seconds = round(test$real, 1),
    messages = lapply(shown, function(e) substr(conditionMessage(e), 1, 20000))
  )
}
jsonlite::write_json(
  list(package = package, variant = variant, sqlrender = description$Version, tests = records),
  paste0(prefix, ".json"),
  auto_unbox = TRUE,
  pretty = TRUE
)
counts <- table(factor(vapply(records, `[[`, "", "status"), c("passed", "failed", "skipped")))
message(sprintf("%s: %s", basename(prefix), paste(names(counts), counts, sep = " ", collapse = ", ")))
