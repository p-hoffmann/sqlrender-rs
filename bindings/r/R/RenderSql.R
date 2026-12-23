# @file RenderSql.R
#
# Ported from SqlRender's R/RenderSql.R (https://github.com/OHDSI/SqlRender), version 1.20.0:
#
# Copyright 2026 Observational Health Data Sciences and Informatics
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.
#
# @author Observational Health Data Sciences and Informatics
# @author Martijn Schuemie
# @author Marc Suchard
#
# Changes: the calls into SqlRender's Java library are calls into sqlrender-core (the rs_*
# routines), with every string converted to UTF-8 first; the Java version checks are gone; the
# details of translate() and translateSingleStatement() describe sqlrender-core.

#' @title
#' Render SQL code based on parameterized SQL and parameter values
#'
#' @description
#' \code{render} Renders SQL code based on parameterized SQL and parameter values.
#'
#' @details
#' This function takes parameterized SQL and a list of parameter values and renders the SQL that can
#' be send to the server. Parameterization syntax: \describe{ \item{@@parameterName}{Parameters are
#' indicated using a @@ prefix, and are replaced with the actual values provided in the render call.}
#' \item{\{DEFAULT @@parameterName = parameterValue\}}{Default values for parameters can be defined
#' using curly and the DEFAULT keyword.} \item{\{if\}?\{then\}:\{else\}}{The if-then-else pattern is
#' used to turn on or off blocks of SQL code.} }
#'
#'
#' @param sql                       The parameterized SQL
#' @param warnOnMissingParameters   Should a warning be raised when parameters provided to this
#'                                  function do not appear in the parameterized SQL that is being
#'                                  rendered? By default, this is TRUE.
#' @param ...                       Parameter values
#'
#' @return
#' A character string containing the rendered SQL.
#'
#' @examples
#' render("SELECT * FROM @a;", a = "myTable")
#' render("SELECT * FROM @a {@b}?{WHERE x = 1};", a = "myTable", b = "true")
#' render("SELECT * FROM @a {@b == ''}?{WHERE x = 1}:{ORDER BY x};", a = "myTable", b = "true")
#' render("SELECT * FROM @a {@b != ''}?{WHERE @b = 1};", a = "myTable", b = "y")
#' render("SELECT * FROM @a {1 IN (@c)}?{WHERE @b = 1};",
#'   a = "myTable",
#'   b = "y",
#'   c = c(1, 2, 3, 4)
#' )
#' render("{DEFAULT @b = \"someField\"}SELECT * FROM @a {@b != ''}?{WHERE @b = 1};",
#'   a = "myTable"
#' )
#' render("SELECT * FROM @a {@a == 'myTable' & @b != 'x'}?{WHERE @b = 1};",
#'   a = "myTable",
#'   b = "y"
#' )
#' render(
#'   sql = "SELECT * FROM @a;",
#'   warnOnMissingParameters = FALSE,
#'   a = "myTable",
#'   b = "missingParameter"
#' )
#' @export
render <- function(sql, warnOnMissingParameters = TRUE, ...) {
  errorMessages <- checkmate::makeAssertCollection()
  checkmate::assertCharacter(sql, len = 1, add = errorMessages)
  checkmate::assertLogical(warnOnMissingParameters, len = 1, add = errorMessages)
  checkmate::reportAssertions(collection = errorMessages)

  parameters <- lapply(list(...), function(x) {
    paste(x, collapse = ",")
  })
  if (warnOnMissingParameters) {
    messages <- .unwrap(rs_render_check(.utf8(sql), .utf8(names(parameters)), .utf8(parameters)))
    for (message in messages) {
      warn(message)
    }
  }
  translatedSql <- .unwrap(rs_render(.utf8(sql), .utf8(names(parameters)), .utf8(parameters)))
  attributes(translatedSql) <- attributes(sql)
  return(translatedSql)
}

#' @title
#' Deprecated: Render SQL code based on parameterized SQL and parameter values
#'
#' @description
#' This function has been deprecated. Use \code{\link{render}} instead. This new function returns a
#' character vector instead of a list.
#'
#' @param sql                       The parameterized SQL
#' @param warnOnMissingParameters   Should a warning be raised when parameters provided to this
#'                                  function do not appear in the parameterized SQL that is being
#'                                  rendered? By default, this is TRUE.
#' @param ...                       Parameter values
#' @return
#' A list containing the following elements: \describe{ \item{parameterizedSql}{The original
#' parameterized SQL code} \item{sql}{The rendered sql} }
#' @export
renderSql <- function(sql = "", warnOnMissingParameters = TRUE, ...) {
  .Deprecated("render")
  translatedSql <- render(sql, warnOnMissingParameters, ...)
  parameters <- lapply(list(...), function(x) {
    paste(x, collapse = ",")
  })
  return(list(originalSql = sql, sql = translatedSql, parameters = parameters))
}

#' @title
#' Translates SQL from one dialect to another
#'
#' @description
#' \code{translate} translates SQL from one dialect to another.
#'
#' @details
#' This function takes SQL in one dialect and translates it into another. The translation is done
#' by sqlrender-core, which parses each statement and writes it for the target dialect. Note that trailing semicolons are not removed for
#' Oracle, which is required before sending a statement through JDBC. This will be done by
#' \code{\link{splitSql}}.
#'
#' @param sql                   The SQL to be translated
#' @param targetDialect         The target dialect. Currently "oracle", "postgresql", "pdw", "impala",
#'                              "sqlite", "sqlite extended", "netezza", "bigquery", "snowflake", "synapse", "spark", 
#'                              "redshift", and "iris" are supported.
#'                              Use \code{\link{listSupportedDialects}} to get the list of supported dialects.
#' @param oracleTempSchema      DEPRECATED: use \code{tempEmulationSchema} instead.
#' @param tempEmulationSchema   Some database platforms like Oracle and Impala do not truly support
#'                              temp tables. To emulate temp tables, provide a schema with write
#'                              privileges where temp tables can be created.
#' @return
#' A character string containing the translated SQL.
#'
#' @examples
#' translate("USE my_schema;", targetDialect = "oracle")
#' @export
translate <- function(sql,
                      targetDialect,
                      tempEmulationSchema = getOption("sqlRenderTempEmulationSchema"),
                      oracleTempSchema = NULL) {
  errorMessages <- checkmate::makeAssertCollection()
  checkmate::assertCharacter(sql, len = 1, add = errorMessages)
  checkmate::assertCharacter(targetDialect, len = 1, add = errorMessages)
  checkmate::assertChoice(targetDialect, listSupportedDialects()$dialect, add = errorMessages)
  checkmate::assertCharacter(tempEmulationSchema, len = 1, null.ok = TRUE, add = errorMessages)
  checkmate::assertCharacter(oracleTempSchema, len = 1, null.ok = TRUE, add = errorMessages)
  checkmate::reportAssertions(collection = errorMessages)

  if (!is.null(attr(sql, "sqlDialect"))) {
    warn("Input SQL has already been translated, so not translating again",
      .frequency = "regularly",
      .frequency_id = "alreadyTranslated"
    )
    return(sql)
  }

  if (!is.null(oracleTempSchema) && oracleTempSchema != "") {
    warn("The 'oracleTempSchema' argument is deprecated. Use 'tempEmulationSchema' instead.",
      .frequency = "regularly",
      .frequency_id = "oracleTempSchema"
    )
    tempEmulationSchema <- oracleTempSchema
  }
  if (!is.null(tempEmulationSchema)) {
    tempEmulationSchema <- .utf8(tempEmulationSchema)
  }
  messages <- .unwrap(rs_translate_check(.utf8(sql), as.character(targetDialect)))
  for (message in messages) {
    warn(message)
  }
  translatedSql <- .unwrap(rs_translate(.utf8(sql), as.character(targetDialect), tempEmulationSchema, NULL))
  attributes(translatedSql) <- attributes(sql)
  attr(translatedSql, "sqlDialect") <- targetDialect
  return(translatedSql)
}

#' @title
#' Translates SQL from any engine to any other
#'
#' @description
#' \code{translateBetween} translates SQL from one database engine to another in one of three
#' modes. It is new API: unlike \code{\link{translate}} it is not part of SqlRender.
#'
#' @details
#' The modes are \code{"compatible"} (SqlRender's output, byte for byte: OHDSI SQL, so \code{from}
#' is \code{"sql server"}), \code{"preserving"} (the verified mappings of the source engine, or
#' polyglot's transpilation) and \code{"exact"} (results proven identical on both engines, for
#' the pairs the probes prove: HANA to DuckDB and PostgreSQL, PostgreSQL to DuckDB and HANA,
#' DuckDB to PostgreSQL, SQL Server and Oracle, SQL Server and Oracle to DuckDB; it needs
#' \code{catalog}, the target's tables, each engine reading its own tables of the same names).
#' Errors never contain parameter values.
#'
#' @param sql          The SQL to be translated
#' @param from         The source engine, for example "sql server", "duckdb" or "hana"
#' @param to           The target engine
#' @param mode         "compatible", "preserving" (the default) or "exact"
#' @param catalog      The target's catalog for mode "exact": a data frame with the character
#'                     columns \code{schema}, \code{table}, \code{column} and \code{type} (the
#'                     target's type name) and optionally \code{source_type} (a neutral type name),
#'                     or NULL
#' @param paramTypes   The neutral type of each positional parameter ("int32", "text",
#'                     "decimal(10,2)", ...), or NULL
#' @param paramStyle   How parameters are written in the output: "question" (\code{?}) or
#'                     "dollar" (\code{$n}), or NULL: "question", and in mode "exact" the style
#'                     the target reads
#'
#' @return
#' The translated SQL as a character string, with the attributes \code{sqlDialect} (the target),
#' \code{binds} (for each parameter marker of the output, the index, from 0, of the input parameter
#' it binds; mode "exact" only), \code{columns} (the number of result columns, or NA),
#' \code{mode} (the mode that ran: "preserving" where mode "exact" had no catalog) and
#' \code{admits}, what each parameter's value must be for an "exact" translation to hold: a data
#' frame with one row per \code{paramTypes} entry, in order, and the columns \code{used} (the
#' statement binds it), \code{ascii} (a text value must be ASCII) and \code{maxTextUnits} (the
#' longest text value in UTF-16 code units, or NA). A used parameter's value must also be NA or of
#' its type; where a value is not admitted, run the statement on the source engine.
#'
#' @examples
#' translateBetween("USE my_schema;", from = "sql server", to = "oracle", mode = "compatible")
#' @export
translateBetween <- function(sql,
                             from,
                             to,
                             mode = "preserving",
                             catalog = NULL,
                             paramTypes = NULL,
                             paramStyle = NULL) {
  errorMessages <- checkmate::makeAssertCollection()
  checkmate::assertCharacter(sql, len = 1, add = errorMessages)
  checkmate::assertCharacter(from, len = 1, add = errorMessages)
  checkmate::assertCharacter(to, len = 1, add = errorMessages)
  checkmate::assertChoice(mode, c("compatible", "preserving", "exact"), add = errorMessages)
  checkmate::assertDataFrame(catalog, null.ok = TRUE, add = errorMessages)
  checkmate::assertCharacter(paramTypes, null.ok = TRUE, any.missing = FALSE, add = errorMessages)
  checkmate::assertChoice(paramStyle, c("question", "dollar"), null.ok = TRUE, add = errorMessages)
  checkmate::reportAssertions(collection = errorMessages)

  rows <- character(0)
  if (!is.null(catalog) && nrow(catalog) > 0) {
    required <- c("schema", "table", "column", "type")
    if (!all(required %in% names(catalog))) {
      abort("catalog must have the columns schema, table, column and type")
    }
    fields <- lapply(c(required, intersect("source_type", names(catalog))), function(name) {
      value <- .utf8(catalog[[name]])
      if (anyNA(value) || any(grepl("[\t\n]", value))) {
        abort(paste0("catalog column '", name, "' must not contain NA, tabs or line breaks"))
      }
      value
    })
    rows <- do.call(paste, c(fields, sep = "\t"))
  }
  paramTypes <- if (is.null(paramTypes)) character(0) else .utf8(paramTypes)
  # Blank: the core's default, the target's own style in mode "exact".
  paramStyle <- if (is.null(paramStyle)) "" else paramStyle

  out <- .unwrap(rs_translate_between(
    .utf8(sql), .utf8(from), .utf8(to), mode, rows, paramTypes, paramStyle
  ))
  n <- length(out) - 5
  trailer <- function(element, prefix) {
    substring(element, nchar(prefix) + 1)
  }
  binds <- trailer(out[n + 1], "binds=")
  columns <- trailer(out[n + 2], "columns=")
  result <- paste(out[seq_len(n)], collapse = ";\n")
  if (trailer(out[n + 3], "terminated=") == "true") {
    result <- paste0(result, ";")
  }
  rules <- trailer(out[n + 5], "admits=")
  rules <- if (nzchar(rules)) strsplit(strsplit(rules, ",")[[1]], ":") else list()
  field <- function(i) vapply(rules, function(r) if (length(r) >= i) r[[i]] else "", "")
  maxUnits <- field(3)
  attr(result, "sqlDialect") <- to
  attr(result, "binds") <- if (nzchar(binds)) as.integer(strsplit(binds, ",")[[1]]) else integer(0)
  attr(result, "columns") <- if (nzchar(columns)) as.integer(columns) else NA_integer_
  attr(result, "mode") <- trailer(out[n + 4], "mode=")
  attr(result, "admits") <- data.frame(
    used = field(1) == "true",
    ascii = field(2) == "true",
    maxTextUnits = ifelse(nzchar(maxUnits), suppressWarnings(as.integer(maxUnits)), NA_integer_),
    stringsAsFactors = FALSE
  )
  result
}

#' @title
#' Deprecated: Translates SQL from one dialect to another
#'
#' @description
#' This function has been deprecated. Use \code{\link{translate}} instead. This new function returns a
#' character vector instead of a list.
#'
#' @param sql                The SQL to be translated
#' @param targetDialect      The target dialect. Currently "oracle", "postgresql", "pdw", "impala",
#'                           "netezza", "bigquery", "snowflake", "synapse", "spark", "redshift", and
#'                           "iris" are supported
#' @param oracleTempSchema   A schema that can be used to create temp tables in when using Oracle or
#'                           Impala.
#'
#' @return
#' A list containing the following elements: \describe{ \item{originalSql}{The original parameterized
#' SQL code} \item{sql}{The translated SQL} }
#'
#' @export
translateSql <- function(sql = "", targetDialect, oracleTempSchema = NULL) {
  .Deprecated("translate")
  translatedSql <- translate(sql, targetDialect, oracleTempSchema = NULL)
  return(list(originalSql = sql, sql = translatedSql))
}

#' @title
#' Translates a single SQL statement from one dialect to another
#'
#' @description
#' \code{translateSingleStatement} translates a single SQL statement from one dialect to another.
#'
#' @details
#' This function takes SQL in one dialect and translates it into another. The translation is done
#' by sqlrender-core, which parses each statement and writes it for the target dialect. This removes any trailing semicolon as required by
#' Oracle when sending through JDBC. An error is thrown if more than one statement is encountered in
#' the SQL.
#'
#' @param sql                   The SQL to be translated
#' @param targetDialect         The target dialect. Currently "oracle", "postgresql", "pdw", "impala",
#'                              "sqlite", "sqlite extended", "netezza", "bigquery", "snowflake", "synapse", "spark", 
#'                              "redshift", and "iris" are supported.
#' @param oracleTempSchema      DEPRECATED: use \code{tempEmulationSchema} instead.
#' @param tempEmulationSchema   Some database platforms like Oracle and Impala do not truly support
#'                              temp tables. To emulate temp tables, provide a schema with write
#'                              privileges where temp tables can be created.
#' @return
#' A character vector with the translated SQL.
#' @examples
#' translateSingleStatement("USE my_schema;", targetDialect = "oracle")
#' @export
translateSingleStatement <- function(sql = "",
                                     targetDialect,
                                     tempEmulationSchema = getOption("sqlRenderTempEmulationSchema"),
                                     oracleTempSchema = NULL) {
  errorMessages <- checkmate::makeAssertCollection()
  checkmate::assertCharacter(sql, len = 1, add = errorMessages)
  checkmate::assertCharacter(targetDialect, len = 1, add = errorMessages)
  checkmate::assertChoice(targetDialect, listSupportedDialects()$dialect, add = errorMessages)
  checkmate::assertCharacter(tempEmulationSchema, len = 1, null.ok = TRUE, add = errorMessages)
  checkmate::assertCharacter(oracleTempSchema, len = 1, null.ok = TRUE, add = errorMessages)
  checkmate::reportAssertions(collection = errorMessages)

  if (!is.null(attr(sql, "sqlDialect"))) {
    warn("Input SQL has already been translated, so not translating again",
      .frequency = "regularly",
      .frequency_id = "alreadyTranslated"
    )
    return(sql)
  }

  if (!is.null(oracleTempSchema) && oracleTempSchema != "") {
    warn("The 'oracleTempSchema' argument is deprecated. Use 'tempEmulationSchema' instead.",
      .frequency = "regularly",
      .frequency_id = "oracleTempSchema"
    )
    tempEmulationSchema <- oracleTempSchema
  }
  if (!is.null(tempEmulationSchema)) {
    tempEmulationSchema <- .utf8(tempEmulationSchema)
  }
  messages <- .unwrap(rs_translate_check(.utf8(sql), as.character(targetDialect)))
  for (message in messages) {
    warn(message)
  }
  translatedSql <- .unwrap(rs_translate_single(.utf8(sql), as.character(targetDialect), tempEmulationSchema, NULL))
  attributes(translatedSql) <- attributes(sql)
  attr(translatedSql, "sqlDialect") <- targetDialect
  return(translatedSql)
}


#' @title
#' Split a single SQL string into one or more SQL statements
#'
#' @description
#' \code{splitSql} splits a string containing multiple SQL statements into a vector of SQL statements
#'
#' @details
#' This function is needed because some DBMSs (like ORACLE) do not accepts multiple SQL statements
#' being sent as one execution.
#'
#' @param sql   The SQL string to split into separate statements
#' @return
#' A vector of strings, one for each SQL statement
#' @examples
#' splitSql("SELECT * INTO a FROM b; USE x; DROP TABLE c;")
#' @export
splitSql <- function(sql) {
  errorMessages <- checkmate::makeAssertCollection()
  checkmate::assertCharacter(sql, len = 1, add = errorMessages)
  checkmate::reportAssertions(collection = errorMessages)

  .unwrap(rs_split(.utf8(sql)))
}

#' Get the prefix used for emulated temp tables for DBMSs that do not support temp tables (e.g. Oracle,
#' BigQuery).
#'
#' @examples
#' getTempTablePrefix()
#' @return
#' The prefix string.
#'
#' @export
getTempTablePrefix <- function() {
  return(.unwrap(rs_temp_prefix()))
}
