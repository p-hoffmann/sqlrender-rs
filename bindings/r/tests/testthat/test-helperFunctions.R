# Ported from SqlRender's tests/testthat/test-helperFunctions.R (https://github.com/OHDSI/SqlRender),
# version 1.20.0, Copyright Observational Health Data Sciences and Informatics, licensed under the
# Apache License, Version 2.0 (see LICENSE.note).
#
# Changes:
# - The loadRenderTranslateSql and createRWrapperForSql cases read the SQL files of this package
#   (inst/sql, copied from SqlRender's) with packageName = "SqlRenderRs" instead of "SqlRender".
# - The createRWrapperForSql case suppresses its messages, so the test output stays clean.
# - expect_equivalent() (deprecated in testthat's 3rd edition) is expect_equal(ignore_attr = TRUE).
# - The translateSqlFile case expects sqlrender-core's output, which spaces the interval
#   differently.
# - The cases after "camelCaseToSnakeCaseNames" are new. Their expected values are the output of
#   SqlRender 1.20.0 for the same calls, except where a comment says the translation is
#   sqlrender-core's.

library("testthat")

# test_that("Designed to fail", {
#   expect_true(FALSE)
# })

test_that("SQL read write", {
  fileName <- tempfile()
  sql1 <- "SELECT * FROM table"
  writeSql(sql1, fileName)
  sql2 <- readSql(fileName)
  file.remove(fileName)
  expect_equal(sql1, sql2)
})

test_that("renderSqlFile", {
  fileName1 <- tempfile()
  fileName2 <- tempfile()
  sql1 <- "SELECT * FROM @table"
  writeSql(sql1, fileName1)
  renderSqlFile(fileName1, fileName2, table = "person")
  sql2 <- readSql(fileName2)
  file.remove(fileName1)
  file.remove(fileName2)
  expect_equal(sql2, "SELECT * FROM person")
})

test_that("translateSqlFile", {
  fileName1 <- tempfile()
  fileName2 <- tempfile()
  sql1 <- "SELECT DATEADD(dd,1,observation_period_start_date) FROM observation_period"
  writeSql(sql1, fileName1)
  translateSqlFile(fileName1, fileName2, targetDialect = "postgresql")
  sql2 <- readSql(fileName2)
  file.remove(fileName1)
  file.remove(fileName2)
  # sqlrender-core's output (SqlRender 1.20.0 gives
  # "SELECT (observation_period_start_date + 1*INTERVAL'1 day') FROM observation_period").
  expect_equal(
    sql2,
    "SELECT (observation_period_start_date + 1 * INTERVAL '1 day') FROM observation_period",
    ignore_attr = TRUE
  )
})

test_that("Warning in translateSqlFile when using oracleTempSchema", {
  fileName1 <- tempfile()
  fileName2 <- tempfile()
  sql1 <- "SELECT DATEADD(dd,1,observation_period_start_date) FROM observation_period"
  writeSql(sql1, fileName1)
  clearWarningBlock()
  expect_warning(translateSqlFile(fileName1, fileName2, targetDialect = "oracle", oracleTempSchema = "scratch"))
  file.remove(fileName1)
  file.remove(fileName2)
})

test_that("snakeCaseToCamelCase", {
  string1 <- "cdm_database_schema"
  string2 <- snakeCaseToCamelCase(string1)
  expect_equal(string2, "cdmDatabaseSchema")

  string1 <- "EXPOSURE_ID_1"
  string2 <- snakeCaseToCamelCase(string1)
  expect_equal(string2, "exposureId1")
})

test_that("camelCaseToSnakeCase ", {
  string1 <- "cdmDatabaseSchema"
  string2 <- camelCaseToSnakeCase(string1)
  expect_equal(string2, "cdm_database_schema")

  string1 <- "exposureId1"
  string2 <- camelCaseToSnakeCase(string1)
  expect_equal(string2, "exposure_id_1")
})

test_that("camelCaseToTitleCase ", {
  string1 <- "cdmDatabaseSchema"
  string2 <- camelCaseToTitleCase(string1)
  expect_equal(string2, "Cdm Database Schema")

  string1 <- "exposureId1"
  string2 <- camelCaseToTitleCase(string1)
  expect_equal(string2, "Exposure Id 1")
})

test_that("loadRenderTranslateSql ", {
  sql <- loadRenderTranslateSql("test.sql", "SqlRenderRs", "sql server")
  sql <- gsub("[\r\n]", "", sql)
  expect_equal(sql, "SELECT a FROM #my_table WHERE my_id = 123;", ignore_attr = TRUE)

  sql <- loadRenderTranslateSql("test.sql", "SqlRenderRs", "postgresql")
  sql <- gsub("[\r\n]", "", sql)
  expect_equal(sql, "SELECT a FROM my_table WHERE my_id = 123;", ignore_attr = TRUE)

  sql <- loadRenderTranslateSql("test.sql", "SqlRenderRs", "oracle")
  sql <- gsub("[\r\n]", "", sql)
  expect_equal(sql, "SELECT a FROM my_table WHERE my_id = 123;", ignore_attr = TRUE)
})

test_that("loadRenderTranslateSql from sql folder", {
  sql <- loadRenderTranslateSql(sqlFilename = "test2.sql", packageName = "SqlRenderRs", dbms = "postgresql")
  sql <- gsub("[\r\n]", "", sql)
  expect_equal(sql, "SELECT a FROM my_table WHERE my_id = 123;", ignore_attr = TRUE)
})

test_that("Warning using loadRenderTranslateSql with oracleTempSchema", {
  clearWarningBlock()
  expect_warning(loadRenderTranslateSql(sqlFilename = "test.sql", packageName = "SqlRenderRs", dbms = "oracle", oracleTempSchema = "scratch"))
})

test_that("createRWrapperForSql", {
  fileName <- tempfile()
  suppressMessages(createRWrapperForSql(sqlFilename = "test.sql", rFilename = fileName, packageName = "SqlRenderRs", createRoxygenTemplate = TRUE))
  expect_true(file.exists(fileName))
  file.remove(fileName)
})

test_that("listSupportedDialects", {
  dialects <- listSupportedDialects()
  expect_s3_class(dialects, "data.frame")
  expect_true("dialect" %in% colnames(dialects))
})

test_that("snakeCaseToCamelCaseNames", {
  x <- data.frame(concept_id = 1, concept_name = "b")
  x <- snakeCaseToCamelCaseNames(x)
  expect_equal(names(x), c("conceptId", "conceptName"))
})

test_that("camelCaseToSnakeCaseNames", {
  x <- data.frame(conceptId = 1, conceptName = "b")
  x <- camelCaseToSnakeCaseNames(x)
  expect_equal(names(x), c("concept_id", "concept_name"))
})

test_that("loadRenderTranslateSql uses inst/sql/<dbms> as is, without translating", {
  # inst/sql/oracle/test.sql has no '#', so it was not translated from sql_server/test.sql.
  sql <- loadRenderTranslateSql("test.sql", "SqlRenderRs", "oracle", some_id = 5)
  # Untranslated, so the file's line ending stays: strip "\r" in case of a CRLF checkout.
  expect_identical(gsub("\r", "", sql), "SELECT a FROM my_table WHERE my_id = 5;\n")
  expect_null(attr(sql, "sqlDialect"))
  sql <- loadRenderTranslateSql("test.sql", "SqlRenderRs", "sql server")
  expect_identical(gsub("\r", "", sql), "SELECT a FROM #my_table WHERE my_id = 123;\n")
})

test_that("loadRenderTranslateSql translates inst/sql/sql_server or inst/sql for other dialects", {
  # Translated by sqlrender-core, which drops the file's final newline (SqlRender keeps it).
  sql <- loadRenderTranslateSql("test.sql", "SqlRenderRs", "postgresql", tempEmulationSchema = "s")
  expect_equal(as.character(sql), "SELECT a FROM my_table WHERE my_id = 123;")
  expect_equal(attr(sql, "sqlDialect"), "postgresql")
  # No inst/sql/sql_server/test2.sql: the file in inst/sql is used, translated even to sql server.
  sql <- loadRenderTranslateSql("test2.sql", "SqlRenderRs", "sql server")
  expect_equal(as.character(sql), "SELECT a FROM #my_table WHERE my_id = 123;")
  expect_equal(attr(sql, "sqlDialect"), "sql server")
  # Temp tables emulated in the temp emulation schema.
  sql <- loadRenderTranslateSql("test2.sql", "SqlRenderRs", "spark", tempEmulationSchema = "s")
  expect_equal(
    as.character(sql),
    sprintf("SELECT a FROM s.%smy_table WHERE my_id = 123;", getTempTablePrefix())
  )
})

test_that("loadRenderTranslateSql errors on a missing file and a bad dialect", {
  expect_error(
    loadRenderTranslateSql("nope.sql", "SqlRenderRs", "oracle"),
    "Cannot find 'nope.sql' in the 'sql' or 'sql/sql_server' folder of the 'SqlRenderRs' package.",
    fixed = TRUE
  )
  expect_error(loadRenderTranslateSql("test.sql", "SqlRenderRs", "pwd"), "Must be element of set")
})

test_that("createRWrapperForSql writes SqlRender's wrapper, calling SqlRenderRs", {
  fileName <- tempfile()
  messages <- capture_messages(
    createRWrapperForSql(sqlFilename = "test.sql", rFilename = fileName, packageName = "SqlRenderRs")
  )
  expect_match(messages[1], "^Reading SQL from package folder: .*sql_server.test\\.sql")
  expect_match(messages[2], paste("Writing R function to:", fileName), fixed = TRUE)
  expected <- c(
    "#' Todo: add title",
    "#'",
    "#' @description",
    "#' Todo: add description",
    "#'",
    "#' @details",
    "#' Todo: add details",
    "#'",
    "#' @param connectionDetails\t\tAn R object of type \\code{ConnectionDetails} created using the function \\code{createConnectionDetails} in the \\code{DatabaseConnector} package.",
    "#' @param tempEmulationSchema\t\tSome database platforms like Oracle and Impala do not truly support temp tables. To emulate temp tables, provide a schema with write privileges where temp tables can be created.",
    "#' @param someId \t\t",
    "#'",
    "#' @export",
    "test <- function(connectionDetails,",
    "                         tempEmulationSchema = getOption(\"sqlRenderTempEmulationSchema\"),",
    "                         someId = 123) {",
    "  renderedSql <- SqlRenderRs::loadRenderTranslateSql(\"test.sql\",",
    "              packageName = \"SqlRenderRs\",",
    "              dbms = connectionDetails$dbms,",
    "              tempEmulationSchema = tempEmulationSchema,",
    "              some_id = someId)",
    "  connection <- DatabaseConnector::connect(connectionDetails)",
    "  on.exit(DatabaseConnector::disconnect(connection))",
    "",
    "  writeLines(\"Executing multiple queries. This could take a while\")",
    "  DatabaseConnector::executeSql(connection,renderedSql)",
    "  writeLines(\"Done\")",
    "",
    "}"
  )
  # sink() writes text-mode line endings (CRLF on Windows).
  expect_identical(gsub("\r", "", readSql(fileName)), paste(expected, collapse = "\n"))
  file.remove(fileName)
})

test_that("createRWrapperForSql reads a file in the working directory", {
  dir <- tempfile()
  dir.create(dir)
  old <- setwd(dir)
  on.exit(setwd(old))
  writeSql("{DEFAULT @a = 'x'}\n{DEFAULT @b_c = 1,2}\nSELECT @a, @b_c;", "mine.sql")
  messages <- capture_messages(
    createRWrapperForSql("mine.sql", "mine.R", packageName = "SqlRenderRs", createRoxygenTemplate = FALSE)
  )
  expect_match(messages[1], "Reading SQL from current folder: .*mine\\.sql")
  expect_match(messages[2], "make sure the SQL file is placed in the /inst/sql/sql_server folder")
  expect_identical(readLines("mine.R", warn = FALSE)[1:3], c(
    "mine <- function(connectionDetails,",
    "                         a = \"x\",",
    "                         bC = c(1,2)) {"
  ))
  expect_error(
    createRWrapperForSql("absent.sql", "absent.R", packageName = "SqlRenderRs"),
    "Could not find SQL file"
  )
})

test_that("case conversion of vectors", {
  expect_equal(snakeCaseToCamelCase(c("a_b", "C_D_1")), c("aB", "cD1"))
  expect_equal(camelCaseToSnakeCase(c("aB", "cD1")), c("a_b", "c_d_1"))
  expect_equal(camelCaseToTitleCase("aB"), "A B")
  expect_error(snakeCaseToCamelCase(1))
  expect_error(snakeCaseToCamelCaseNames(1:3))
})
