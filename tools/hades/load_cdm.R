# Usage: Rscript tools/hades/load_cdm.R
#
# Loads Eunomia's GiBleed data set as CDM 5.4 into the PostgreSQL and SQL Server test databases
# of env.sh: the tables are created with the CommonDataModel 5.4 DDL (no primary or foreign keys)
# and filled from Eunomia's SQLite file. Also creates the writable scratch schema (database on
# SQL Server) the tests name in CDM5_*_OHDSI_SCHEMA.
#
# EunomiaDatasets has GiBleed as CDM 5.3 and 5.5, not 5.4, so the 5.3 data is loaded: columns
# renamed in 5.4 are mapped, columns added in 5.4 stay NULL, and cdm_source gets the values 5.4
# requires.
library(DatabaseConnector)

jarFolder <- Sys.getenv("DATABASECONNECTOR_JAR_FOLDER")
stopifnot(dir.exists(jarFolder))

eunomiaFile <- Eunomia::getDatabaseFile("GiBleed", cdmVersion = "5.3", dbms = "sqlite")
source <- connect(dbms = "sqlite", server = eunomiaFile)
on.exit(disconnect(source), add = TRUE)
eunomiaTables <- tolower(getTableNames(source, "main"))

# CDM 5.3 columns with another name in 5.4.
renamed <- c(
  admitting_source_concept_id = "admitted_from_concept_id",
  admitting_source_value = "admitted_from_source_value",
  discharge_to_concept_id = "discharged_to_concept_id",
  discharge_to_source_value = "discharged_to_source_value",
  visit_detail_parent_id = "parent_visit_detail_id"
)

load <- function(connectionDetails, setupSql, cdmSchema) {
  message(sprintf("Loading Eunomia into %s (%s)", connectionDetails$dbms, cdmSchema))
  connection <- connect(connectionDetails)
  on.exit(disconnect(connection))
  for (sql in setupSql) {
    executeSql(connection, sql, progressBar = FALSE, reportOverallTime = FALSE)
  }
  ddl <- CommonDataModel::createDdl("5.4")
  ddl <- SqlRender::render(ddl, cdmDatabaseSchema = cdmSchema)
  ddl <- SqlRender::translate(ddl, targetDialect = connectionDetails$dbms)
  executeSql(connection, ddl, progressBar = FALSE, reportOverallTime = FALSE)
  cdmTables <- tolower(getTableNames(connection, cdmSchema))
  for (table in intersect(eunomiaTables, cdmTables)) {
    data <- querySql(source, sprintf("SELECT * FROM main.%s;", table))
    names(data) <- tolower(names(data))
    if (nrow(data) == 0) next
    names(data) <- ifelse(names(data) %in% names(renamed), renamed[names(data)], names(data))
    # Eunomia's SQLite file holds the *_time columns (VARCHAR(10) in the CDM) as seconds since
    # 1970, which do not fit; the *_datetime columns have the same values.
    for (column in grep("_time$", names(data), value = TRUE)) {
      data[[column]] <- NA_character_
    }
    # Whole numbers come as doubles or as text like "0.0"; written as 0.0 they do not fit
    # VARCHAR(1) columns such as relationship.is_hierarchical.
    for (column in names(data)) {
      x <- data[[column]]
      if (identical(class(x), "numeric") && all(is.na(x) | (x == round(x) & abs(x) < 2^31))) {
        data[[column]] <- as.integer(x)
      }
      if (is.character(x) && any(!is.na(x)) && all(is.na(x) | grepl("^-?[0-9]+\\.0$", x))) {
        data[[column]] <- sub("\\.0$", "", x)
      }
    }
    if (table == "cdm_source") {
      data$cdm_version <- "v5.4"
      data$cdm_version_concept_id <- 756265
      data$source_release_date[is.na(data$source_release_date)] <- Sys.Date()
      data$cdm_release_date[is.na(data$cdm_release_date)] <- Sys.Date()
    }
    columns <- tolower(names(querySql(connection, sprintf("SELECT * FROM %s.%s WHERE 1 = 0;", cdmSchema, table))))
    dropped <- setdiff(names(data), columns)
    if (length(dropped) > 0) {
      message(sprintf("  %s: not in CDM 5.4, dropped: %s", table, paste(dropped, collapse = ", ")))
    }
    data <- data[, intersect(names(data), columns), drop = FALSE]
    insertTable(
      connection = connection,
      databaseSchema = cdmSchema,
      tableName = table,
      data = data,
      dropTableIfExists = FALSE,
      createTable = FALSE,
      tempTable = FALSE,
      progressBar = FALSE
    )
    count <- querySql(connection, sprintf("SELECT COUNT(*) AS n FROM %s.%s", cdmSchema, table))[1, 1]
    message(sprintf("  %s: %d rows", table, count))
    stopifnot(count == nrow(data))
  }
  skipped <- setdiff(eunomiaTables, cdmTables)
  if (length(skipped) > 0) {
    message("  not in the CDM 5.4 DDL, not loaded: ", paste(skipped, collapse = ", "))
  }
}

load(
  createConnectionDetails(
    dbms = "postgresql",
    server = Sys.getenv("CDM5_POSTGRESQL_SERVER"),
    user = Sys.getenv("CDM5_POSTGRESQL_USER"),
    password = Sys.getenv("CDM5_POSTGRESQL_PASSWORD"),
    pathToDriver = jarFolder
  ),
  setupSql = c(
    sprintf("CREATE SCHEMA %s;", Sys.getenv("CDM5_POSTGRESQL_CDM54_SCHEMA")),
    sprintf("CREATE SCHEMA %s;", Sys.getenv("CDM5_POSTGRESQL_OHDSI_SCHEMA"))
  ),
  cdmSchema = Sys.getenv("CDM5_POSTGRESQL_CDM54_SCHEMA")
)

load(
  createConnectionDetails(
    dbms = "sql server",
    server = Sys.getenv("CDM5_SQL_SERVER_SERVER"),
    user = Sys.getenv("CDM5_SQL_SERVER_USER"),
    password = Sys.getenv("CDM5_SQL_SERVER_PASSWORD"),
    pathToDriver = jarFolder
  ),
  setupSql = c(
    sprintf("CREATE DATABASE %s;", sub("\\..*", "", Sys.getenv("CDM5_SQL_SERVER_CDM54_SCHEMA"))),
    sprintf("CREATE DATABASE %s;", sub("\\..*", "", Sys.getenv("CDM5_SQL_SERVER_OHDSI_SCHEMA")))
  ),
  cdmSchema = Sys.getenv("CDM5_SQL_SERVER_CDM54_SCHEMA")
)
