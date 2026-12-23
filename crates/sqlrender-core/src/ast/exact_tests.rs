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

    /// The checked constructs follow the facts: DuckDB → HANA checks on HANA (`\z`,
    /// `LIKE_REGEXPR`, a cast of `'x…'` that fails); HANA → DuckDB has no such failure on
    /// record for DuckDB, so none is checked there.
    #[test]
    fn checked_constructs_follow_the_facts() {
        let text = || {
            both(NType::Text {
                max_units: None,
                fixed: false,
            })
        };
        let duckdb_hana = of(Engine::DuckDb, Engine::Hana);
        let check = duckdb_hana.text_check().expect("HANA checks text");
        assert_eq!((check.regex, check.end), ("LIKE_REGEXPR", "\\z"));
        assert_eq!(
            duckdb_hana.checked_text_to_int(&text(), &int(32)),
            Some(check)
        );
        assert_eq!(
            duckdb_hana.checked_text_to_int(&text(), &int(64)),
            Some(check)
        );
        assert_eq!(
            duckdb_hana.checked_text_to_int(&both(int(32)), &int(32)),
            None
        );
        assert_eq!(duckdb_hana.checked_text_order(&text()), Some(check));
        assert_eq!(duckdb_hana.checked_text_order(&both(int(32))), None);
        assert_eq!(duckdb_hana.checked_lower(), Some(check));
        assert_eq!(duckdb_hana.checked_concat(), Some(5000));
        assert_eq!(duckdb_hana.checked_division(), Some(1 << 53));
        assert!(duckdb_hana.comma_groups_joins());
        assert!(duckdb_hana.caller_casts_output());
        let hana_duckdb = of(Engine::Hana, Engine::DuckDb);
        assert_eq!(hana_duckdb.text_check(), None);
        assert_eq!(hana_duckdb.checked_text_to_int(&text(), &int(32)), None);
        assert_eq!(hana_duckdb.checked_lower(), None);
        assert_eq!(hana_duckdb.checked_concat(), None);
        assert_eq!(hana_duckdb.checked_division(), None);
        assert!(!hana_duckdb.comma_groups_joins());
        let native = pair(Engine::DuckDb, Engine::Hana, &views::NATIVE).expect("semantics");
        assert!(!native.caller_casts_output());
    }
}
