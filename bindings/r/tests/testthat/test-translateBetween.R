test_that("compatible mode equals translate()", {
  sql <- "SELECT TOP 10 * FROM @schema.person; USE my_schema;"
  want <- translate(sql, targetDialect = "oracle")
  got <- translateBetween(sql, from = "sql server", to = "oracle", mode = "compatible")
  expect_equal(as.character(got), as.character(want))
  expect_equal(attr(got, "sqlDialect"), "oracle")
  expect_equal(attr(got, "binds"), integer(0))
  expect_true(is.na(attr(got, "columns")))
  expect_equal(attr(got, "mode"), "compatible")
  expect_equal(nrow(attr(got, "admits")), 0L)
})

test_that("exact mode translates PostgreSQL to HANA with a catalog", {
  catalog <- data.frame(
    schema = c("CDM", "CDM"),
    table = c("PERSON", "PERSON"),
    column = c("PERSON_ID", "YEAR_OF_BIRTH"),
    type = c("INTEGER", "INTEGER"),
    stringsAsFactors = FALSE
  )
  got <- translateBetween("select person_id from person",
    from = "postgresql", to = "hana", mode = "exact", catalog = catalog
  )
  expect_match(as.character(got), "\"CDM\".\"PERSON\"", fixed = TRUE)
  expect_false(grepl("\"c1\"", as.character(got), fixed = TRUE))
  expect_equal(attr(got, "columns"), 1L)

  got <- translateBetween("select person_id from person where person_id = $1",
    from = "postgresql", to = "hana", mode = "exact", catalog = catalog, paramTypes = "int64"
  )
  expect_equal(attr(got, "binds"), 0L)
  expect_match(as.character(got), "?", fixed = TRUE)
  expect_equal(attr(got, "mode"), "exact")

  got <- translateBetween("select person_id from person where person_id = $1",
    from = "postgresql", to = "hana", mode = "exact", catalog = catalog,
    paramTypes = c("int64", "text")
  )
  admits <- attr(got, "admits")
  expect_equal(admits$used, c(TRUE, FALSE))
  expect_equal(admits$ascii, c(FALSE, FALSE))
  expect_equal(admits$maxTextUnits, c(NA_integer_, 5000L))
})

test_that("exact mode without a catalog runs preserving, and says so", {
  got <- translateBetween("SELECT a FROM t", from = "hana", to = "duckdb", mode = "exact")
  expect_equal(attr(got, "mode"), "preserving")
})

test_that("exact mode writes the target's parameter style", {
  catalog <- data.frame(
    schema = "cdm", table = "person", column = "person_id", type = "INTEGER",
    stringsAsFactors = FALSE
  )
  got <- translateBetween("select person_id from person where person_id = $1",
    from = "duckdb", to = "postgresql", mode = "exact", catalog = catalog, paramTypes = "int32"
  )
  expect_match(as.character(got), "$1", fixed = TRUE)
  expect_equal(attr(got, "binds"), 0L)
})

test_that("exact mode declines DuckDB to HANA (proven through trex's scan only)", {
  catalog <- data.frame(
    schema = "CDM", table = "PERSON", column = "PERSON_ID", type = "BIGINT",
    stringsAsFactors = FALSE
  )
  expect_error(
    translateBetween("select person_id from person",
      from = "duckdb", to = "hana", mode = "exact", catalog = catalog
    ),
    "through the native view",
    fixed = TRUE
  )
})

test_that("exact mode translates HANA to DuckDB with a catalog", {
  catalog <- data.frame(
    schema = "CDM", table = "PERSON", column = "PERSON_ID", type = "INTEGER",
    source_type = "int32", stringsAsFactors = FALSE
  )
  got <- translateBetween("SELECT \"PERSON_ID\" FROM \"CDM\".\"PERSON\" ORDER BY \"PERSON_ID\"",
    from = "hana", to = "duckdb", mode = "exact", catalog = catalog
  )
  expect_match(as.character(got), "NULLS FIRST", fixed = TRUE)
  expect_equal(attr(got, "sqlDialect"), "duckdb")
  expect_equal(attr(got, "binds"), integer(0))
  expect_equal(attr(got, "columns"), 1L)
})

test_that("an unknown mode is an error naming the modes", {
  expect_error(
    translateBetween("SELECT 1", "sql server", "oracle", mode = "fuzzy"),
    "compatible"
  )
})

test_that("a refused translation names no parameter value", {
  catalog <- data.frame(
    schema = "CDM", table = "PERSON", column = "PERSON_ID", type = "BIGINT",
    stringsAsFactors = FALSE
  )
  err <- tryCatch(
    translateBetween("select person_id from person where person_id = 'secret-value-42'",
      from = "duckdb", to = "no_such_engine", mode = "exact", catalog = catalog
    ),
    error = function(e) conditionMessage(e)
  )
  expect_type(err, "character")
  expect_false(grepl("secret-value-42", err, fixed = TRUE))
})
