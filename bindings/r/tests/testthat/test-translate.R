# Expected values are SqlRender 1.20.0's outputs unless said otherwise. Where sqlrender-core
# deliberately differs from SqlRender, they are the core's.

test_that("translate translates and marks the dialect", {
  sql <- translate("USE my_schema;", targetDialect = "oracle")
  expect_equal(as.character(sql), "ALTER SESSION SET current_schema = my_schema;")
  expect_equal(attr(sql, "sqlDialect"), "oracle")
})

test_that("translate keeps the attributes of its input", {
  sql <- translate(structure("SELECT 1", myAttr = "x"), "postgresql")
  expect_equal(attr(sql, "myAttr"), "x")
})

test_that("translateSingleStatement drops the trailing semicolon", {
  sql <- translateSingleStatement("USE my_schema;", targetDialect = "oracle")
  expect_equal(as.character(sql), "ALTER SESSION SET current_schema = my_schema")
  expect_equal(attr(sql, "sqlDialect"), "oracle")
})

test_that("translateSingleStatement refuses more than one statement", {
  expect_error(
    translateSingleStatement("SELECT 1; SELECT 2;", "oracle"),
    "SQL contains more than one statement"
  )
})

# SqlRender writes "#t ;" as "<schema>.<session id>t ;"; the core drops the space.
test_that("temp tables use the session id and the temp emulation schema", {
  prefix <- getTempTablePrefix()
  expect_match(prefix, "^[a-z][a-z0-9]{7}$")
  expect_equal(getTempTablePrefix(), prefix)
  expect_equal(
    as.character(translate("SELECT * FROM #t;", "oracle", tempEmulationSchema = "scratch")),
    sprintf("SELECT * FROM scratch.%st;", prefix)
  )
  oldOptions <- options(sqlRenderTempEmulationSchema = "opt_schema")
  on.exit(options(oldOptions))
  expect_equal(
    as.character(translate("SELECT * FROM #t;", "oracle")),
    sprintf("SELECT * FROM opt_schema.%st;", prefix)
  )
})

test_that("oracleTempSchema is deprecated and used as the temp emulation schema", {
  rlang::reset_warning_verbosity("oracleTempSchema")
  expect_warning(
    sql <- translate("SELECT * FROM #t;", "oracle", oracleTempSchema = "s2"),
    "The 'oracleTempSchema' argument is deprecated. Use 'tempEmulationSchema' instead.",
    fixed = TRUE
  )
  expect_equal(as.character(sql), sprintf("SELECT * FROM s2.%st;", getTempTablePrefix()))
})

test_that("translated SQL is not translated again", {
  rlang::reset_warning_verbosity("alreadyTranslated")
  sql <- translate("SELECT 1", "postgresql")
  expect_warning(again <- translate(sql, "oracle"), "already been translated")
  expect_identical(again, sql)
})

test_that("too long temp table names give SqlRender's warning", {
  name <- paste0("#", strrep("a", 60))
  expect_warning(
    translate(sprintf("CREATE TABLE %s (x INT);", name), "oracle"),
    sprintf(
      "Temp table name '%s' is too long. Temp table names should be shorter than 55 characters to prevent some DMBSs from throwing an error.",
      name
    ),
    fixed = TRUE
  )
})

test_that("an unknown dialect is an argument error", {
  expect_error(translate("SELECT 1", "foo"), "Must be element of set")
  expect_error(translateSingleStatement("SELECT 1", "foo"), "Must be element of set")
})

test_that("the deprecated translateSql returns SqlRender's list", {
  expect_warning(x <- translateSql("USE my_schema;", "oracle"), "deprecated")
  expect_equal(x$originalSql, "USE my_schema;")
  expect_equal(as.character(x$sql), "ALTER SESSION SET current_schema = my_schema;")
})

test_that("splitSql splits statements", {
  expect_equal(
    splitSql("SELECT * INTO a FROM b; USE x; DROP TABLE c;"),
    c("SELECT * INTO a FROM b", "USE x", "DROP TABLE c")
  )
  expect_error(splitSql(c("a", "b")))
})

test_that("listSupportedDialects has SqlRender's columns and dialects", {
  dialects <- listSupportedDialects()
  expect_s3_class(dialects, "data.frame")
  expect_equal(names(dialects), c("dialect", "description"))
  expect_type(dialects$dialect, "character")
  expect_type(dialects$description, "character")
  sqlRender <- c(
    "sql server", "oracle", "postgresql", "pdw", "impala", "netezza", "bigquery", "spark",
    "sqlite", "redshift", "hive", "sqlite extended", "duckdb", "snowflake", "synapse", "iris"
  )
  # SqlRender's dialects in SqlRender's order, then the ones it does not have.
  expect_equal(dialects$dialect[seq_along(sqlRender)], sqlRender)
  expect_true("trexdb" %in% dialects$dialect)
  expect_false(anyNA(dialects$description))
  expect_equal(
    dialects$description[dialects$dialect == "synapse"],
    "Azure Synapse Analytics Dedicated"
  )
})

test_that("utf8_round_trip", {
  utf8 <- "SELECT 'café 中文 \U0001F600' AS x FROM t WHERE y = 'ü';"
  for (dialect in c("postgresql", "oracle", "sql server")) {
    out <- translate(utf8, dialect)
    expect_equal(Encoding(as.character(out)), "UTF-8")
    expect_match(out, "café 中文 \U0001F600", fixed = TRUE)
    expect_match(out, "'ü'", fixed = TRUE)
  }
  # latin1-encoded input is converted, not read as UTF-8 bytes.
  latin1 <- iconv("SELECT 'café' AS x", from = "UTF-8", to = "latin1")
  expect_equal(Encoding(latin1), "latin1")
  expect_equal(as.character(translate(latin1, "postgresql")), "SELECT 'café' AS x")
  expect_equal(splitSql(latin1), "SELECT 'café' AS x")
  expect_equal(render(latin1), "SELECT 'café' AS x")
  # So are latin1 parameter values.
  value <- iconv("été", from = "UTF-8", to = "latin1")
  expect_equal(render("SELECT '@a'", a = value), "SELECT 'été'")
  # Native ("unknown") encoding.
  native <- enc2native("SELECT 'café'")
  expect_equal(as.character(translate(native, "postgresql")), "SELECT 'café'")
  # Bytes that are not valid UTF-8 are an R error, not undefined behaviour in Rust.
  bad <- "SELECT '\xff'"
  Encoding(bad) <- "bytes"
  expect_error(translate(bad, "postgresql"), "UTF-8")
})

test_that("panic_becomes_error", {
  # Nesting deeper than polyglot's depth limit: the core's guard stops the translation with an
  # Engine error, which must be an R error.
  deep <- sprintf("SELECT %s1%s", strrep("(", 5000), strrep(")", 5000))
  err <- expect_error(translate(deep, "duckdb"), "E_GUARD_")
  expect_s3_class(err, "rlang_error")
  # 5000 rows in one VALUES list are within the guard for iris (the core rewrites them into a
  # UNION ALL chain), so they translate.
  rows <- paste(sprintf("(%d)", seq_len(5000)), collapse = ", ")
  expect_equal(
    as.character(translate(sprintf("INSERT INTO t (a) VALUES %s;", rows), "iris")),
    sprintf(
      "INSERT INTO t (a) %s;",
      paste(sprintf("SELECT %d", seq_len(5000)), collapse = " UNION ALL ")
    )
  )
  # A panic inside the core's guard is an R error. (A panic outside the guard is caught by
  # extendr too, but Rust's default panic hook prints it to stderr, so it is not tested here.)
  expect_error(SqlRenderRs:::.unwrap(SqlRenderRs:::rs_test_panic(TRUE)), "test panic")
  # The session goes on.
  expect_equal(as.character(translate("SELECT 1;", "postgresql")), "SELECT 1;")
})
