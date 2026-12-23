//! Tests of the Exact walker (`ast::exact`) against pair rules. Outside the walker's
//! directory: they name the engines, which the walker never does (`tests/structure.rs`).
//! The probes' decline messages are pinned by the probe snapshot
//! (`fixtures/duckdb_to_hana/snapshot.txt`) and the probe runner's expectations.

mod pair_rules {
    use super::super::build::{both, int, FLOAT64};
    use super::super::expr::{average, quotient, Average};
    use crate::engine::rules::{pair, Pair};
    use crate::engine::types::{views, NType, Operand, Typed};
    use crate::engine::Engine;

    fn of(from: Engine, to: Engine) -> Pair {
        pair(from, to, &views::TREX_HANA_SCAN).expect("both have semantics")
    }

    /// A HANA `TINYINT` as DuckDB sees it through the view (a `SMALLINT`).
    fn tinyint() -> Operand {
        Operand::Typed(Typed {
            src: int(16),
            dst: NType::Int {
                bits: 8,
                signed: false,
            },
            cast_dst: None,
        })
    }

    /// `/` of integers follows the engines' `int_div` facts: DuckDB → HANA by a positive
    /// literal casts as DuckDB divides (a `DOUBLE`); HANA's integer division is unverified, so
    /// HANA → DuckDB declines; DuckDB → DuckDB agrees as written.
    #[test]
    fn integer_division_follows_the_facts() {
        let i = both(int(32));
        let duckdb_hana = of(Engine::DuckDb, Engine::Hana);
        assert_eq!(quotient(&duckdb_hana, &i, &i, true), Ok(both(FLOAT64)));
        assert_eq!(
            quotient(&duckdb_hana, &tinyint(), &i, true),
            Ok(both(FLOAT64))
        );
        assert_eq!(
            quotient(&duckdb_hana, &i, &i, false),
            Err(duckdb_hana.divide_message())
        );
        let hana_duckdb = of(Engine::Hana, Engine::DuckDb);
        let declined = quotient(&hana_duckdb, &i, &i, true).expect_err("unverified");
        assert!(
            declined.contains("divide integers differently"),
            "{declined}"
        );
        let duckdb_duckdb = of(Engine::DuckDb, Engine::DuckDb);
        assert_eq!(quotient(&duckdb_duckdb, &i, &i, false), Ok(both(FLOAT64)));
        assert_eq!(
            quotient(&duckdb_duckdb, &both(FLOAT64), &i, false),
            Ok(both(FLOAT64))
        );
    }

    /// `avg` of an integer follows the engines' `avg_int` facts: DuckDB → HANA as DuckDB
    /// averages (sum over count); HANA's average is unverified, so HANA → DuckDB declines;
    /// DuckDB → DuckDB as written.
    #[test]
    fn integer_average_follows_the_facts() {
        let i = both(int(32));
        assert_eq!(
            average(&of(Engine::DuckDb, Engine::Hana), &i),
            Some(Average::SumOverCount)
        );
        assert_eq!(average(&of(Engine::Hana, Engine::DuckDb), &i), None);
        assert_eq!(
            average(&of(Engine::DuckDb, Engine::DuckDb), &i),
            Some(Average::AsWritten(both(FLOAT64)))
        );
        assert_eq!(average(&of(Engine::DuckDb, Engine::Hana), &tinyint()), None);
    }
}
