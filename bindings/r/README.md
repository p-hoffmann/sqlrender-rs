# SqlRenderRs

A drop-in replacement for the R package [SqlRender](https://github.com/OHDSI/SqlRender): the
same exported functions, arguments and defaults, with translation done by `sqlrender-core` in
Rust instead of Java.

Building needs a Rust toolchain (rustc 1.93 or newer, and cargo). Install the source tarball
attached to a GitHub Release; its crates are vendored, so it builds offline:

```r
install.packages("SqlRenderRs_<version>.tar.gz", repos = NULL, type = "source")
```

From git, install in place, so that the build finds `crates/sqlrender-core` in the repository
(a tarball built from this directory alone, `remotes::install_github`'s default, does not have
it and stops with "sqlrender-core not found"):

```r
remotes::install_github("p-hoffmann/sqlrender-rs", subdir = "bindings/r", build = FALSE)
```

or `R CMD INSTALL bindings/r` from a clone of the repository. To migrate, replace `SqlRender::` with `SqlRenderRs::`, or call `library(SqlRenderRs)`
before code that calls the functions unqualified.

The package is licensed under the Apache License 2.0, because it ports SqlRender's R code and
documentation; `LICENSE.note` lists what is ported.

See the [main README](../../README.md#r-and-java-bindings) for what is not supported and where
the output differs from SqlRender.
