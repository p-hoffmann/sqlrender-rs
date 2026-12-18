//! Target profiles: per SqlRender target, the polyglot dialect it is written through and the
//! OHDSI transforms that run for it. The pipeline (`super::pipeline`), the write dialect
//! (`super::polyglot_target`) and the write-dialect registration (`super::ohdsi_dialect`) all
//! read this table; nothing else in the crate matches on the target to pick a pipeline.

use super::transforms::{
    bigquery, concat, containers, date_guard, dates, functions, hints, hive, impala, iris, netezza,
    oracle, postgresql, redshift, set_ops, snowflake, spark, spelling, sqlite, statements,
    temp_tables, tsql, types,
};
use super::{TextTransform, Transform};
use crate::dialect::TargetDialect;
use polyglot_sql::DialectType;

/// How a target gets SQL Server's `#temp` tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TempStrategy {
    /// The target has session-scoped temp tables of its own.
    Native,
    /// Temp tables become ordinary tables named `<schema>.<session_id><name>`; `drop` says
    /// what a temp table's `CREATE TABLE` does first about a leftover table of that name, and
    /// `global` what becomes of a global temp name (`##name`), and `prefix` where the temp
    /// emulation schema goes.
    Emulated {
        drop: TempDrop,
        global: TempGlobal,
        prefix: TempPrefix,
    },
}

/// Where an emulating target writes the temp emulation schema of an emulated name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TempPrefix {
    /// Once, on the table reference: `<schema>.<session_id>t`, with a column qualifier
    /// `<session_id>t.a` (SqlRender's `#@table.@field` rows) and a global name
    /// `<schema>.<session_id><session_id>g`.
    Table,
    /// Before every `#`, as SqlRender's bare `#` → `%temp_prefix%%session_id%` row writes it
    /// (iris, which has no `#@table.@field` row): the qualifier `<schema>.<session_id>t.a`,
    /// the global name `<schema>.<session_id><schema>.<session_id>g`, and `s.#t` →
    /// `s.<schema>.<session_id>t`. Without a schema the same as [`TempPrefix::Table`].
    EveryHash,
}

/// What an emulating target makes of a global temp name (`##name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TempGlobal {
    /// Kept as written (Oracle: SqlRender's oracle rows protect `##`).
    AsWritten,
    /// Emulated like a local temp table, each `#` becoming the session id:
    /// `<schema>.<session_id><session_id><name>` (spark: SqlRender's `#` row applies to both
    /// `#`s), see `temp_tables`.
    Emulated,
}

/// What an emulated temp table's `CREATE TABLE` does first (SqlRender's `CREATE TABLE #@table`
/// rows): the table may be left over from an earlier session with the same id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TempDrop {
    /// Nothing: an existing table makes the `CREATE TABLE` fail.
    Keep,
    /// `DROP TABLE IF EXISTS <name>;` before it (spark, bigquery), see
    /// [`temp_tables::drop_if_exists`].
    IfExists,
    /// The target's statement pass writes its own drop (Oracle's PL/SQL block).
    Target,
}

/// Everything the pipeline needs to know about one target.
#[derive(Debug)]
pub(crate) struct TargetProfile {
    /// The polyglot dialect the write dialect is based on.
    pub base: DialectType,
    /// The OHDSI write dialect's name: `"ohdsi-<name with spaces as ->"`.
    pub writer: &'static str,
    /// polyglot's built-in write dialect, for a transpile without the OHDSI hooks.
    pub plain: &'static str,
    /// How `#temp` tables are written (read by `temp_tables::rewrite`).
    pub temp: TempStrategy,
    /// Run on the statement text before parsing, in order.
    pub text: &'static [TextTransform],
    /// Run on the parsed T-SQL AST, before polyglot's own rewrites, in order.
    pub source: &'static [Transform],
    /// Run before the target dialect's own transform, in order.
    pub pre_target: &'static [Transform],
    /// Run right before generation, in order.
    pub target: &'static [Transform],
}

/// The M1 source transforms (duckdb, trexdb, postgresql), in application order.
const M1_SOURCE: &[Transform] = &[
    statements::check,
    date_guard::guard,
    statements::drop_dbo,
    containers::hoist,
    spelling::mark,
    statements::rewrite,
    temp_tables::rewrite,
    types::rewrite,
    concat::mark,
    dates::rewrite,
    functions::rewrite,
    set_ops::balance,
];

/// The M1 pre-target transforms.
const M1_PRE_TARGET: &[Transform] = &[
    spelling::strip_added_null_ordering,
    spelling::shield_quoted_at_columns,
];

/// The M1 target transforms, in application order.
const M1_TARGET: &[Transform] = &[
    containers::unhoist,
    concat::rewrite,
    spelling::rewrite,
    spelling::unmark,
    set_ops::flatten,
    date_guard::as_written,
    // Last: may turn the statement into a `Command`, which no later pass can see into.
    statements::cluster,
];

/// PostgreSQL's target transforms: the M1 ones with its own rules (`transforms::postgresql`).
const POSTGRESQL_TARGET: &[Transform] = &[
    containers::unhoist,
    concat::rewrite,
    spelling::rewrite,
    spelling::unmark,
    set_ops::flatten,
    postgresql::int_date_parts,
    date_guard::as_written,
    // Last: may turn the statement into a `Command`, which no later pass can see into.
    statements::cluster,
];

/// duckdb and trexdb.
static DUCKDB: TargetProfile = TargetProfile {
    base: DialectType::DuckDB,
    writer: "ohdsi-duckdb",
    plain: "duckdb",
    temp: TempStrategy::Native,
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: M1_SOURCE,
    pre_target: M1_PRE_TARGET,
    target: M1_TARGET,
};

static POSTGRESQL: TargetProfile = TargetProfile {
    base: DialectType::PostgreSQL,
    writer: "ohdsi-postgresql",
    plain: "postgresql",
    temp: TempStrategy::Native,
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: M1_SOURCE,
    pre_target: M1_PRE_TARGET,
    target: POSTGRESQL_TARGET,
};

/// sql server, pdw and synapse; transforms tell them apart through `ctx.target`
/// (see `transforms::tsql`). Temp tables keep their `#`.
///
/// polyglot skips the read dialect's transform when the write dialect has the same base
/// (T-SQL → T-SQL), so the source hook never runs here: the source rewrites run as
/// pre-target transforms, which see the tree as parsed.
static SQLSERVER: TargetProfile = TargetProfile {
    base: DialectType::TSQL,
    writer: "ohdsi-sqlserver",
    plain: "tsql",
    temp: TempStrategy::Native,
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: &[],
    pre_target: &[
        statements::check,
        date_guard::guard,
        tsql::rewrite,
        tsql::distribute,
        hints::place,
    ],
    target: &[
        tsql::spelling,
        date_guard::as_written,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        tsql::statements,
    ],
};

/// sqlite and sqlite extended; transforms tell them apart through `ctx.target` (see
/// `transforms::sqlite`). Temp tables live in SQLite's `temp` schema.
static SQLITE: TargetProfile = TargetProfile {
    base: DialectType::SQLite,
    writer: "ohdsi-sqlite",
    plain: "sqlite",
    temp: TempStrategy::Native,
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: &[
        statements::check,
        date_guard::guard,
        statements::drop_dbo,
        containers::hoist,
        spelling::mark,
        sqlite::select_into,
        statements::rewrite,
        sqlite::temp_tables,
        temp_tables::rewrite,
        types::rewrite,
        concat::mark,
        sqlite::rewrite,
        set_ops::balance,
        // Last: tag what polyglot's normalisation would otherwise rewrite (concatenations,
        // pinned cast types); a source pass after them would build untagged nodes and lose
        // the pins.
        concat::shield,
        spelling::shield_pinned_casts,
    ],
    pre_target: &[spelling::strip_added_null_ordering],
    target: &[
        containers::unhoist,
        concat::rewrite,
        spelling::rewrite,
        spelling::unmark,
        sqlite::spelling,
        set_ops::flatten,
        sqlite::in_before_union,
        date_guard::as_written,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        sqlite::statements,
    ],
};

/// Redshift: the PostgreSQL passes where SqlRender's rules agree, with Redshift's own rules
/// (see `transforms::redshift`); shared passes branch on `ctx.target` where it spells a rule
/// differently. Temp tables keep their `#`; CTEs stay after `INSERT INTO` (no `unhoist`).
static REDSHIFT: TargetProfile = TargetProfile {
    base: DialectType::Redshift,
    writer: "ohdsi-redshift",
    plain: "redshift",
    temp: TempStrategy::Native,
    text: &[
        date_guard::protect_date_calls,
        tsql::dbplyr_aliases,
        redshift::float_parameter,
    ],
    source: &[
        statements::check,
        date_guard::guard,
        statements::drop_dbo,
        containers::hoist,
        spelling::mark,
        redshift::select_into,
        statements::rewrite,
        hints::place,
        redshift::hide_temp_tables,
        concat::mark,
        dates::rewrite,
        functions::rewrite,
        redshift::rewrite,
        set_ops::balance,
    ],
    pre_target: M1_PRE_TARGET,
    target: &[
        concat::rewrite,
        spelling::rewrite,
        spelling::unmark,
        redshift::spelling,
        set_ops::flatten,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        redshift::statements,
    ],
};

/// Snowflake: SqlRender's Snowflake rules (see `transforms::snowflake`) with the shared passes
/// where they agree. Temp tables get the session prefix; CTEs stay after `INSERT INTO` (no
/// `unhoist`).
static SNOWFLAKE: TargetProfile = TargetProfile {
    base: DialectType::Snowflake,
    writer: "ohdsi-snowflake",
    plain: "snowflake",
    temp: TempStrategy::Native,
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: &[
        statements::check,
        date_guard::guard,
        statements::drop_dbo,
        containers::hoist,
        spelling::mark,
        snowflake::select_into,
        statements::rewrite,
        snowflake::temp_tables,
        types::rewrite,
        concat::mark,
        snowflake::rewrite,
        set_ops::balance,
    ],
    pre_target: &[spelling::strip_added_null_ordering, snowflake::pinned_casts],
    target: &[
        concat::rewrite,
        spelling::rewrite,
        spelling::unmark,
        snowflake::spelling,
        set_ops::flatten,
        date_guard::as_written,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        snowflake::statements,
    ],
};

/// Oracle: SqlRender's Oracle rules (see `transforms::oracle`) with the shared passes where
/// they agree. Temp tables are emulated (`<schema>.<session id>name`, see
/// `transforms::temp_tables`); CTEs stay after `INSERT INTO` (no `unhoist`).
static ORACLE: TargetProfile = TargetProfile {
    base: DialectType::Oracle,
    writer: "ohdsi-oracle",
    plain: "oracle",
    temp: TempStrategy::Emulated {
        drop: TempDrop::Target,
        global: TempGlobal::AsWritten,
        prefix: TempPrefix::Table,
    },
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: &[
        statements::check,
        date_guard::guard,
        statements::drop_dbo,
        containers::hoist,
        spelling::mark,
        oracle::select_into,
        statements::rewrite,
        temp_tables::rewrite,
        concat::mark,
        oracle::rewrite,
        set_ops::balance,
    ],
    pre_target: &[spelling::strip_added_null_ordering],
    target: &[
        concat::rewrite,
        spelling::rewrite,
        spelling::unmark,
        temp_tables::restore_global,
        oracle::spelling,
        set_ops::flatten,
        date_guard::as_written,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        oracle::statements,
    ],
};

/// Spark (Databricks): SqlRender's Spark rules (see `transforms::spark`) with the shared
/// passes where they agree. Temp tables are emulated (`<schema>.<session id>name`, see
/// `transforms::temp_tables`), on Delta tables; CTEs stay after `INSERT INTO` (no `unhoist`).
static SPARK: TargetProfile = TargetProfile {
    base: DialectType::Spark,
    writer: "ohdsi-spark",
    plain: "spark",
    temp: TempStrategy::Emulated {
        drop: TempDrop::IfExists,
        global: TempGlobal::Emulated,
        prefix: TempPrefix::Table,
    },
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: &[
        statements::check,
        date_guard::guard,
        statements::drop_dbo,
        containers::hoist,
        spelling::mark,
        statements::rewrite,
        temp_tables::rewrite,
        concat::mark,
        spark::rewrite,
        set_ops::balance,
        // In the source pass: polyglot's T-SQL to Spark normalisation, which runs before
        // the pre-target pass, makes every `@x` column a `${x}` parameter.
        spelling::shield_quoted_at_columns,
    ],
    pre_target: &[spelling::strip_added_null_ordering],
    target: &[
        concat::rewrite,
        spelling::rewrite,
        spelling::unmark,
        set_ops::flatten,
        // Before any pass that prints part of the tree as text.
        concat::replace_with_concat,
        date_guard::as_written,
        spark::spelling,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        spark::statements,
    ],
};

/// BigQuery: SqlRender's `translatebigQuery` and its BigQuery rules (see `transforms::bigquery`)
/// with the shared passes where they agree. Temp tables are emulated (`<schema>.<session
/// id>name`, see `transforms::temp_tables`); CTEs stay after `INSERT INTO` (no `unhoist`).
static BIGQUERY: TargetProfile = TargetProfile {
    base: DialectType::BigQuery,
    writer: "ohdsi-bigquery",
    plain: "bigquery",
    temp: TempStrategy::Emulated {
        drop: TempDrop::IfExists,
        global: TempGlobal::Emulated,
        prefix: TempPrefix::Table,
    },
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: &[
        statements::check,
        date_guard::guard,
        containers::hoist,
        // `translatebigQuery`, on the tree as written.
        bigquery::lower_case,
        bigquery::cte_aliases,
        bigquery::select_list_references,
        spelling::mark,
        statements::rewrite,
        temp_tables::rewrite,
        concat::mark,
        bigquery::rewrite,
        set_ops::balance,
    ],
    pre_target: &[spelling::strip_added_null_ordering],
    target: &[
        spelling::rewrite,
        spelling::unmark,
        set_ops::flatten,
        // Before any pass that prints part of the tree as text.
        concat::replace_with_concat,
        date_guard::as_written,
        bigquery::spelling,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        bigquery::statements,
    ],
};

/// Hive: SqlRender's hive rules (see `transforms::hive`) with the shared passes where they
/// agree. Temp tables are Hive's own (`CREATE TEMPORARY TABLE`); CTEs stay after
/// `INSERT INTO` (no `unhoist`).
static HIVE: TargetProfile = TargetProfile {
    base: DialectType::Hive,
    writer: "ohdsi-hive",
    plain: "hive",
    temp: TempStrategy::Native,
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: &[
        statements::check,
        date_guard::guard,
        statements::drop_dbo,
        containers::hoist,
        spelling::mark,
        statements::rewrite,
        temp_tables::rewrite,
        concat::mark,
        hive::rewrite,
        set_ops::balance,
        // In the source pass: polyglot's T-SQL to Hive normalisation, which runs before the
        // pre-target pass, makes every `@x` column a `${x}` variable.
        spelling::shield_quoted_at_columns,
    ],
    pre_target: &[spelling::strip_added_null_ordering],
    target: &[
        concat::rewrite,
        spelling::rewrite,
        spelling::unmark,
        set_ops::flatten,
        date_guard::as_written,
        hive::spelling,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        hive::statements,
    ],
};

/// Impala: SqlRender's impala rules (see `transforms::impala`) with the shared passes where
/// they agree, written through polyglot's Hive (with the Hive writer's settings). Temp tables
/// are emulated (`<schema>.<session id>name`, see `transforms::temp_tables`), without a drop
/// first; a global temp name stays as written. CTEs stay after `INSERT INTO` (no `unhoist`).
static IMPALA: TargetProfile = TargetProfile {
    base: DialectType::Hive,
    writer: IMPALA_WRITER,
    plain: "hive",
    temp: TempStrategy::Emulated {
        drop: TempDrop::Keep,
        global: TempGlobal::AsWritten,
        prefix: TempPrefix::Table,
    },
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: &[
        statements::check,
        date_guard::guard,
        statements::drop_dbo,
        containers::hoist,
        spelling::mark,
        statements::rewrite,
        temp_tables::rewrite,
        impala::rewrite,
        set_ops::balance,
        // In the source pass: polyglot's T-SQL to Hive normalisation, which runs before the
        // pre-target pass, makes every `@x` column a `${x}` variable.
        spelling::shield_quoted_at_columns,
    ],
    pre_target: &[spelling::strip_added_null_ordering],
    target: &[
        spelling::rewrite,
        spelling::unmark,
        temp_tables::restore_global,
        set_ops::flatten,
        // Before any pass that prints part of the tree as text.
        concat::replace_with_concat,
        date_guard::as_written,
        impala::spelling,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        impala::statements,
    ],
};

/// Impala's, Netezza's and IRIS's write dialects: their generator settings differ from those
/// of their base (Hive, PostgreSQL, polyglot's generic SQL), see
/// `ohdsi_dialect::writer_settings`.
pub(crate) const IMPALA_WRITER: &str = "ohdsi-impala";
pub(crate) const NETEZZA_WRITER: &str = "ohdsi-netezza";
pub(crate) const IRIS_WRITER: &str = "ohdsi-iris";

/// Netezza: SqlRender's netezza rules (see `transforms::netezza`) with the shared passes where
/// they agree, written through polyglot's PostgreSQL. Temp tables are Netezza's own (`#`
/// dropped, `CREATE TEMP TABLE`); CTEs stay after `INSERT INTO` (no `unhoist`).
static NETEZZA: TargetProfile = TargetProfile {
    base: DialectType::PostgreSQL,
    writer: NETEZZA_WRITER,
    plain: "postgresql",
    temp: TempStrategy::Native,
    text: &[date_guard::protect_date_calls, tsql::dbplyr_aliases],
    source: &[
        statements::check,
        date_guard::guard,
        statements::drop_dbo,
        containers::hoist,
        spelling::mark,
        statements::rewrite,
        temp_tables::rewrite,
        hints::place,
        concat::mark,
        netezza::rewrite,
        set_ops::balance,
    ],
    pre_target: &[spelling::strip_added_null_ordering],
    target: &[
        concat::rewrite,
        spelling::rewrite,
        spelling::unmark,
        set_ops::flatten,
        date_guard::as_written,
        netezza::spelling,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        netezza::statements,
    ],
};

/// InterSystems IRIS: SqlRender's iris rules (see `transforms::iris`) with the shared passes
/// where they agree, written through polyglot's generic SQL (chosen by probe: it keeps
/// T-SQL's spelling where SqlRender does, writes `||` and double-quoted names, which IRIS
/// needs, with `TOP` from the `ohdsi-iris` writer settings). Temp tables are emulated
/// (`<schema>.<session id>name`, see `transforms::temp_tables`), the schema before every `#`
/// as SqlRender's text rule writes it, and made by `CREATE GLOBAL TEMPORARY TABLE`; CTEs stay
/// before `INSERT INTO` (`unhoist`), as SqlRender keeps them.
static IRIS: TargetProfile = TargetProfile {
    base: DialectType::Generic,
    writer: IRIS_WRITER,
    plain: "generic",
    temp: TempStrategy::Emulated {
        drop: TempDrop::Target,
        global: TempGlobal::Emulated,
        prefix: TempPrefix::EveryHash,
    },
    text: &[
        date_guard::protect_date_calls,
        tsql::dbplyr_aliases,
        iris::ctas_parentheses,
    ],
    source: &[
        statements::check,
        date_guard::guard,
        statements::drop_dbo,
        containers::hoist,
        spelling::mark,
        iris::select_into,
        statements::rewrite,
        temp_tables::rewrite,
        concat::mark,
        iris::rewrite,
        set_ops::balance,
    ],
    pre_target: &[spelling::strip_added_null_ordering],
    target: &[
        containers::unhoist,
        concat::rewrite,
        spelling::rewrite,
        spelling::unmark,
        set_ops::flatten,
        date_guard::as_written,
        iris::spelling,
        // Last: may turn the statement into a `Command`, which no later pass can see into.
        iris::statements,
    ],
};

/// Every profile once, e.g. to register each write dialect.
pub(crate) static PROFILES: [&TargetProfile; 13] = [
    &DUCKDB,
    &POSTGRESQL,
    &SQLSERVER,
    &SQLITE,
    &REDSHIFT,
    &SNOWFLAKE,
    &ORACLE,
    &SPARK,
    &BIGQUERY,
    &HIVE,
    &IMPALA,
    &NETEZZA,
    &IRIS,
];

/// The profile for `t`: every SqlRender dialect has one ([`TargetDialect::Hana`] is not one).
pub(crate) fn profile(t: TargetDialect) -> &'static TargetProfile {
    use TargetDialect as T;
    match t {
        T::DuckDb | T::TrexDb => &DUCKDB,
        T::PostgreSql => &POSTGRESQL,
        T::SqlServer | T::Pdw | T::Synapse => &SQLSERVER,
        T::Sqlite | T::SqliteExtended => &SQLITE,
        T::Redshift => &REDSHIFT,
        T::Snowflake => &SNOWFLAKE,
        T::Oracle => &ORACLE,
        T::Spark => &SPARK,
        T::BigQuery => &BIGQUERY,
        T::Hive => &HIVE,
        T::Impala => &IMPALA,
        T::Netezza => &NETEZZA,
        T::Iris => &IRIS,
        // Not a SqlRender dialect: `translate::context` rejects it before any profile is used.
        T::Hana => unreachable!("HANA is a target of DuckDB input only"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::transforms::test_util::tr;

    #[test]
    fn every_target_has_a_profile() {
        for t in crate::supported_dialects() {
            let p = profile(*t);
            // The T-SQL family's source rewrites run before the target (see SQLSERVER).
            assert!(
                !p.source.is_empty() || p.base == DialectType::TSQL,
                "{}",
                t.name()
            );
            assert!(!p.target.is_empty(), "{}", t.name());
        }
        // trexdb translates exactly like duckdb.
        assert!(std::ptr::eq(
            profile(TargetDialect::TrexDb),
            profile(TargetDialect::DuckDb)
        ));
    }

    #[test]
    fn profiles_do_not_leak_between_targets() {
        let sql = "SELECT DATEADD(day, 1, d) FROM #t";
        let first = tr(sql, TargetDialect::DuckDb);
        let pg = tr(sql, TargetDialect::PostgreSql);
        let third = tr(sql, TargetDialect::DuckDb);
        assert_eq!(first, third);
        assert_ne!(first, pg);
        // Spark between two other targets: its emulated temp table and its `DATEADD` rule
        // stay with spark, and neither target's rules reach spark.
        let spark = tr(sql, TargetDialect::Spark);
        assert_eq!(spark, "SELECT DATEADD(day, 1, d) FROM abcdefght");
        assert_eq!(tr(sql, TargetDialect::PostgreSql), pg);
        assert_eq!(tr(sql, TargetDialect::Spark), spark);
        assert_eq!(tr(sql, TargetDialect::DuckDb), first);
        // BigQuery between two other targets: its lower-casing (which skips string literals),
        // its emulated temp table and its `DATEADD` rule stay with bigquery, and the other
        // targets keep their case.
        let sql = "SELECT DATEADD(day, 1, D), 'Ab' AS X FROM #t";
        let bigquery = tr(sql, TargetDialect::BigQuery);
        assert_eq!(
            bigquery,
            "select DATE_ADD(IF(SAFE_CAST(d  AS DATE) IS NULL,PARSE_DATE('%Y%m%d', \
             cast(d  AS STRING)),SAFE_CAST(d  AS DATE)), INTERVAL 1 DAY), 'Ab' as x \
             from abcdefght"
        );
        let duckdb = tr(sql, TargetDialect::DuckDb);
        assert_eq!(
            duckdb,
            "SELECT (D + TO_DAYS(CAST(1 AS INTEGER))), 'Ab' AS X FROM t"
        );
        let spark = tr(sql, TargetDialect::Spark);
        assert_eq!(spark, "SELECT DATEADD(day, 1, D), 'Ab' AS X FROM abcdefght");
        assert_eq!(tr(sql, TargetDialect::BigQuery), bigquery);
        assert_eq!(tr(sql, TargetDialect::DuckDb), duckdb);
        assert_eq!(tr(sql, TargetDialect::Spark), spark);
        assert_eq!(tr(sql, TargetDialect::BigQuery), bigquery);
    }

    /// SqlRender 1.20.0's spark output without a temp emulation schema (session `abcdefgh`),
    /// up to spaces at line ends: the emulated name has no schema, a leftover table is dropped
    /// first, and the table is a Delta table made by `CREATE TABLE … AS`.
    #[test]
    fn emulated_temp_without_schema_m3() {
        let spark = |sql| tr(sql, TargetDialect::Spark);
        assert_eq!(
            spark("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a"),
            "SELECT abcdefght.a FROM abcdefght JOIN s.p ON abcdefght.a = p.a"
        );
        assert_eq!(
            spark("CREATE TABLE #t (a INT);"),
            "DROP TABLE IF EXISTS abcdefght;\nCREATE TABLE abcdefght\nUSING DELTA\nAS\nSELECT\n\
             CAST(NULL AS int) AS a WHERE 1 = 0;"
        );
        assert_eq!(
            spark("SELECT a INTO #t FROM s;"),
            "DROP TABLE IF EXISTS abcdefght;\nCREATE TABLE abcdefght\nUSING DELTA\nAS\nSELECT\na\n\
             FROM\ns;"
        );
        assert_eq!(
            spark("SELECT * FROM @schema.#t;"),
            "SELECT * FROM @schema.abcdefght;"
        );
        assert_eq!(spark("DROP TABLE #t;"), "DROP TABLE abcdefght;");
        assert_eq!(
            profile(TargetDialect::Spark).temp,
            TempStrategy::Emulated {
                drop: TempDrop::IfExists,
                global: TempGlobal::Emulated,
                prefix: TempPrefix::Table,
            }
        );
        // SqlRender 1.20.0's bigquery output (session `abcdefgh`), up to its spacing and the
        // case of the words its rows do not write: the same names, the table made by a plain
        // `CREATE TABLE`, each `#` of a global name the session id.
        let bq = |sql| tr(sql, TargetDialect::BigQuery);
        assert_eq!(
            bq("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a;"),
            "select abcdefght.a from abcdefght join s.p on abcdefght.a = p.a;"
        );
        assert_eq!(
            bq("CREATE TABLE #t (a INT);"),
            "DROP TABLE IF EXISTS abcdefght;\nCREATE TABLE abcdefght (a INT64);"
        );
        assert_eq!(
            bq("SELECT a INTO #t FROM s;"),
            "DROP TABLE IF EXISTS abcdefght;\nCREATE TABLE abcdefght AS\nSELECT\na\nFROM\ns;"
        );
        assert_eq!(
            bq("SELECT * FROM @schema.#t;"),
            "select * from @schema.abcdefght;"
        );
        assert_eq!(bq("DROP TABLE #t;"), "drop table abcdefght;");
        assert_eq!(
            bq("CREATE TABLE ##g (a INT); SELECT ##g.a FROM ##g;"),
            "DROP TABLE IF EXISTS abcdefghabcdefghg;\nCREATE TABLE abcdefghabcdefghg (a INT64);\n\
             select abcdefghabcdefghg.a from abcdefghabcdefghg;"
        );
        assert_eq!(
            profile(TargetDialect::BigQuery).temp,
            TempStrategy::Emulated {
                drop: TempDrop::IfExists,
                global: TempGlobal::Emulated,
                prefix: TempPrefix::Table,
            }
        );
        // SqlRender 1.20.0's impala output (session `abcdefgh`), up to spaces at line ends and
        // starts: the same names, no leftover table dropped, the table made by `CREATE TABLE …
        // STORED AS PARQUET AS` and its statistics computed; a global temp name is kept as
        // written (SqlRender's `##` rows protect it), which Impala rejects, as it rejects
        // SqlRender's.
        let impala = |sql| tr(sql, TargetDialect::Impala);
        assert_eq!(
            impala("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a"),
            "SELECT abcdefght.a FROM abcdefght JOIN s.p ON abcdefght.a = p.a"
        );
        assert_eq!(
            impala("CREATE TABLE #t (a INT);"),
            "CREATE TABLE abcdefght (a INT);"
        );
        assert_eq!(
            impala("SELECT a INTO #t FROM s;"),
            "CREATE TABLE abcdefght STORED AS PARQUET AS\nSELECT\na\nFROM\ns;\n\
             COMPUTE STATS abcdefght;"
        );
        assert_eq!(
            impala("SELECT * FROM @schema.#t;"),
            "SELECT * FROM @schema.abcdefght;"
        );
        assert_eq!(impala("DROP TABLE #t;"), "DROP TABLE abcdefght;");
        assert_eq!(
            impala("CREATE TABLE ##g (a INT); SELECT ##g.a FROM ##g;"),
            "CREATE TABLE ##g (a INT);\nSELECT ##g.a FROM ##g;"
        );
        // With a temp emulation schema: the table gets it, a column qualifier does not.
        let opts = crate::TranslateOptions {
            temp_emulation_schema: Some("tmp".into()),
            session_id: Some("abcdefgh".into()),
            ..Default::default()
        };
        let with_schema = |sql| {
            crate::translate::translate_any_target(sql, TargetDialect::Impala, &opts).unwrap()
        };
        assert_eq!(
            with_schema("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a"),
            "SELECT abcdefght.a FROM tmp.abcdefght JOIN s.p ON abcdefght.a = p.a"
        );
        assert_eq!(
            with_schema("SELECT a INTO #t FROM s; DROP TABLE #t;"),
            "CREATE TABLE tmp.abcdefght STORED AS PARQUET AS\nSELECT\na\nFROM\ns;\n\
             COMPUTE STATS tmp.abcdefght;\nDROP TABLE tmp.abcdefght;"
        );
        assert_eq!(
            with_schema("CREATE TABLE ##g (a INT); SELECT ##g.a FROM ##g;"),
            "CREATE TABLE ##g (a INT);\nSELECT ##g.a FROM ##g;"
        );
        assert_eq!(
            profile(TargetDialect::Impala).temp,
            TempStrategy::Emulated {
                drop: TempDrop::Keep,
                global: TempGlobal::AsWritten,
                prefix: TempPrefix::Table,
            }
        );
    }

    /// SqlRender 1.20.0's hive output (fixtures `test-translate-hive:72`, `:74`, and R), up to
    /// spaces and keyword case: Hive has temp tables of its own, so `#name` loses its `#` and
    /// gets no session prefix or temp schema, and the `CREATE` is `TEMPORARY … IF NOT EXISTS`.
    #[test]
    fn hive_temp_native() {
        let hive = |sql| tr(sql, TargetDialect::Hive);
        assert_eq!(
            hive("CREATE TABLE #raw_706 (coh_id int)"),
            "CREATE TEMPORARY TABLE IF NOT EXISTS raw_706 (coh_id INT)"
        );
        assert_eq!(
            hive("select coh_id into #raw_706 from cteRawData;"),
            "CREATE TEMPORARY TABLE IF NOT EXISTS raw_706 AS\nSELECT\ncoh_id\nFROM\ncteRawData;"
        );
        // A permanent table: `IF NOT EXISTS` too, not `TEMPORARY`.
        assert_eq!(
            hive("SELECT a INTO t2 FROM s WHERE x = 1;"),
            "CREATE TABLE IF NOT EXISTS t2 AS\nSELECT\na\nFROM\ns WHERE x = 1;"
        );
        assert_eq!(
            hive("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a;"),
            "SELECT t.a FROM t JOIN s.p ON t.a = p.a;"
        );
        assert_eq!(
            hive("SELECT * FROM @schema.#t;"),
            "SELECT * FROM @schema.t;"
        );
        assert_eq!(hive("DROP TABLE #t;"), "DROP TABLE t;");
        // A temp emulation schema is not used (SqlRender's hive rows have no `%temp_prefix%`).
        let opts = crate::TranslateOptions {
            temp_emulation_schema: Some("tmp".into()),
            session_id: Some("abcdefgh".into()),
            ..Default::default()
        };
        assert_eq!(
            crate::translate::translate_any_target(
                "CREATE TABLE #t (a INT); SELECT #t.a FROM #t;",
                TargetDialect::Hive,
                &opts
            )
            .unwrap(),
            "CREATE TEMPORARY TABLE IF NOT EXISTS t (a INT);\nSELECT t.a FROM t;"
        );
        // A global temp name: SqlRender creates `g` for `CREATE TABLE ##g` but keeps `##g`
        // elsewhere, which Hive cannot parse; here it is `g` everywhere.
        assert_eq!(
            hive("CREATE TABLE ##g (a INT); SELECT ##g.a FROM ##g; DROP TABLE ##g;"),
            "CREATE TEMPORARY TABLE IF NOT EXISTS g (a INT);\nSELECT g.a FROM g;\nDROP TABLE g;"
        );
        assert_eq!(profile(TargetDialect::Hive).temp, TempStrategy::Native);
    }

    /// SqlRender 1.20.0's iris output (fixtures `test-translate-iris:9`, `:22`, `:23`, the
    /// patterns `iris:1469`, `iris:1472`, `iris:1480`, `iris:1483`, and R, session `abcdefgh`),
    /// up to spaces: temp tables are emulated (SqlRender's `#` → `%temp_prefix%%session_id%`
    /// row, for every `#`, the temp emulation schema included in a column qualifier and in each
    /// `#` of a global name), made by `CREATE GLOBAL TEMPORARY TABLE`; `CREATE TABLE #t (…)`
    /// drops a leftover table first, `SELECT … INTO #t FROM …` does not.
    #[test]
    fn iris_global_temp() {
        let iris = |sql| tr(sql, TargetDialect::Iris);
        assert_eq!(
            iris("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a;"),
            "SELECT abcdefght.a FROM abcdefght JOIN s.p ON abcdefght.a = p.a;"
        );
        assert_eq!(
            iris("CREATE TABLE #t (a INT);"),
            "DROP TABLE IF EXISTS abcdefght;\nCREATE GLOBAL TEMPORARY TABLE abcdefght (a INT);"
        );
        // SqlRender's row has no `;`: also unterminated.
        assert_eq!(
            iris("CREATE TABLE #t (a INT)"),
            "DROP TABLE IF EXISTS abcdefght;\nCREATE GLOBAL TEMPORARY TABLE abcdefght (a INT)"
        );
        assert_eq!(
            iris("SELECT a INTO #t FROM s;"),
            "CREATE GLOBAL TEMPORARY TABLE abcdefght AS SELECT a FROM s;"
        );
        assert_eq!(
            iris("WITH c AS (SELECT 1 AS a) SELECT a INTO #t FROM c;"),
            "CREATE GLOBAL TEMPORARY TABLE abcdefght AS WITH c AS (SELECT 1 AS a) SELECT a FROM c;"
        );
        // SqlRender's `SELECT @a INTO @b;` row precedes its `SELECT @a INTO #@b;` row, and its
        // `CREATE TABLE #@table (…)` row needs a column list: both make an ordinary table.
        assert_eq!(
            iris("SELECT a INTO #t;"),
            "CREATE TABLE abcdefght AS SELECT a;"
        );
        assert_eq!(
            iris("CREATE TABLE #t AS SELECT a FROM s;"),
            "CREATE TABLE abcdefght AS SELECT a FROM s;"
        );
        assert_eq!(
            iris("SELECT * FROM @schema.#t;"),
            "SELECT * FROM @schema.abcdefght;"
        );
        assert_eq!(iris("DROP TABLE #t;"), "DROP TABLE abcdefght;");
        assert_eq!(
            iris("IF OBJECT_ID('tempdb..#t', 'U') IS NOT NULL DROP TABLE #t;"),
            "DROP TABLE IF EXISTS abcdefght;"
        );
        assert_eq!(
            iris("CREATE TABLE ##g (a INT); SELECT ##g.a FROM ##g;"),
            "DROP TABLE IF EXISTS abcdefghabcdefghg;\nCREATE GLOBAL TEMPORARY TABLE \
             abcdefghabcdefghg (a INT);\nSELECT abcdefghabcdefghg.a FROM abcdefghabcdefghg;"
        );
        assert_eq!(
            iris("SELECT a FROM #t WHERE x = '#t';"),
            "SELECT a FROM abcdefght WHERE x = '#t';"
        );
        // With a temp emulation schema: SqlRender's text rule puts it before every `#`'s
        // session id, also in a column qualifier and twice in a global name (IRIS reads both,
        // checked in the IRIS container).
        let opts = crate::TranslateOptions {
            temp_emulation_schema: Some("ts".into()),
            session_id: Some("abcdefgh".into()),
            ..Default::default()
        };
        let with_schema =
            |sql| crate::translate::translate_any_target(sql, TargetDialect::Iris, &opts).unwrap();
        assert_eq!(
            with_schema("SELECT #t.a FROM #t JOIN s.p ON #t.a = p.a;"),
            "SELECT ts.abcdefght.a FROM ts.abcdefght JOIN s.p ON ts.abcdefght.a = p.a;"
        );
        assert_eq!(
            with_schema("CREATE TABLE #t (a INT); SELECT a INTO #u FROM #t; DROP TABLE #t;"),
            "DROP TABLE IF EXISTS ts.abcdefght;\nCREATE GLOBAL TEMPORARY TABLE ts.abcdefght \
             (a INT);\nCREATE GLOBAL TEMPORARY TABLE ts.abcdefghu AS SELECT a FROM \
             ts.abcdefght;\nDROP TABLE ts.abcdefght;"
        );
        assert_eq!(
            with_schema("CREATE TABLE ##g (a INT); SELECT ##g.a FROM ##g;"),
            "DROP TABLE IF EXISTS ts.abcdefghts.abcdefghg;\nCREATE GLOBAL TEMPORARY TABLE \
             ts.abcdefghts.abcdefghg (a INT);\nSELECT ts.abcdefghts.abcdefghg.a FROM \
             ts.abcdefghts.abcdefghg;"
        );
        assert_eq!(
            with_schema("SELECT * FROM @schema.#t;"),
            "SELECT * FROM @schema.ts.abcdefght;"
        );
        assert_eq!(
            with_schema("SELECT * FROM s.#t;"),
            "SELECT * FROM s.ts.abcdefght;"
        );
        assert_eq!(
            profile(TargetDialect::Iris).temp,
            TempStrategy::Emulated {
                drop: TempDrop::Target,
                global: TempGlobal::Emulated,
                prefix: TempPrefix::EveryHash,
            }
        );
    }

    #[test]
    fn writer_names_are_registered() {
        crate::ast::ohdsi_dialect::ensure_registered().unwrap();
        for t in TargetDialect::all() {
            let p = profile(*t);
            assert!(
                polyglot_sql::Dialect::get_by_name(p.writer).is_some(),
                "{}: writer {} is not registered",
                t.name(),
                p.writer
            );
            assert!(
                polyglot_sql::Dialect::get_by_name(p.plain).is_some(),
                "{}: plain {} is unknown",
                t.name(),
                p.plain
            );
            assert!(p.writer.starts_with("ohdsi-") && !p.writer.contains(' '));
            assert!(crate::ast::ohdsi_dialect::is_internal(p.writer));
        }
    }

    #[test]
    fn shared_profiles() {
        for t in [
            TargetDialect::SqlServer,
            TargetDialect::Pdw,
            TargetDialect::Synapse,
            TargetDialect::Sqlite,
            TargetDialect::SqliteExtended,
            TargetDialect::Redshift,
            TargetDialect::Snowflake,
            TargetDialect::Oracle,
        ] {
            let _ = profile(t);
        }
        for (a, b) in [
            (TargetDialect::Pdw, TargetDialect::SqlServer),
            (TargetDialect::Synapse, TargetDialect::SqlServer),
            (TargetDialect::SqliteExtended, TargetDialect::Sqlite),
        ] {
            assert!(std::ptr::eq(profile(a), profile(b)));
        }
        assert_eq!(
            profile(TargetDialect::Oracle).temp,
            TempStrategy::Emulated {
                drop: TempDrop::Target,
                global: TempGlobal::AsWritten,
                prefix: TempPrefix::Table,
            }
        );
    }
}
