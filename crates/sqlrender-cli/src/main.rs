//! `sqlrender`: command-line front end for sqlrender-core.

use clap::{Parser, Subcommand, ValueEnum};
use sqlrender_core::engine::{
    views, Catalog, Column, NType, NameScope, OutputNames, ParamStyle, Table, Translated,
};
use sqlrender_core::{
    render::render, translate_between, Engine, Mode, Options, TargetDialect, TranslateOptions,
};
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
        #[arg(long, value_enum, default_value = "compatible")]
        mode: ModeArg,
        /// The target's catalog (`--mode exact`): a TSV file, one column per line, no header:
        /// `schema<TAB>table<TAB>column<TAB>type[<TAB>source_type]`, where `source_type` is a
        /// neutral type such as `int32`, `decimal(10,2)`, `text(30)`, `timestamp(6)`.
        #[arg(long, value_name = "FILE.tsv")]
        catalog: Option<String>,
        /// Neutral type of the next positional parameter (`$1`, `?`); repeatable, in order.
        #[arg(long = "param-type", value_name = "NTYPE", value_parser = parse_ntype)]
        param_types: Vec<NType>,
        /// The name the source gives the target's catalog in three-part names
        /// (`alias.schema.table`), for `--mode exact`.
        #[arg(long)]
        catalog_alias: Option<String>,
        /// The schema a table name without one binds to, for `--mode exact`.
        #[arg(long)]
        default_schema: Option<String>,
        /// How parameters are written in the output.
        #[arg(long, value_enum, default_value = "question")]
        param_style: StyleArg,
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

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    Compatible,
    Preserving,
    Exact,
}

#[derive(Clone, Copy, ValueEnum)]
enum StyleArg {
    Question,
    Dollar,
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

/// A neutral type name: `bool`, `int8` .. `int128`, `uint8` .. `uint128`, `decimal`,
/// `decimal(p)`, `decimal(p,s)`, `float32`, `float64`, `text`, `text(n)`, `char(n)`, `date`,
/// `time`, `timestamp`, `timestamp(n)`, `opaque(NAME)`.
fn parse_ntype(s: &str) -> Result<NType, String> {
    let t = s.trim();
    let bad = || {
        format!(
            "unknown type `{s}` (expected bool, int8..int128, uint8..uint128, decimal[(p[,s])], \
             float32, float64, text[(n)], char(n), date, time, timestamp[(n)] or opaque(NAME))"
        )
    };
    let (name, args) = match t.split_once('(') {
        Some((n, rest)) => {
            let rest = rest.strip_suffix(')').ok_or_else(bad)?;
            (n.trim(), Some(rest))
        }
        None => (t, None),
    };
    let lower = name.to_ascii_lowercase();
    let nums = |a: Option<&str>| -> Result<Vec<u32>, String> {
        match a {
            None => Ok(Vec::new()),
            Some(a) => a
                .split(',')
                .map(|n| n.trim().parse::<u32>().map_err(|_| bad()))
                .collect(),
        }
    };
    let byte = |n: u32| u8::try_from(n).map_err(|_| bad());
    Ok(match (lower.as_str(), args) {
        ("bool", None) => NType::Bool,
        ("date", None) => NType::Date,
        ("time", None) => NType::Time,
        ("float32", None) => NType::Float { bits: 32 },
        ("float64", None) => NType::Float { bits: 64 },
        ("opaque", Some(a)) if !a.trim().is_empty() => NType::Opaque(a.trim().to_string()),
        ("timestamp", a) => match nums(a)?[..] {
            [] => NType::Timestamp { frac_digits: 6 },
            [n] => NType::Timestamp {
                frac_digits: byte(n)?,
            },
            _ => return Err(bad()),
        },
        ("decimal", a) => match nums(a)?[..] {
            [] => NType::Decimal {
                precision: None,
                scale: None,
            },
            [p] => NType::Decimal {
                precision: Some(byte(p)?),
                scale: Some(0),
            },
            [p, sc] => NType::Decimal {
                precision: Some(byte(p)?),
                scale: Some(byte(sc)?),
            },
            _ => return Err(bad()),
        },
        ("text", a) => match nums(a)?[..] {
            [] => NType::Text {
                max_units: None,
                fixed: false,
            },
            [n] => NType::Text {
                max_units: Some(n),
                fixed: false,
            },
            _ => return Err(bad()),
        },
        ("char", Some(a)) => match nums(Some(a))?[..] {
            [n] => NType::Text {
                max_units: Some(n),
                fixed: true,
            },
            _ => return Err(bad()),
        },
        (n, None) => {
            let (signed, bits) = match n.strip_prefix("uint") {
                Some(b) => (false, b),
                None => (true, n.strip_prefix("int").ok_or_else(bad)?),
            };
            match bits.parse::<u8>() {
                Ok(bits @ (8 | 16 | 32 | 64 | 128)) => NType::Int { bits, signed },
                _ => return Err(bad()),
            }
        }
        _ => return Err(bad()),
    })
}

/// The rows of a catalog file; names match exactly first, then ignoring case when that finds
/// one.
struct TsvCatalog {
    /// `(schema, table, column, target type, source type)`, in file order.
    rows: Vec<(String, String, String, String, Option<NType>)>,
}

impl TsvCatalog {
    fn parse(text: &str) -> Result<Self, String> {
        let mut rows = Vec::new();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            let n = i + 1;
            if !(4..=5).contains(&f.len()) || f[..4].iter().any(|x| x.is_empty()) {
                return Err(format!(
                    "catalog line {n}: expected schema<TAB>table<TAB>column<TAB>type[<TAB>source_type], got {} field(s)",
                    f.len()
                ));
            }
            let source = match f.get(4).map(|x| x.trim()).filter(|x| !x.is_empty()) {
                Some(t) => Some(parse_ntype(t).map_err(|e| format!("catalog line {n}: {e}"))?),
                None => None,
            };
            rows.push((
                f[0].to_string(),
                f[1].to_string(),
                f[2].to_string(),
                f[3].trim().to_string(),
                source,
            ));
        }
        Ok(Self { rows })
    }

    /// The distinct values of `names`, as spelled first; the one `wanted` names.
    fn pick<'a>(names: impl Iterator<Item = &'a str>, wanted: &str) -> Option<&'a str> {
        let names: Vec<&str> = names.collect();
        names.iter().copied().find(|n| *n == wanted).or_else(|| {
            let mut hits = names
                .iter()
                .copied()
                .filter(|n| n.eq_ignore_ascii_case(wanted));
            let first = hits.next()?;
            hits.all(|h| h == first).then_some(first)
        })
    }
}

impl Catalog for TsvCatalog {
    fn schema(&self, name: &str) -> Option<String> {
        Self::pick(self.rows.iter().map(|r| r.0.as_str()), name).map(str::to_string)
    }

    fn table(&self, schema: &str, name: &str) -> Option<Table> {
        let in_schema = || self.rows.iter().filter(|r| r.0 == schema);
        let table = Self::pick(in_schema().map(|r| r.1.as_str()), name)?;
        Some(Table {
            name: table.to_string(),
            columns: in_schema()
                .filter(|r| r.1 == table)
                .map(|r| Column {
                    name: r.2.clone(),
                    target_type: r.3.clone(),
                    source_type: r.4.clone(),
                })
                .collect(),
        })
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
                ModeArg::Compatible => TargetDialect::from_name(&to),
                _ => Engine::lookup(&to),
            }
            .map_err(|e| e.to_string())?;
            let catalog = match &catalog {
                None => None,
                Some(path) => {
                    let text = std::fs::read_to_string(path)
                        .map_err(|e| usage(format!("reading {path}: {e}")))?;
                    Some(TsvCatalog::parse(&text).map_err(usage)?)
                }
            };
            let sql = read_input(file.as_deref())?;
            let mut core = TranslateOptions::new();
            core.temp_emulation_schema = temp_emulation_schema;
            core.session_id = session_id;
            core.param_style = match param_style {
                StyleArg::Question => ParamStyle::Question,
                StyleArg::Dollar => ParamStyle::Dollar,
            };
            let mut opts = Options::compatible(core);
            opts.mode = match mode {
                ModeArg::Compatible => Mode::Compatible,
                ModeArg::Preserving => Mode::Preserving,
                ModeArg::Exact => Mode::Exact,
            };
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
