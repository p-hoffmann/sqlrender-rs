# Each function has the arguments and defaults of the SqlRender 1.20.0 function of the same name
# and forwards the call to SqlRenderRs.

readSql <- function(sourceFile) {
  SqlRenderRs::readSql(sourceFile = sourceFile)
}

writeSql <- function(sql, targetFile) {
  SqlRenderRs::writeSql(sql = sql, targetFile = targetFile)
}

renderSqlFile <- function(sourceFile, targetFile, warnOnMissingParameters = TRUE, ...) {
  SqlRenderRs::renderSqlFile(
    sourceFile = sourceFile,
    targetFile = targetFile,
    warnOnMissingParameters = warnOnMissingParameters,
    ...
  )
}

translateSqlFile <- function(sourceFile,
                             targetFile,
                             targetDialect,
                             tempEmulationSchema = getOption("sqlRenderTempEmulationSchema"),
                             oracleTempSchema = NULL) {
  SqlRenderRs::translateSqlFile(
    sourceFile = sourceFile,
    targetFile = targetFile,
    targetDialect = targetDialect,
    tempEmulationSchema = tempEmulationSchema,
    oracleTempSchema = oracleTempSchema
  )
}

loadRenderTranslateSql <- function(sqlFilename,
                                   packageName,
                                   dbms = "sql server",
                                   ...,
                                   tempEmulationSchema = getOption("sqlRenderTempEmulationSchema"),
                                   oracleTempSchema = NULL,
                                   warnOnMissingParameters = TRUE) {
  recorded(
    function() {
      path <- system.file("sql", "sql_server", sqlFilename, package = packageName)
      SqlRenderRs::render(SqlRenderRs::readSql(path), warnOnMissingParameters = FALSE, ...)
    },
    SqlRenderRs::loadRenderTranslateSql(
      sqlFilename = sqlFilename,
      packageName = packageName,
      dbms = dbms,
      ...,
      tempEmulationSchema = tempEmulationSchema,
      oracleTempSchema = oracleTempSchema,
      warnOnMissingParameters = warnOnMissingParameters
    )
  )
}

snakeCaseToCamelCase <- function(string) {
  SqlRenderRs::snakeCaseToCamelCase(string = string)
}

camelCaseToSnakeCase <- function(string) {
  SqlRenderRs::camelCaseToSnakeCase(string = string)
}

camelCaseToTitleCase <- function(string) {
  SqlRenderRs::camelCaseToTitleCase(string = string)
}

snakeCaseToCamelCaseNames <- function(object) {
  SqlRenderRs::snakeCaseToCamelCaseNames(object = object)
}

camelCaseToSnakeCaseNames <- function(object) {
  SqlRenderRs::camelCaseToSnakeCaseNames(object = object)
}

createRWrapperForSql <- function(sqlFilename,
                                 rFilename,
                                 packageName,
                                 createRoxygenTemplate = TRUE) {
  SqlRenderRs::createRWrapperForSql(
    sqlFilename = sqlFilename,
    rFilename = rFilename,
    packageName = packageName,
    createRoxygenTemplate = createRoxygenTemplate
  )
}

listSupportedDialects <- function() {
  SqlRenderRs::listSupportedDialects()
}

render <- function(sql, warnOnMissingParameters = TRUE, ...) {
  SqlRenderRs::render(sql = sql, warnOnMissingParameters = warnOnMissingParameters, ...)
}

renderSql <- function(sql = "", warnOnMissingParameters = TRUE, ...) {
  SqlRenderRs::renderSql(sql = sql, warnOnMissingParameters = warnOnMissingParameters, ...)
}

translate <- function(sql,
                      targetDialect,
                      tempEmulationSchema = getOption("sqlRenderTempEmulationSchema"),
                      oracleTempSchema = NULL) {
  recorded(function() sql, SqlRenderRs::translate(
    sql = sql,
    targetDialect = targetDialect,
    tempEmulationSchema = tempEmulationSchema,
    oracleTempSchema = oracleTempSchema
  ))
}

translateSql <- function(sql = "", targetDialect, oracleTempSchema = NULL) {
  recorded(
    function() sql,
    SqlRenderRs::translateSql(sql = sql, targetDialect = targetDialect, oracleTempSchema = oracleTempSchema)
  )
}

translateSingleStatement <- function(sql = "",
                                     targetDialect,
                                     tempEmulationSchema = getOption("sqlRenderTempEmulationSchema"),
                                     oracleTempSchema = NULL) {
  recorded(function() sql, SqlRenderRs::translateSingleStatement(
    sql = sql,
    targetDialect = targetDialect,
    tempEmulationSchema = tempEmulationSchema,
    oracleTempSchema = oracleTempSchema
  ))
}

splitSql <- function(sql) {
  SqlRenderRs::splitSql(sql = sql)
}

getTempTablePrefix <- function() {
  SqlRenderRs::getTempTablePrefix()
}

# Not provided by SqlRenderRs.

# SqlRender reports whether its Java runtime is version 8 or newer. SqlRenderRs runs no Java, so
# the answer that lets callers go ahead is TRUE.
supportsJava8 <- function() {
  TRUE
}

# A Shiny app in SqlRender; not part of SqlRenderRs.
launchSqlRenderDeveloper <- function(launch.browser = TRUE) {
  stop("launchSqlRenderDeveloper is not available: this SqlRender forwards to SqlRenderRs")
}

# Rewrites Spark INSERT statements by reading the target table through a live JDBC connection;
# SqlRenderRs's R package has no equivalent (see the README). Only DatabaseConnector's Spark
# code path calls it, which the HADES workflow does not run.
sparkHandleInsert <- function(sql, connection) {
  stop("sparkHandleInsert is not available: this SqlRender forwards to SqlRenderRs")
}

# The HADES workflow's record of failed translations: when the environment variable
# HADES_TRANSLATE_ERRORS names a file, a translation that fails appends one JSON line to it
# with the error message, the statement the message's "parse error in statement N" points at
# (of the input as splitSql splits it) and the input, then the error goes on as before.
# compare.py prints the statement under the test that failed.
recorded <- function(input, translation) {
  withCallingHandlers(translation, error = function(e) {
    file <- Sys.getenv("HADES_TRANSLATE_ERRORS")
    if (nzchar(file)) {
      try(silent = TRUE, {
        message <- conditionMessage(e)
        sql <- paste(input(), collapse = "\n")
        statement <- NULL
        n <- regmatches(message, regexpr("parse error in statement [0-9]+", message))
        if (length(n) == 1) {
          n <- as.integer(sub("parse error in statement ", "", n))
          parts <- SqlRenderRs::splitSql(sql)
          if (n <= length(parts)) statement <- parts[n]
        }
        record <- list(message = message, statement = statement, sql = substr(sql, 1, 20000))
        cat(jsonlite::toJSON(record, auto_unbox = TRUE, null = "null"), "\n", file = file, append = TRUE, sep = "")
      })
    }
  })
}
