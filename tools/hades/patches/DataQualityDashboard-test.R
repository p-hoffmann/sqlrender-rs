# Added by tools/hades/run.sh as the last test file. The package's own tests run only
# measurePersonCompleteness on PostgreSQL and SQL Server, and executeDqChecks() records a check
# whose SQL fails in its results instead of stopping. Here every check runs on both databases,
# and each check that records an error fails the test, with the error.
for (dbms in c("postgresql", "sql server")) {
  test_that(sprintf("All DQ checks run without SQL errors (%s)", dbms), {
    prefix <- if (dbms == "postgresql") "CDM5_POSTGRESQL" else "CDM5_SQL_SERVER"
    skip_if(Sys.getenv(paste0(prefix, "_SERVER")) == "")
    outputFolder <- tempfile("dqd_all_")
    on.exit(unlink(outputFolder, recursive = TRUE))
    results <- suppressWarnings(executeDqChecks(
      connectionDetails = DatabaseConnector::createConnectionDetails(
        dbms = dbms,
        server = Sys.getenv(paste0(prefix, "_SERVER")),
        user = Sys.getenv(paste0(prefix, "_USER")),
        password = Sys.getenv(paste0(prefix, "_PASSWORD")),
        pathToDriver = Sys.getenv("DATABASECONNECTOR_JAR_FOLDER")
      ),
      cdmDatabaseSchema = Sys.getenv(paste0(prefix, "_CDM54_SCHEMA")),
      resultsDatabaseSchema = Sys.getenv(paste0(prefix, "_OHDSI_SCHEMA")),
      # The CDM DDL of load_cdm.R creates COHORT and COHORT_DEFINITION in the CDM schema.
      cohortDatabaseSchema = Sys.getenv(paste0(prefix, "_CDM54_SCHEMA")),
      cdmSourceName = "hades",
      outputFolder = outputFolder,
      writeToTable = FALSE,
      cdmVersion = "5.4"
    ))
    checks <- results$CheckResults
    expect_gt(nrow(checks), 0)
    failed <- checks[!is.na(checks$error), ]
    for (i in seq_len(nrow(failed))) {
      fail(sprintf(
        "%s %s.%s: %s",
        failed$checkName[i], failed$cdmTableName[i], failed$cdmFieldName[i],
        substr(failed$error[i], 1, 2000)
      ))
    }
  })
}
