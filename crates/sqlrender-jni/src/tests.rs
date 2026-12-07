//! Unit tests for the pure functions behind the JNI exports. The exports themselves (string and
//! array conversion, exceptions) are tested from Java.

use super::*;
use sqlrender_core::TargetDialect;

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn call_passes_values_and_errors_through() {
    assert_eq!(call(|| Ok::<_, String>(7)), Ok(7));
    assert_eq!(
        call(|| Err::<i32, _>("boom".to_string())),
        Err("boom".to_string())
    );
}

#[test]
fn call_turns_a_panic_into_an_error() {
    let err = call::<String>(|| panic!("test panic")).unwrap_err();
    assert!(err.contains("test panic"), "{err}");
}

#[test]
fn options_maps_none_to_unset() {
    assert_eq!(options(None, None), TranslateOptions::new());
    assert_eq!(
        options(Some("abc".into()), Some("scratch".into())),
        TranslateOptions::new()
            .with_session_id("abc")
            .with_temp_emulation_schema("scratch")
    );
}

#[test]
fn params_pairs_names_with_values() {
    let names = s(&["a", "b"]);
    let values = s(&["1", "2"]);
    assert_eq!(
        params(&names, &values).unwrap(),
        vec![("a", "1"), ("b", "2")]
    );
    assert_eq!(
        params(&names, &s(&["1"])).unwrap_err(),
        "2 parameter names but 1 values"
    );
}

#[test]
fn translate_equals_core() {
    let sql = "SELECT TOP 10 * FROM #tmp;";
    for target in ["postgresql", "oracle", "sql server"] {
        let opts = TranslateOptions::new()
            .with_session_id("abcdefgh")
            .with_temp_emulation_schema("scratch");
        let expected =
            sqlrender_core::translate(sql, TargetDialect::from_name(target).unwrap(), &opts)
                .map_err(|e| e.to_string());
        assert_eq!(
            translate(sql, target, Some("abcdefgh".into()), Some("scratch".into())),
            expected,
            "{target}"
        );
    }
}

#[test]
fn translate_without_options_uses_core_defaults() {
    let sql = "SELECT * FROM #tmp;";
    let expected = sqlrender_core::translate(
        sql,
        TargetDialect::from_name("oracle").unwrap(),
        &TranslateOptions::new(),
    )
    .map_err(|e| e.to_string());
    assert_eq!(translate(sql, "oracle", None, None), expected);
}

#[test]
fn translate_single_equals_core() {
    let sql = "SELECT TOP 10 * FROM t;";
    let expected = sqlrender_core::translate_single_statement(
        sql,
        TargetDialect::from_name("postgresql").unwrap(),
        &TranslateOptions::new(),
    )
    .map_err(|e| e.to_string());
    assert_eq!(translate_single(sql, "postgresql", None, None), expected);
}

#[test]
fn unknown_dialect_is_the_core_error_text() {
    let expected = TargetDialect::from_name("nosuchdb")
        .unwrap_err()
        .to_string();
    assert_eq!(
        translate("SELECT 1;", "nosuchdb", None, None),
        Err(expected.clone())
    );
    assert_eq!(
        translate_single("SELECT 1", "nosuchdb", None, None),
        Err(expected.clone())
    );
    assert_eq!(check("SELECT 1", "nosuchdb"), Err(expected));
}

#[test]
fn translate_error_is_the_core_error_text() {
    let sql = "SELECT ROW_NUMBER() OVER CONVERT(VARBINARY, val, 1) rn WHERE rn <= 1";
    let expected = sqlrender_core::translate(
        sql,
        TargetDialect::from_name("postgresql").unwrap(),
        &TranslateOptions::new(),
    )
    .unwrap_err()
    .to_string();
    assert_eq!(translate(sql, "postgresql", None, None), Err(expected));
}

#[test]
fn render_equals_core() {
    let sql = "SELECT * FROM @a WHERE x = @b;";
    assert_eq!(
        render(sql, &s(&["a", "b"]), &s(&["t", "1"])),
        Ok("SELECT * FROM t WHERE x = 1;".to_string())
    );
    assert_eq!(render(sql, &[], &[]), Ok(sql.to_string()));
    assert_eq!(
        render(sql, &s(&["a"]), &[]),
        Err("1 parameter names but 0 values".to_string())
    );
}

#[test]
fn render_check_warns_about_unused_names() {
    assert_eq!(
        render_check("SELECT @a;", &s(&["a", "b"])),
        Ok(vec!["Parameter 'b' not found in SQL".to_string()])
    );
    assert_eq!(render_check("SELECT @a;", &[]), Ok(vec![]));
}

#[test]
fn split_equals_core() {
    let sql = "SELECT 1; SELECT 2;";
    assert_eq!(split(sql), Ok(sqlrender_core::split_sql(sql)));
}

#[test]
fn check_equals_core() {
    let sql = "CREATE TABLE #abcdefghijabcdefghijabcdefghijabcdefghijabcdefghijabcdefghij (x INT);";
    let expected =
        sqlrender_core::translate_check(sql, TargetDialect::from_name("oracle").unwrap());
    assert!(!expected.is_empty());
    assert_eq!(check(sql, "oracle"), Ok(expected));
}

#[test]
fn session_ids() {
    assert_eq!(
        global_session_id(),
        Ok(sqlrender_core::global_session_id().to_string())
    );
    let a = generate_session_id().unwrap();
    let b = generate_session_id().unwrap();
    assert_eq!(a.len(), sqlrender_core::generate_session_id().len());
    assert_ne!(a, b);
}

#[test]
fn non_ascii_text_survives() {
    let sql = "SELECT 'Grüße 日本 😀' AS x;";
    assert_eq!(render(sql, &[], &[]), Ok(sql.to_string()));
    let out = translate(sql, "postgresql", None, None).unwrap();
    assert!(out.contains("Grüße 日本 😀"), "{out}");
}
