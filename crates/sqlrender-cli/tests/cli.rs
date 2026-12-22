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
fn translate_hana_to_duckdb_exact() {
    let catalog = temp_file(
        "catalog.tsv",
        "CDM\tPERSON\tPERSON_ID\tINTEGER\nCDM\tPERSON\tGENDER_CONCEPT_ID\tINTEGER\tint32\n",
    );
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
        .write_stdin("SELECT \"PERSON_ID\" FROM \"CDM\".\"PERSON\" ORDER BY \"PERSON_ID\"")
        .assert()
        .success()
        .get_output()
        .clone();
    // HANA sorts NULL first ascending (pre-flight F20).
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("NULLS FIRST"), "{stdout}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("binds=[") && stderr.contains("columns="),
        "{stderr}"
    );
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
