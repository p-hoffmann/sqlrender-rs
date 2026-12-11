# Usage: Rscript tools/hades/install.R <library> <package> <version> <source directory>
#
# Installs into <library> the released <package> <version> from CRAN, stock SqlRender, and the
# packages its tests need: its Suggests (from the package source at the release tag) and the
# packages tools/hades uses (Eunomia and CommonDataModel to load the CDM, xml2 and jsonlite for
# the results).
args <- commandArgs(trailingOnly = TRUE)
stopifnot(length(args) == 4)
lib <- args[1]
package <- args[2]
version <- args[3]
source <- args[4]
dir.create(lib, recursive = TRUE, showWarnings = FALSE)
.libPaths(c(lib, .libPaths()))

# Suggests used only for vignettes, Shiny apps or interactive development.
skip <- c("devtools", "knitr", "rmarkdown", "markdown", "shiny", "shinydashboard", "DT")
description <- read.dcf(file.path(source, "DESCRIPTION"))
suggests <- if ("Suggests" %in% colnames(description)) description[, "Suggests"] else ""
suggests <- trimws(sub("\\(.*", "", strsplit(gsub("\n", " ", suggests), ",")[[1]]))
suggests <- setdiff(suggests[suggests != ""], c(skip, package))

refs <- unique(c(
  sprintf("%s@%s", package, version),
  "SqlRender",
  suggests,
  "Eunomia", "CommonDataModel", "DatabaseConnector", "testthat", "xml2", "jsonlite", "withr"
))
if (!requireNamespace("pak", quietly = TRUE)) {
  install.packages("pak", lib = lib)
}
pak::pkg_install(refs, lib = lib, upgrade = FALSE, ask = FALSE, dependencies = NA)

installed <- packageVersion(package, lib.loc = lib)
if (installed != version) {
  stop(sprintf("%s %s installed, expected %s", package, installed, version))
}
