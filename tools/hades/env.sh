# Environment for the HADES test suites: the variables their tests/testthat files read to find
# the test databases. Source it after the databases are up (tools/hades/db.sh locally, service
# containers in CI). Throwaway credentials of CI-only containers, not secrets.
export HADES_PG_PASSWORD=pg
export HADES_MSSQL_PASSWORD=Pg_test_1234

export CDM5_POSTGRESQL_SERVER=localhost/postgres
export CDM5_POSTGRESQL_USER=postgres
export CDM5_POSTGRESQL_PASSWORD=$HADES_PG_PASSWORD
export CDM5_POSTGRESQL_CDM54_SCHEMA=cdm
export CDM5_POSTGRESQL_CDM_SCHEMA=cdm
export CDM5_POSTGRESQL_OHDSI_SCHEMA=scratch

# DatabaseConnector appends the server to jdbc:sqlserver://, so it can carry driver settings:
# the container's certificate is self-signed.
export CDM5_SQL_SERVER_SERVER='localhost;trustServerCertificate=true'
export CDM5_SQL_SERVER_USER=sa
export CDM5_SQL_SERVER_PASSWORD=$HADES_MSSQL_PASSWORD
export CDM5_SQL_SERVER_CDM54_SCHEMA=cdm.dbo
export CDM5_SQL_SERVER_CDM_SCHEMA=cdm.dbo
export CDM5_SQL_SERVER_OHDSI_SCHEMA=scratch.dbo

# Tests that read NOT_CRAN or CI skip less (and DataQualityDashboard skips devtools::load_all()).
export NOT_CRAN=true
export CI=${CI:-true}
