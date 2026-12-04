#!/usr/bin/env Rscript
# Usage: Rscript record_sqlrender_fixtures.R <SqlRender path> <out dir>
# Installs SqlRender into a temp library, runs its testthat files with recording
# wrappers around render/translate/translateSingleStatement/splitSql, and writes
# render.json, split.json, translate.json.
args <- commandArgs(TRUE)
if (length(args) != 2) stop("usage: record_sqlrender_fixtures.R <SqlRender path> <out dir>")
srPath <- normalizePath(args[1]); outDir <- args[2]
dir.create(outDir, recursive = TRUE, showWarnings = FALSE)
lib <- tempfile("sqlrender-lib-"); dir.create(lib)
on.exit(unlink(lib, recursive = TRUE), add = TRUE)
status <- system2("R", c("CMD", "INSTALL", "--no-test-load", paste0("--library=", lib), shQuote(srPath)),
                  stdout = FALSE, stderr = FALSE)
if (status != 0) stop("R CMD INSTALL failed")
suppressMessages({
  library(SqlRender, lib.loc = lib)
  library(testthat); library(jsonlite)
})
commit <- trimws(system2("git", c("-C", shQuote(srPath), "rev-parse", "HEAD"), stdout = TRUE))

test_that <- function(desc, code) invisible(try(code, silent = TRUE))

fileName <- NULL; counter <- 0
res <- list(render = list(), split = list(), translate = list())
asStr <- function(v) if (length(v) > 1) paste(v, collapse = ",") else as.character(v)
add <- function(kind, entry) {
  counter <<- counter + 1
  res[[kind]][[length(res[[kind]]) + 1]] <<- c(list(id = paste0(fileName, ":", counter)), entry)
}

capture <- function(expr) {
  tryCatch(list(value = expr, error = NULL),
           error = function(e) list(value = NULL, error = conditionMessage(e)))
}
tempSchema <- function(x) if (is.null(x)) NA else as.character(x)

translate <- function(sql, targetDialect, tempEmulationSchema = getOption("sqlRenderTempEmulationSchema"),
                      oracleTempSchema = NULL) {
  r <- capture(SqlRender::translate(sql, targetDialect, tempEmulationSchema = tempEmulationSchema,
                                    oracleTempSchema = oracleTempSchema))
  add("translate", list(sql = sql, dialect = targetDialect, temp_emulation_schema = tempSchema(tempEmulationSchema),
                        single_statement = FALSE,
                        expected = if (is.null(r$error)) as.character(r$value) else NA,
                        expected_error = if (is.null(r$error)) NA else r$error))
  if (!is.null(r$error)) stop(r$error)
  r$value
}
translateSingleStatement <- function(sql, targetDialect, tempEmulationSchema = getOption("sqlRenderTempEmulationSchema"),
                                     oracleTempSchema = NULL) {
  r <- capture(SqlRender::translateSingleStatement(sql, targetDialect, tempEmulationSchema = tempEmulationSchema,
                                                   oracleTempSchema = oracleTempSchema))
  add("translate", list(sql = sql, dialect = targetDialect, temp_emulation_schema = tempSchema(tempEmulationSchema),
                        single_statement = TRUE,
                        expected = if (is.null(r$error)) as.character(r$value) else NA,
                        expected_error = if (is.null(r$error)) NA else r$error))
  if (!is.null(r$error)) stop(r$error)
  r$value
}
render <- function(sql, warnOnMissingParameters = TRUE, ...) {
  p <- list(...)
  params <- lapply(p, asStr)
  r <- capture(SqlRender::render(sql, warnOnMissingParameters = warnOnMissingParameters, ...))
  add("render", list(sql = sql, params = if (length(params)) params else setNames(list(), character(0)),
                     warn_on_missing = isTRUE(warnOnMissingParameters),
                     expected = if (is.null(r$error)) as.character(r$value) else NA,
                     expected_error = if (is.null(r$error)) NA else r$error))
  if (!is.null(r$error)) stop(r$error)
  r$value
}
splitSql <- function(sql) {
  r <- capture(SqlRender::splitSql(sql))
  add("split", list(sql = sql, expected = if (is.null(r$error)) as.list(as.character(r$value)) else NA,
                    expected_error = if (is.null(r$error)) NA else r$error))
  if (!is.null(r$error)) stop(r$error)
  r$value
}

files <- sort(Sys.glob(file.path(srPath, "tests", "testthat", "test-*.R")))
for (f in files) {
  fileName <- sub("\\.R$", "", basename(f)); counter <- 0
  env <- new.env(parent = globalenv())
  try(suppressWarnings(suppressMessages(source(f, local = env))), silent = TRUE)
}
session <- SqlRender::getTempTablePrefix()
for (k in names(res)) {
  write_json(list(source_commit = commit, session_id = session, cases = res[[k]]),
             file.path(outDir, paste0(k, ".json")), auto_unbox = TRUE, na = "null", null = "null",
             pretty = TRUE, digits = NA)
  cat(k, ":", length(res[[k]]), "cases\n")
}
d <- table(vapply(res$translate, function(x) x$dialect, ""))
cat("translate cases per dialect:\n"); print(d)
cat("translate cases per file:\n"); print(table(sub(":.*", "", vapply(res$translate, `[[`, "", "id"))))
cat("render per file:\n"); print(table(sub(":.*", "", vapply(res$render, `[[`, "", "id"))))
cat("split per file:\n"); print(table(sub(":.*", "", vapply(res$split, `[[`, "", "id"))))
cat("errors:", sum(vapply(res$translate, function(x) !is.na(x$expected_error), TRUE)), "\n")
