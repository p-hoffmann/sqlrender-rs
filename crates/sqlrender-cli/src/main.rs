//! `sqlrender`: command-line front end for sqlrender-core.

use clap::{Parser, Subcommand};
use sqlrender_core::{render::render, translate, TargetDialect, TranslateOptions};
use std::io::Read;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "sqlrender", version, about = "Render and translate OHDSI SQL")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Translate OHDSI SQL (T-SQL) into a target dialect.
    Translate {
        /// Target dialect, by SqlRender name (e.g. duckdb, postgresql).
        #[arg(long)]
        target: String,
        /// Schema for emulated temp tables.
        #[arg(long)]
        temp_emulation_schema: Option<String>,
        /// Session ID for temp table names (8 chars, a-z first, then a-z0-9).
        #[arg(long)]
        session_id: Option<String>,
        /// Input file; `-` or absent reads stdin.
        file: Option<String>,
    },
    /// Render a parameterized SQL template.
    Render {
        /// Parameter as `name=value`; repeatable.
        #[arg(long = "param", value_name = "NAME=VALUE", value_parser = parse_param)]
        params: Vec<(String, String)>,
        /// Input file; `-` or absent reads stdin.
        file: Option<String>,
    },
}

fn parse_param(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .ok_or_else(|| format!("expected NAME=VALUE, got `{s}`"))
}

fn read_input(file: Option<&str>) -> Result<String, String> {
    match file {
        None | Some("-") => {
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| format!("reading stdin: {e}"))?;
            Ok(s)
        }
        Some(path) => std::fs::read_to_string(path).map_err(|e| format!("reading {path}: {e}")),
    }
}

fn run(cli: Cli) -> Result<String, String> {
    match cli.command {
        Command::Translate {
            target,
            temp_emulation_schema,
            session_id,
            file,
        } => {
            let target = TargetDialect::from_name(&target).map_err(|e| e.to_string())?;
            let sql = read_input(file.as_deref())?;
            let mut opts = TranslateOptions::new();
            opts.temp_emulation_schema = temp_emulation_schema;
            opts.session_id = session_id;
            translate(&sql, target, &opts).map_err(|e| e.to_string())
        }
        Command::Render { params, file } => {
            let sql = read_input(file.as_deref())?;
            let params: Vec<(&str, &str)> = params
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            render(&sql, &params).map_err(|e| e.to_string())
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("sqlrender: {e}");
            ExitCode::FAILURE
        }
    }
}
