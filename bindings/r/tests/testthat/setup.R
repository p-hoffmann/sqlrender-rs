# Ported from SqlRender's tests/testthat/setup.R (https://github.com/OHDSI/SqlRender), version 1.20.0,
# Copyright Observational Health Data Sciences and Informatics, licensed under the Apache
# License, Version 2.0 (see LICENSE.note).

clearWarningBlock <- function() {
  if (exists("oracleTempSchema", envir = rlang:::warning_freq_env)) {
    remove("oracleTempSchema", envir = rlang:::warning_freq_env)
  }
}
