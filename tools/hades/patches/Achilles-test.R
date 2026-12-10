# Added by tools/hades/run.sh as the last test file. achilles() logs an analysis whose SQL fails
# and carries on, so test-postgres.R and test-mssql.R pass regardless; each failed analysis
# leaves output/achillesError_<analysis id>.txt (the error and the SQL) in the tests directory.
test_that("Achilles analyses ran without SQL errors", {
  errors <- list.files("output", pattern = "^achillesError", full.names = TRUE, recursive = TRUE)
  for (file in errors) {
    report <- paste(readLines(file, warn = FALSE), collapse = "\n")
    fail(sprintf("%s:\n%s", basename(file), substr(report, 1, 4000)))
  }
  succeed()
})
