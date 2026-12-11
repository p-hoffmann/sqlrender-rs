//! PostgreSQL target rules.

#[cfg(test)]
mod tests {
    use crate::ast::transforms::test_util::pg;

    #[test]
    fn datefromparts_casts_parts_to_int() {
        // `EXTRACT` returns numeric on PostgreSQL 14+; `make_date` takes only integers.
        assert_eq!(
            pg("SELECT DATEFROMPARTS(YEAR(d), MONTH(d), 1) FROM t"),
            "SELECT MAKE_DATE(CAST(EXTRACT(YEAR FROM d) AS INT), CAST(EXTRACT(MONTH FROM d) AS INT), 1) FROM t"
        );
        // Integer literals stay as written.
        assert_eq!(
            pg("SELECT DATEFROMPARTS(2019, 1, 30)"),
            "SELECT MAKE_DATE(2019, 1, 30)"
        );
        // A part already cast to INT is not cast again.
        assert_eq!(
            pg("SELECT DATEFROMPARTS(CAST(y AS INT), m, 1) FROM t"),
            "SELECT MAKE_DATE(CAST(y AS INT), CAST(m AS INT), 1) FROM t"
        );
    }
}
