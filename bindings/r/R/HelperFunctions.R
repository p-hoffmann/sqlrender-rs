# @file HelperFunctions.R
#
# listSupportedDialects() and its documentation are ported from SqlRender's
# R/HelperFunctions.R (https://github.com/OHDSI/SqlRender), version 1.20.0:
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
# Changes: the dialects are the ones sqlrender-core supports, in its order (SqlRender's, then
# the dialects SqlRender does not have), instead of SqlRender's supportedDialects.csv; the
# descriptions are SqlRender's.

# SqlRender's descriptions (inst/csv/supportedDialects.csv), plus the dialects it does not have.
.dialectDescriptions <- c(
  "sql server" = "Microsoft SQL Server",
  "oracle" = "Oracle",
  "postgresql" = "PostgreSQL",
  "pdw" = "Microsoft Parallel Data Warehouse",
  "impala" = "Apache Impala",
  "netezza" = "IBM Netezza",
  "bigquery" = "Google BigQuery",
  "spark" = "Apache Spark",
  "sqlite" = "SQLite",
  "redshift" = "Amazon RedShift",
  "hive" = "Apache Hive",
  "sqlite extended" = "SQLite Extended Syntax",
  "duckdb" = "DuckDB",
  "snowflake" = "Snowflake",
  "synapse" = "Azure Synapse Analytics Dedicated",
  "iris" = "InterSystems IRIS",
  "trexdb" = "TrexDB"
)

#' List the supported target dialects
#'
#' @description
#' List the target dialects supported by the \code{\link{translate}} function.
#'
#' @return
#' A data frame with two columns. The 'dialect' column contains the abbreviation used in SqlRender, and the
#' 'description' column contains a more human-readable description.
#'
#' @examples
#' listSupportedDialects()
#' @export
listSupportedDialects <- function() {
  dialect <- .unwrap(rs_supported())
  description <- unname(.dialectDescriptions[dialect])
  description[is.na(description)] <- dialect[is.na(description)]
  return(data.frame(dialect = dialect, description = description, stringsAsFactors = FALSE))
}
