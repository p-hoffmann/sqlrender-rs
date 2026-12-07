# Prepares a self-contained copy of the SqlRenderRs package for `R CMD build`.
#
#   Rscript bindings/r/tools/vendor.R [out-dir]
#
# The package's Rust crate depends on crates/sqlrender-core by a path outside the package, and
# on crates.io and the pinned polyglot fork. A package tarball must build without either, so this
# script writes <out-dir>/SqlRenderRs (default: <repo>/target/r-package/SqlRenderRs), a copy of
# bindings/r in which
#
# - src/rust/sqlrender-core is a copy of the core crate (its sources and its Cargo.toml without
#   dev-dependencies), and src/rust/Cargo.toml points at it;
# - src/rust/vendor.tar.xz holds every other crate, from `cargo vendor` with the package's own
#   Cargo.lock (so the polyglot fork at the pinned rev), and src/rust/vendor-config.toml makes
#   cargo use it; src/Makevars then builds offline.
#
# It first checks that the package's polyglot pin equals the root workspace's. Then:
#
#   R CMD build <out-dir>/SqlRenderRs
#
# None of this output is committed.

args <- commandArgs(trailingOnly = TRUE)

scriptPath <- function() {
  arg <- grep("^--file=", commandArgs(trailingOnly = FALSE), value = TRUE)
  if (length(arg) != 1) {
    stop("run this script with Rscript")
  }
  normalizePath(sub("^--file=", "", arg))
}

pkgDir <- dirname(dirname(scriptPath()))
repo <- normalizePath(file.path(pkgDir, "..", ".."))
outDir <- if (length(args) >= 1) args[[1]] else file.path(repo, "target", "r-package")

run <- function(cmd, args, wd = NULL, stdout = "") {
  if (!is.null(wd)) {
    old <- setwd(wd)
    on.exit(setwd(old))
  }
  out <- system2(cmd, args, stdout = stdout)
  status <- if (isTRUE(stdout)) attr(out, "status") else out
  if (!is.null(status) && status != 0) {
    stop(sprintf("`%s %s` failed with status %s", cmd, paste(args, collapse = " "), status))
  }
  out
}

# The `polyglot-sql = ...` line of a manifest's [patch.crates-io] table.
polyglotPin <- function(manifest) {
  lines <- trimws(readLines(manifest))
  start <- which(lines == "[patch.crates-io]")
  if (length(start) != 1) {
    stop("no [patch.crates-io] table in ", manifest)
  }
  rest <- lines[-seq_len(start)]
  end <- which(startsWith(rest, "["))
  table <- if (length(end) > 0) rest[seq_len(end[1] - 1)] else rest
  pin <- grep("^polyglot-sql\\s*=", table, value = TRUE)
  if (length(pin) != 1) {
    stop("no polyglot-sql pin in the [patch.crates-io] table of ", manifest)
  }
  gsub("\\s+", " ", pin)
}

rootPin <- polyglotPin(file.path(repo, "Cargo.toml"))
pkgPin <- polyglotPin(file.path(pkgDir, "src", "rust", "Cargo.toml"))
if (!identical(rootPin, pkgPin)) {
  stop(
    "The polyglot pins differ:\n  Cargo.toml:                  ", rootPin,
    "\n  bindings/r/src/rust/Cargo.toml: ", pkgPin
  )
}
message("polyglot pin: ", pkgPin)

# A clean copy of the package, without build outputs.
stage <- file.path(outDir, "SqlRenderRs")
unlink(stage, recursive = TRUE)
dir.create(outDir, recursive = TRUE, showWarnings = FALSE)
tracked <- run(
  "git", c("-C", shQuote(repo), "ls-files", "--cached", "--others", "--exclude-standard", "--", "bindings/r"),
  stdout = TRUE
)
if (length(tracked) == 0) {
  stop("no tracked files under bindings/r")
}
for (file in tracked) {
  dest <- file.path(stage, sub("^bindings/r/", "", file))
  dir.create(dirname(dest), recursive = TRUE, showWarnings = FALSE)
  if (!file.copy(file.path(repo, file), dest)) {
    stop("could not copy ", file)
  }
}
rustDir <- file.path(stage, "src", "rust")

# The core crate: its sources, and its manifest without dev-dependencies (inside the package's
# Cargo workspace it is a member, whose dev-dependencies would otherwise be vendored too).
coreSrc <- file.path(repo, "crates", "sqlrender-core")
coreDest <- file.path(rustDir, "sqlrender-core")
dir.create(coreDest, recursive = TRUE)
invisible(file.copy(file.path(coreSrc, "src"), coreDest, recursive = TRUE))
manifest <- readLines(file.path(coreSrc, "Cargo.toml"))
sections <- cumsum(grepl("^\\[", manifest))
devSection <- unique(sections[manifest == "[dev-dependencies]"])
writeLines(manifest[!sections %in% devSection], file.path(coreDest, "Cargo.toml"))

pkgManifest <- file.path(rustDir, "Cargo.toml")
lines <- readLines(pkgManifest)
pathDep <- 'path = "../../../../crates/sqlrender-core"'
if (sum(grepl(pathDep, lines, fixed = TRUE)) != 1) {
  stop("src/rust/Cargo.toml has no sqlrender-core dependency on ", pathDep)
}
lines <- sub(pathDep, 'path = "sqlrender-core"', lines, fixed = TRUE)
writeLines(lines, pkgManifest)

# Every other crate, as the lockfile pins them.
config <- run(
  "cargo", c("vendor", "--locked", "--versioned-dirs", "--manifest-path", "Cargo.toml", "vendor"),
  wd = rustDir, stdout = TRUE
)
config <- config[nzchar(config)]
if (!any(grepl("vendored-sources", config, fixed = TRUE))) {
  stop("cargo vendor printed no source replacement")
}
writeLines(c("# Written by tools/vendor.R: build from the vendored crates.", config),
           file.path(rustDir, "vendor-config.toml"))
polyglot <- list.files(file.path(rustDir, "vendor"), pattern = "^polyglot-sql-")
if (length(polyglot) == 0) {
  stop("the vendored crates do not include polyglot-sql")
}
run("tar", c("-cJf", "vendor.tar.xz", "vendor"), wd = rustDir)
unlink(file.path(rustDir, "vendor"), recursive = TRUE)
unlink(file.path(rustDir, "target"), recursive = TRUE)

message("Wrote ", stage, " (", round(file.size(file.path(rustDir, "vendor.tar.xz")) / 2^20, 1),
        " MiB of vendored crates). Next: R CMD build ", stage)
