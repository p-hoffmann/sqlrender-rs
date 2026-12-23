use assert_cmd::Command;

#[test]
fn translate_from_stdin() {
    let out = Command::cargo_bin("sqlrender")
        .unwrap()
        .args(["translate", "--target", "duckdb"])
        .write_stdin("SELECT TOP 1 a FROM t")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        String::from_utf8(out).unwrap().trim_end(),
        "SELECT a FROM t LIMIT 1"
    );
}

#[test]
fn render_from_stdin() {
    let out = Command::cargo_bin("sqlrender")
        .unwrap()
        .args(["render", "--param", "x=t", "-"])
        .write_stdin("SELECT a FROM @x")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        String::from_utf8(out).unwrap().trim_end(),
        "SELECT a FROM t"
    );
}

#[test]
fn translate_error_exits_nonzero() {
    Command::cargo_bin("sqlrender")
        .unwrap()
        .args(["translate", "--target", "postgresql"])
        .write_stdin("SELECT a FROM (")
        .assert()
        .failure();
}

#[test]
fn translate_target_flag_unchanged() {
    // The old `--target` spelling and the new `--to` give the old output.
    for flag in ["--target", "--to"] {
        let out = Command::cargo_bin("sqlrender")
            .unwrap()
            .args(["translate", flag, "postgresql"])
            .write_stdin("SELECT TOP 1 a FROM t")
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        assert_eq!(
            String::from_utf8(out).unwrap().trim_end(),
            "SELECT a FROM t LIMIT 1"
        );
    }
}

fn temp_file(name: &str, content: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sqlrender-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

#[test]
fn translate_postgresql_to_hana_exact() {
    let catalog = temp_file("catalog.tsv", "CDM\tPERSON\tPERSON_ID\tINTEGER\n");
    let out = Command::cargo_bin("sqlrender")
        .unwrap()
        .args([
            "translate",
            "--from",
            "postgresql",
            "--to",
            "hana",
            "--mode",
            "exact",
            "--default-schema",
            "CDM",
            "--catalog",
        ])
        .arg(&catalog)
        .write_stdin("select person_id from person")
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains(r#""CDM"."PERSON""#), "{stdout}");
    assert!(!stdout.contains(r#""c1""#), "{stdout}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stderr.trim_end(), "binds=[] columns=1 mode=exact");
}

/// The summary names the mode that ran and each parameter's rule, never a value.
#[test]
fn exact_summary_names_mode_and_admits() {
    let catalog = temp_file("catalog_param.tsv", "CDM\tPERSON\tPERSON_ID\tINTEGER\n");
    let out = Command::cargo_bin("sqlrender")
        .unwrap()
        .args([
            "translate",
            "--from",
            "postgresql",
            "--to",
            "hana",
            "--mode",
            "exact",
            "--default-schema",
            "CDM",
            "--param-type",
            "int64",
            "--param-type",
            "text",
            "--catalog",
        ])
        .arg(&catalog)
        .write_stdin("select person_id from person where person_id = $1")
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        stderr.trim_end(),
        "binds=[0] columns=1 mode=exact\nadmits=[$1 int64 used, $2 text unused max 5000]"
    );
    // Without a catalog, Exact runs Preserving, and says so.
    let out = Command::cargo_bin("sqlrender")
        .unwrap()
        .args([
            "translate",
            "--from",
            "hana",
            "--to",
            "duckdb",
            "--mode",
            "exact",
        ])
        .write_stdin("SELECT a FROM t")
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("mode=preserving"), "{stderr}");
}

/// DuckDB to HANA is proven through trex's scan only, which the CLI does not read through.
#[test]
fn translate_duckdb_to_hana_exact_declines() {
    let catalog = temp_file("hana_catalog.tsv", "CDM\tPERSON\tPERSON_ID\tBIGINT\n");
    let out = Command::cargo_bin("sqlrender")
        .unwrap()
        .args([
            "translate",
            "--from",
            "duckdb",
            "--to",
            "hana",
            "--mode",
            "exact",
            "--default-schema",
            "cdm",
            "--catalog",
        ])
        .arg(&catalog)
        .write_stdin("select person_id from person")
        .assert()
        .code(1)
        .get_output()
        .stderr
        .clone();
    let stderr = String::from_utf8(out).unwrap();
    assert!(stderr.contains("through the native view"), "{stderr}");
}

#[test]
fn translate_hana_to_duckdb_exact() {
    let catalog = temp_file("duckdb_catalog.tsv", "CDM\tPERSON\tPERSON_ID\tINTEGER\n");
    let out = Command::cargo_bin("sqlrender")
        .unwrap()
        .args([
            "translate",
            "--from",
            "hana",
            "--to",
            "duckdb",
            "--mode",
            "exact",
            "--default-schema",
            "CDM",
            "--catalog",
        ])
        .arg(&catalog)
        .write_stdin(r#"SELECT "PERSON_ID" FROM "CDM"."PERSON" ORDER BY "PERSON_ID""#)
        .assert()
        .code(0)
        .get_output()
        .clone();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("NULLS FIRST"), "{stdout}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stderr.trim_end(), "binds=[] columns=1 mode=exact");
}

#[test]
fn catalog_line_with_wrong_field_count_is_an_error() {
    let catalog = temp_file("bad.tsv", "CDM\tPERSON\tPERSON_ID\tINTEGER\nCDM\tPERSON\n");
    let out = Command::cargo_bin("sqlrender")
        .unwrap()
        .args([
            "translate",
            "--from",
            "hana",
            "--to",
            "duckdb",
            "--mode",
            "exact",
            "--catalog",
        ])
        .arg(&catalog)
        .write_stdin("SELECT 1")
        .assert()
        .code(2)
        .get_output()
        .stderr
        .clone();
    let stderr = String::from_utf8(out).unwrap();
    assert!(stderr.contains("line 2"), "{stderr}");
}

#[test]
fn unknown_mode_is_an_error() {
    let out = Command::cargo_bin("sqlrender")
        .unwrap()
        .args(["translate", "--to", "duckdb", "--mode", "fast"])
        .write_stdin("SELECT 1")
        .assert()
        .code(2)
        .get_output()
        .stderr
        .clone();
    let stderr = String::from_utf8(out).unwrap();
    for mode in ["compatible", "preserving", "exact"] {
        assert!(stderr.contains(mode), "{stderr}");
    }
}
