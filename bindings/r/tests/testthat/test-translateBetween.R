test_that("compatible mode equals translate()", {
  sql <- "SELECT TOP 10 * FROM @schema.person; USE my_schema;"
  want <- translate(sql, targetDialect = "oracle")
  got <- translateBetween(sql, from = "sql server", to = "oracle", mode = "compatible")
  expect_equal(as.character(got), as.character(want))
  expect_equal(attr(got, "sqlDialect"), "oracle")
  expect_equal(attr(got, "binds"), integer(0))
  expect_true(is.na(attr(got, "columns")))
})

test_that("exact mode translates DuckDB to HANA with a catalog", {
  catalog <- data.frame(
    schema = c("CDM", "CDM"),
    table = c("PERSON", "PERSON"),
    column = c("PERSON_ID", "YEAR_OF_BIRTH"),
    type = c("BIGINT", "INTEGER"),
    stringsAsFactors = FALSE
  )
  got <- translateBetween("select person_id from person",
    from = "duckdb", to = "hana", mode = "exact", catalog = catalog
  )
  expect_equal(
    as.character(got),
    "SELECT \"PERSON\".\"PERSON_ID\" AS \"c1\" FROM \"CDM\".\"PERSON\""
  )
  expect_equal(attr(got, "columns"), 1L)

  got <- translateBetween("select person_id from person where person_id = $1",
    from = "duckdb", to = "hana", mode = "exact", catalog = catalog, paramTypes = "int64"
  )
  expect_equal(attr(got, "binds"), 0L)
  expect_match(as.character(got), "CAST(? AS BIGINT)", fixed = TRUE)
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
