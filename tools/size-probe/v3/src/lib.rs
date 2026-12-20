//! polyglot-sql with only the DuckDB and HANA dialects: DuckDB parse, the DuckDB → HANA rewrites, HANA generate.
use polyglot_sql::{Dialect, DialectType, Expression};

fn run(sql: &str) -> polyglot_sql::Result<String> {
    let mut stmts = Dialect::get(DialectType::DuckDB).parse(sql)?;
    let e: Expression = stmts
        .pop()
        .unwrap_or(Expression::Null(polyglot_sql::expressions::Null));
    let e = polyglot_sql::dialects::duckdb_to_hana(e)?;
    Dialect::get(DialectType::HANA).generate(&e)
}

#[no_mangle]
pub extern "C" fn probe(p: *const u8, n: usize) -> usize {
    let s = unsafe { std::slice::from_raw_parts(p, n) };
    match run(&String::from_utf8_lossy(s)) {
        Ok(o) => o.len(),
        Err(e) => e.to_string().len(),
    }
}
