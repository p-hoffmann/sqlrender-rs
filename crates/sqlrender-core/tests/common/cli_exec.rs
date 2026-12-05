#![allow(dead_code)]
//! Runs a SQL script through a database's command-line client inside a Docker container, for
//! the execution tests of databases without a Rust driver (`exec_spark`, `exec_hive`,
//! `exec_iris`).
//!
//! The script goes to the client's standard input (`docker exec -i <container> <cli…>`), so
//! the client must read a whole script from there (`spark-sql -f /dev/stdin`, `beeline -f
//! /dev/stdin`) and print each result as tab-separated lines with a header line. A client that stops at the first failing
//! statement with a non-zero exit status fails the run.
//!
//! The client prints the results of every statement that returns rows, with whatever else it
//! writes to standard output. [`with_result_marker`] puts `SELECT '<marker>'` before the last
//! statement, and [`run_script`] returns only the lines after the marker's.

use std::io::Write;
use std::process::{Command, Stdio};

/// The value of the `SELECT` that [`with_result_marker`] puts before the last statement.
pub const RESULT_MARKER: &str = "ohdsi_exec_result";

/// The statements (without their `;`) as one script, each ending in `;`, with
/// `SELECT '<RESULT_MARKER>'` before the last one.
pub fn with_result_marker(statements: &[String]) -> String {
    let mut out = String::new();
    for (i, s) in statements.iter().enumerate() {
        if i + 1 == statements.len() {
            out.push_str(&format!("SELECT '{RESULT_MARKER}';\n"));
        }
        out.push_str(s);
        out.push_str(";\n");
    }
    out
}

/// Runs `sql` with `cli` in `container` and returns the lines printed after the last line that
/// is just [`RESULT_MARKER`] (all lines without one), split at tabs; blank lines are dropped.
/// An error carries the exit status and the end of the client's standard error.
pub fn run_script(container: &str, cli: &[&str], sql: &str) -> Result<Vec<Vec<String>>, String> {
    let mut child = Command::new("docker")
        .args(["exec", "-i", container])
        .args(cli)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("docker exec {container}: {e}"))?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(sql.as_bytes())
        .map_err(|e| format!("write script: {e}"))?;
    let out = child
        .wait_with_output()
        .map_err(|e| format!("docker exec {container}: {e}"))?;
    if !out.status.success() {
        // The end of standard error, or of standard output for a client that writes its
        // errors there (the IRIS terminal).
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let text = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        let lines: Vec<&str> = text.lines().collect();
        let tail = lines[lines.len().saturating_sub(40)..].join("\n");
        return Err(format!(
            "{} in {container}: {}\n{tail}",
            cli.join(" "),
            out.status
        ));
    }
    Ok(result_lines(&String::from_utf8_lossy(&out.stdout)))
}

/// The lines after the last [`RESULT_MARKER`] line (all lines without one), split at tabs.
pub fn result_lines(stdout: &str) -> Vec<Vec<String>> {
    let lines: Vec<&str> = stdout.lines().collect();
    let start = lines
        .iter()
        .rposition(|l| l.trim() == RESULT_MARKER)
        .map_or(0, |i| i + 1);
    lines[start..]
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split('\t').map(str::to_string).collect())
        .collect()
}
