# The sqlrender-rs repository, for the fixtures the core is tested with: `SQLRENDERRS_REPO`,
# or the first directory above the tests that holds them. NULL when not found (an installed
# package checked outside the repository).
repoRoot <- function() {
  isRepo <- function(dir) {
    file.exists(file.path(dir, "fixtures", "sqlrender", "translate.json")) &&
      dir.exists(file.path(dir, "fixtures", "snapshots"))
  }
  env <- Sys.getenv("SQLRENDERRS_REPO")
  if (env != "") {
    if (!isRepo(env)) {
      stop("SQLRENDERRS_REPO is set but holds no fixtures: ", env)
    }
    return(normalizePath(env))
  }
  dir <- normalizePath(getwd())
  repeat {
    if (isRepo(dir)) {
      return(dir)
    }
    parent <- dirname(dir)
    if (parent == dir) {
      return(NULL)
    }
    dir <- parent
  }
}
