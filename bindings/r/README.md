# SqlRenderRs

A drop-in replacement for the R package [SqlRender](https://github.com/OHDSI/SqlRender): the
same exported functions, arguments and defaults, with translation done by `sqlrender-core` in
Rust instead of Java.

```r
remotes::install_github("p-hoffmann/sqlrender-rs", subdir = "bindings/r")
```

Building needs a Rust toolchain (rustc 1.93 or newer, and cargo). The source tarball attached to
each GitHub Release has its crates vendored, so it builds offline, but it still needs rustc and
cargo. To migrate, replace `SqlRender::` with `SqlRenderRs::`, or call `library(SqlRenderRs)`
before code that calls the functions unqualified.

The package is licensed under the Apache License 2.0, because it ports SqlRender's R code and
documentation; `LICENSE.note` lists what is ported.

See the [main README](../../README.md#r-and-java-bindings) for what is not supported and where
the output differs from SqlRender.
