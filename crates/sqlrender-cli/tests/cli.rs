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
