# sqlrender-rs for Java

A jar with SqlRender 1.20.0's public static API in `org.ohdsi.sql` (`SqlTranslate`,
`SqlRender`, `SqlSplit`, `BigQuerySparkTranslate`, `StringUtils`), backed by `sqlrender-core`
through JNI. It replaces the SqlRender jar
on the classpath and runs on Java 8 or newer. The jar attached to each GitHub Release carries
the native library for linux-x86_64, linux-aarch64, macos-aarch64 and windows-x86_64.

To build and test it locally against a debug build of the native library:

```sh
cargo build -j 2 -p sqlrender-jni
cd bindings/java && mvn test
```

See the [main README](../../README.md#r-and-java-bindings) for what is not supported and
where the output differs from SqlRender.
