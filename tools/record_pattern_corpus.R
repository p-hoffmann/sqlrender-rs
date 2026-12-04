#!/usr/bin/env Rscript
# Usage: Rscript record_pattern_corpus.R <SqlRender path> <out json>
# Builds one case per row of SqlRender's inst/csv/replacementPatterns.csv: the T-SQL source
# pattern is instantiated with deterministic values, then translated by real SqlRender.
# Rows are recorded for the row's own target dialect; rows of the SQL Server family
# (sql server, pdw, synapse) are also recorded for each other member of that family.
# Rows that don't instantiate to something translatable are dropped (see `dropReason`).
args <- commandArgs(TRUE)
if (length(args) != 2) stop("usage: record_pattern_corpus.R <SqlRender path> <out json>")
srPath <- normalizePath(args[1]); outFile <- args[2]
lib <- tempfile("sqlrender-lib-"); dir.create(lib)
on.exit(unlink(lib, recursive = TRUE), add = TRUE)
status <- system2("R", c("CMD", "INSTALL", "--no-test-load", paste0("--library=", lib), shQuote(srPath)),
                  stdout = FALSE, stderr = FALSE)
if (status != 0) stop("R CMD INSTALL failed")
suppressMessages({ library(SqlRender, lib.loc = lib); library(jsonlite) })
commit <- trimws(system2("git", c("-C", shQuote(srPath), "rev-parse", "HEAD"), stdout = TRUE))

lines <- readLines(file.path(srPath, "inst", "csv", "replacementPatterns.csv"), warn = FALSE)
# SqlRender escapes embedded quotes as \" ; hide them from the CSV reader and restore after
lines <- gsub('\\"', "\001", lines, fixed = TRUE)
csv <- read.csv(text = lines, stringsAsFactors = FALSE, colClasses = "character", quote = "\"",
                comment.char = "", strip.white = FALSE)
for (col in names(csv)) csv[[col]] <- gsub("\001", "\"", csv[[col]], fixed = TRUE)
# csv row number = 1-based data row (header excluded)
family <- c("sql server", "pdw", "synapse")

numericSlots <- c("days", "months", "years", "weeks", "hours", "minutes", "seconds", "ms", "rows",
                  "quarters", "number", "n", "precision", "scale", "length", "start_pos", "len")
dateSlots <- c("date", "datetime", "start", "end", "d", "date1", "date2", "startdate", "enddate",
               "timestamp", "datetime1", "datetime2")
stringSlots <- c("string", "char", "pattern", "str", "separator")
stmtStart <- "^\\s*(SELECT|WITH|CREATE|INSERT|DROP|ALTER|IF|DELETE|UPDATE|TRUNCATE|MERGE|EXEC|DECLARE|USE)\\b"

# Date-shaped slots are columns, not literals: SqlRender rewrites `'literal' +` to `||`, which would
# test that string rule instead of the date rule.
# Returns list(sql=...) or list(drop="reason")
instantiate <- function(p) {
  p <- gsub("\\\\n", "\n", p)
  if (grepl("<[A-Za-z_]+>", p) || grepl("HINT", p)) return(list(drop = "internal marker or hint"))
  # fix-up rows that only match SqlRender's own intermediate text (the PDW commit guard it
  # inserts before DDL); their instantiation is not input anyone writes
  if (grepl("XACT_STATE()", p, fixed = TRUE)) return(list(drop = "internal fix-up"))
  if (grepl("--|/\\*", p)) return(list(drop = "comment"))
  # a quoted slot in a date cast is a yyyymmdd string, not an arbitrary string
  if (grepl("as date", p, ignore.case = TRUE)) p <- gsub("'@[A-Za-z_][A-Za-z0-9_]*'", "'20200101'", p)
  # regex-carrying placeholders: @([0-9]+)rows, @([a-z0-9_]+)a ...
  m <- regmatches(p, gregexpr("@\\(\\[[^]]*\\][+*]?\\)[A-Za-z_]+", p))[[1]]
  for (x in unique(m)) {
    cls <- sub("^@\\((.*)\\)[A-Za-z_]+$", "\\1", x)
    val <- if (grepl("0-9", cls) && !grepl("a-z", cls)) "1" else "c1"
    p <- gsub(x, val, p, fixed = TRUE)
  }
  if (grepl("@\\(", p) || grepl("\\.\\.\\.", p)) return(list(drop = "regex syntax"))
  names <- unique(regmatches(p, gregexpr("@@?[A-Za-z_][A-Za-z0-9_]*", p))[[1]])
  nc <- 0; nt <- 0
  # longest names first so @date2 isn't clobbered by @date
  for (nm in names[order(-nchar(names))]) {
    bare <- sub("^@@?", "", nm)
    pos <- regexpr(nm, p, fixed = TRUE)
    before <- substr(p, max(1, pos - 12), pos - 1)
    val <- if (tolower(bare) == "condition") "c1 = 1"
    else if (tolower(bare) %in% numericSlots) "1"
    else if (tolower(bare) %in% dateSlots) { nc <- nc + 1; paste0("c", nc) }
    else if (tolower(bare) %in% stringSlots) "'a'"
    else if (grepl("(FROM|INTO|TABLE|JOIN|UPDATE|EXISTS)\\s+$", before, ignore.case = TRUE)) { nt <- nt + 1; paste0("t", nt) }
    else if (grepl("(AS\\s*\\(|\\(\\s*)$", before, ignore.case = TRUE) && grepl("^(b|d|f|h|j|l|query|statement)$", bare)) "SELECT c1 FROM t1"
    else if (grepl("AS\\s+$", before, ignore.case = TRUE) && grepl("^(b|d|f|h|j|l|query|statement)$", bare)) "(SELECT c1 FROM t1)"
    else { nc <- nc + 1; paste0("c", nc) }
    p <- gsub(paste0(nm, "(?![A-Za-z0-9_])"), val, p, perl = TRUE)
  }
  # structural validity (no T-SQL parser is available to R): drop instantiations that cannot be
  # valid T-SQL because a slot was a type, a keyword or a fragment
  if (grepl("CAST\\(([^()]|\\([^()]*\\))*\\)", p, ignore.case = TRUE) &&
      !grepl("CAST\\((([^()]|\\([^()]*\\))*)\\bAS\\b", p, ignore.case = TRUE)) return(list(drop = "cast without AS"))
  if (grepl("\\b[A-Za-z_][A-Za-z0-9_]* '[^']*' [A-Za-z_]", p)) return(list(drop = "invalid select list"))
  p <- sub("^(\\s*ALTER TABLE \\S+ ADD )(c[0-9]+)(, (c[0-9]+))?;?\\s*$",
           "\\1\\2 INT\\3", p, ignore.case = TRUE)
  p <- sub("(, c[0-9]+)$", "\\1 INT", p)
  p <- sub("^(\\s*ALTER TABLE \\S+ ALTER COLUMN c[0-9]+ )c[0-9]+", "\\1INT", p, ignore.case = TRUE)
  if (!grepl(stmtStart, p, ignore.case = TRUE)) {
    if (grepl("^\\s*(N?VARCHAR|N?CHAR|DECIMAL|NUMERIC|INT|BIGINT|SMALLINT|TINYINT|FLOAT|REAL|DEFAULT|NOT|AS|NULL|ON|IS|DATE|DATETIME)\\b", p, ignore.case = TRUE) &&
        !grepl("^\\s*(DATE|DATETIME)[A-Z]+\\(", p, ignore.case = TRUE)) return(list(drop = "type or keyword fragment"))
    # expression pattern: needs a function call or operator, balanced parentheses
    if (!grepl("[A-Za-z_]+\\(", p) && !grepl("^\\s*[+|]", p) && !grepl("\\+|\\|\\|", p)) return(list(drop = "fragment"))
    if (grepl("^\\s*[+.]", p) || grepl("[+.]\\s*$", p)) return(list(drop = "fragment"))
    if (grepl("\\s(NOT )?NULL\\s*$|\\bAS\\s*$", p, ignore.case = TRUE)) return(list(drop = "fragment"))
    p <- paste0("SELECT ", p, " FROM t1")
  }
  open <- lengths(regmatches(p, gregexpr("(", p, fixed = TRUE)))
  close <- lengths(regmatches(p, gregexpr(")", p, fixed = TRUE)))
  if (open != close) return(list(drop = "unbalanced parentheses"))
  p <- sub("\\s+$", "", p)
  if (!grepl(";\\s*$", p)) p <- paste0(p, ";")
  list(sql = p)
}

tempSchema <- "temp_schema"
cases <- list(); dropped <- list()
for (i in seq_len(nrow(csv))) {
  to <- csv$To[i]
  inst <- instantiate(csv$Pattern[i])
  if (!is.null(inst$drop)) { dropped[[length(dropped) + 1]] <- list(row = i, to = to, why = inst$drop); next }
  sql <- inst$sql
  targets <- unique(c(to, if (to %in% family) family))
  for (d in targets) {
    r <- tryCatch(list(v = SqlRender::translate(sql, d, tempEmulationSchema = tempSchema), e = NULL),
                  error = function(e) list(v = NULL, e = conditionMessage(e)))
    # drop cases where SqlRender's output lost the statement's content (junk instantiation)
    if (is.null(r$e) && grepl("^\\s*SELECT\\s*(FROM|;|$)", r$v, ignore.case = TRUE)) {
      dropped[[length(dropped) + 1]] <- list(row = i, to = d, why = "output lost content"); next
    }
    cases[[length(cases) + 1]] <- list(
      id = paste0(d, ":", i), source_pattern = csv$Pattern[i], sql = sql, dialect = d,
      temp_emulation_schema = tempSchema,
      expected = if (is.null(r$e)) as.character(r$v) else NA,
      expected_error = if (is.null(r$e)) NA else r$e)
  }
}
# Pin the random session prefix so re-recording is diff-stable.
session <- "abcdefgh"
real <- SqlRender::getTempTablePrefix()
for (k in seq_along(cases)) if (!is.na(cases[[k]]$expected))
  cases[[k]]$expected <- gsub(real, session, cases[[k]]$expected, fixed = TRUE)
write_json(list(source_commit = commit, session_id = session, cases = cases), outFile,
           auto_unbox = TRUE, na = "null", null = "null", pretty = TRUE, digits = NA)
cat("csv rows:", nrow(csv), " kept rows:", length(unique(sub(".*:", "", vapply(cases, `[[`, "", "id")))),
    " dropped:", length(dropped), "\n", file = stderr())
cat("dropped by reason:\n", file = stderr()); print(table(vapply(dropped, `[[`, "", "why")))
cat("cases per dialect:\n", file = stderr()); print(table(vapply(cases, `[[`, "", "dialect")))
cat("errors:", sum(vapply(cases, function(x) !is.na(x$expected_error), TRUE)), "\n", file = stderr())
