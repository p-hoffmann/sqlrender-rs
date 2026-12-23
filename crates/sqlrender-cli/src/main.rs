//! `sqlrender`: command-line front end for sqlrender-core.

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Parser, Subcommand};
use sqlrender_core::engine::{
    views, Catalog, NType, NameScope, OutputNames, ParamStyle, RowCatalog, Translated,
};
use sqlrender_core::{
    render::render, translate_between, Engine, Mode, Options, TargetDialect, TranslateOptions,
};
use std::io::Read;
use std::process::ExitCode;
use std::str::FromStr;

#[derive(Parser)]
#[command(name = "sqlrender", version, about = "Render and translate OHDSI SQL")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Translate SQL from one engine into another (OHDSI SQL, T-SQL, by default).
    Translate {
        /// Source engine, by SqlRender name (e.g. "sql server", hana, duckdb).
        #[arg(long, default_value = "sql server")]
        from: String,
        /// Target engine, by SqlRender name (e.g. duckdb, postgresql).
        #[arg(long = "to", visible_alias = "target")]
        to: String,
        /// How the source's meaning is kept: `compatible` is SqlRender's output byte for byte
        /// (OHDSI SQL input only), `preserving` maps verified constructs, `exact` also needs
        /// `--catalog` and runs only where the results are proven identical.
        #[arg(
            long,
            default_value = "compatible",
            value_parser = PossibleValuesParser::new(["compatible", "preserving", "exact"])
                .try_map(|s| s.parse::<Mode>())
        )]
        mode: Mode,
        /// The target's catalog (`--mode exact`): a TSV file, one column per line, no header:
        /// `schema<TAB>table<TAB>column<TAB>type[<TAB>source_type]`, where `source_type` is a
        /// neutral type such as `int32`, `decimal(10,2)`, `text(30)`, `timestamp(6)`.
        #[arg(long, value_name = "FILE.tsv")]
        catalog: Option<String>,
        /// Neutral type of the next positional parameter (`$1`, `?`); repeatable, in order.
        #[arg(long = "param-type", value_name = "NTYPE", value_parser = NType::from_str)]
        param_types: Vec<NType>,
        /// The name the source gives the target's catalog in three-part names
        /// (`alias.schema.table`), for `--mode exact`.
        #[arg(long)]
        catalog_alias: Option<String>,
        /// The schema a table name without one binds to, for `--mode exact`.
        #[arg(long)]
        default_schema: Option<String>,
        /// How parameters are written in the output.
        #[arg(
            long,
            default_value = "question",
            value_parser = PossibleValuesParser::new(["question", "dollar"])
                .try_map(|s| s.parse::<ParamStyle>())
        )]
        param_style: ParamStyle,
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

/// A failure and the exit code it gets: 2 for a wrong invocation or input file, 1 for SQL that
/// cannot be translated.
struct Failure {
    code: u8,
    message: String,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure { code: 1, message }
    }
}

fn usage(message: String) -> Failure {
    Failure { code: 2, message }
}

/// What a run prints: the text for stdout, and a line for stderr.
struct Output {
    stdout: String,
    stderr: Option<String>,
}

impl From<String> for Output {
    fn from(stdout: String) -> Self {
        Output {
            stdout,
            stderr: None,
        }
    }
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

fn run(cli: Cli) -> Result<Output, Failure> {
    match cli.command {
        Command::Translate {
            from,
            to,
            mode,
            catalog,
            param_types,
            catalog_alias,
            default_schema,
            param_style,
            temp_emulation_schema,
            session_id,
            file,
        } => {
            let from = Engine::lookup(&from).map_err(|e| usage(e.to_string()))?;
            // `--target` has always listed only SqlRender's dialects (HANA is not one).
            let to = match mode {
                Mode::Compatible => TargetDialect::from_name(&to),
                _ => Engine::lookup(&to),
            }
            .map_err(|e| e.to_string())?;
            let catalog = match &catalog {
                None => None,
                Some(path) => {
                    let text = std::fs::read_to_string(path)
                        .map_err(|e| usage(format!("reading {path}: {e}")))?;
                    Some(RowCatalog::from_tsv(&text).map_err(|e| usage(e.to_string()))?)
                }
            };
            let sql = read_input(file.as_deref())?;
            let mut core = TranslateOptions::new();
            core.temp_emulation_schema = temp_emulation_schema;
            core.session_id = session_id;
            core.param_style = param_style;
            let mut opts = Options::compatible(core);
            opts.mode = mode;
            opts.params = param_types;
            opts.names = NameScope {
                catalog_alias,
                default_schema,
            };
            opts.catalog = catalog.as_ref().map(|c| c as &dyn Catalog);
            if mode_is_exact_into_hana(opts.mode, to) {
                // The proven DuckDB to HANA translation reads HANA through trex's scan and
                // names the result columns c1..cN.
                opts.view = &views::TREX_HANA_SCAN;
                opts.output = OutputNames::Positional;
            }
            let t = translate_between(&sql, from, to, &opts).map_err(|e| e.to_string())?;
            let stderr = (opts.mode == Mode::Exact).then(|| exact_summary(&t));
            Ok(Output {
                stdout: t.joined(),
                stderr,
            })
        }
        Command::Render { params, file } => {
            let sql = read_input(file.as_deref())?;
            let params: Vec<(&str, &str)> = params
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            Ok(render(&sql, &params).map_err(|e| e.to_string())?.into())
        }
    }
}

fn mode_is_exact_into_hana(mode: Mode, to: Engine) -> bool {
    mode == Mode::Exact && to == Engine::Hana
}

/// `binds=[0, 1] columns=3`: the parameters' positions and the result's width. No values exist
/// in the CLI, so none are printed.
fn exact_summary(t: &Translated) -> String {
    let binds: Vec<String> = t.binds.iter().map(usize::to_string).collect();
    let columns = t.columns.map_or("unknown".to_string(), |n| n.to_string());
    format!("binds=[{}] columns={columns}", binds.join(", "))
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(out) => {
            println!("{}", out.stdout);
            if let Some(line) = out.stderr {
                eprintln!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("sqlrender: {}", e.message);
            ExitCode::from(e.code)
        }
    }
}
