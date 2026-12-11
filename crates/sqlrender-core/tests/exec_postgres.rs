mod common;
use common::exec::{assert_result, load_script, prepare};
use postgres::{Client, NoTls, SimpleQueryMessage};
use sqlrender_core::TargetDialect;

fn run(name: &str) {
    let url =
        std::env::var("PG_URL").expect("PG_URL must be set (postgres://user:pass@host:port/db)");
    let script = load_script(name);
    let stmts = prepare(&script, TargetDialect::PostgreSql, "public");
    let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
    let mut actual: Vec<Vec<Option<String>>> = Vec::new();
    for s in &stmts {
        let msgs = client
            .simple_query(s)
            .unwrap_or_else(|e| panic!("{name} on postgres: {e}\nstatement: {s}"));
        // Keep only the rows of the last statement that returned any (simple_query yields text cells).
        let mut result: Vec<Vec<Option<String>>> = Vec::new();
        for m in msgs {
            if let SimpleQueryMessage::Row(row) = m {
                if result.is_empty() {
                    result.push(
                        row.columns()
                            .iter()
                            .map(|c| Some(c.name().to_string()))
                            .collect(),
                    );
                }
                result.push(
                    (0..row.len())
                        .map(|i| row.get(i).map(str::to_string))
                        .collect(),
                );
            }
        }
        if !result.is_empty() {
            actual = result;
        }
    }
    assert_result(&script, "postgres", actual);
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        #[test]
        #[ignore = "needs PG_URL; run with --include-ignored"]
        fn $name() { run(stringify!($name)); }
    )*};
}

exec_tests!(
    obs_periods,
    concept_labels,
    visit_windows,
    drug_totals,
    dateadd_month_end,
    datefromparts_month_start
);

#[test]
#[ignore = "DATEDIFF(month): elapsed (SqlRender parity) vs SQL Server boundary counting"]
fn datediff_month_boundary() {
    run("datediff_month_boundary");
}

#[test]
#[ignore = "DATEDIFF(hour|minute|second): EPOCH / 3600 (SqlRender parity) is fractional elapsed time, \
            not SQL Server's boundary count, and fails on DATE values"]
fn datediff_time_units() {
    run("datediff_time_units");
}
