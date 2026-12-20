//! A cdylib that only calls sqlrender_core::translate_duckdb_to_hana.
use sqlrender_core::{HanaCatalog, HanaColumn, HanaTable};

struct Catalog;

impl HanaCatalog for Catalog {
    fn schema(&self, name: &str) -> Option<String> {
        Some(name.to_uppercase())
    }
    fn table(&self, _schema: &str, name: &str) -> Option<HanaTable> {
        Some(HanaTable {
            name: name.to_uppercase(),
            columns: vec![HanaColumn {
                name: "A".into(),
                data_type: "INTEGER".into(),
            }],
        })
    }
}

#[no_mangle]
pub extern "C" fn probe(p: *const u8, n: usize) -> usize {
    let s = unsafe { std::slice::from_raw_parts(p, n) };
    let sql = String::from_utf8_lossy(s);
    match sqlrender_core::translate_duckdb_to_hana(&sql, "hana", Some("S"), &Catalog) {
        Ok(out) => out.sql.len(),
        Err(e) => e.to_string().len(),
    }
}
