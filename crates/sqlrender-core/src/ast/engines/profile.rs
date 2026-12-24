//! The shape of an engine's profile.

#[cfg(feature = "sqlrender")]
use crate::ast::profile::TempStrategy;
#[cfg(feature = "sqlrender")]
use crate::ast::{TextTransform, Transform};
use crate::engine::semantics::EngineSemantics;
use crate::engine::{Engine, OutputNames};
use polyglot_sql::DialectType;

/// Everything the translator knows about one engine.
#[derive(Debug)]
pub(crate) struct EngineProfile {
    /// The engine the profile is for; engines that share it name the canonical one (TrexDB's
    /// profile says DuckDB).
    pub engine: Engine,
    /// The engine's name as people write it: `"DuckDB"`, `"SQL Server"`, `"HANA"`.
    pub display: &'static str,
    /// The polyglot dialect the engine's SQL is read and written through.
    pub base: DialectType,
    /// Whether `base` only stands in for the engine (Impala reads as Hive, Netezza as
    /// PostgreSQL, IRIS as generic SQL): polyglot's transpilation cannot claim to preserve
    /// the engine's semantics, so the pair has no polyglot `Preserving` route either way.
    pub stand_in: bool,
    /// The engine as a SqlRender target: its OHDSI write dialect and transforms. `None` for an
    /// engine that is not a SqlRender dialect (HANA).
    #[cfg(feature = "sqlrender")]
    pub target: Option<&'static TargetSide>,
    /// The engine as a source: how its SQL is read and where it translates to. `None` for an
    /// engine whose SQL is not read yet.
    pub source: Option<SourceSide>,
    /// What the engine's SQL means, for `Exact` mode. `None` for an engine whose facts no
    /// probes pin yet.
    pub semantics: Option<&'static EngineSemantics>,
}

/// Everything the translator knows about reading one engine's SQL.
#[derive(Debug)]
pub(crate) struct SourceSide {
    /// The polyglot dialect that reads the engine's SQL in `Preserving` and `Exact` mode:
    /// `"tsql"`, `"hana"`, `"duckdb"`.
    pub reader: &'static str,
    /// The dialect that reads it in `Compatible` (SqlRender) mode: `Some("ohdsi")` for SQL
    /// Server (OHDSI SQL), `None` for every other engine.
    pub compatible_reader: Option<&'static str>,
    /// How the input is split into statements.
    pub split: Split,
    /// What is protected from the reader before parsing. A source with something to protect
    /// never goes to plain polyglot (`engine::translate`).
    pub protect: Protect,
    /// The targets with a verified `Preserving` translation.
    pub preserving_to: Targets,
    /// The targets with a proven `Exact` translation (it needs the target's catalog), each
    /// with the conditions its probes prove it under. A target not listed has none.
    pub exact_to: &'static [ExactTo],
    /// The construct of the `Unsupported` error for a target the source has no route to
    /// (`None`: a generic one).
    pub no_route: Option<&'static str>,
}

/// A target of a source's proven `Exact` translation, and the topology its probes run it in:
/// `Exact` runs only under these conditions (`pipeline::run_direct`), so a new pair is data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExactTo {
    /// The target.
    pub to: Engine,
    /// The view through which the source sees the target's columns ([`crate::engine::View`]'s
    /// name).
    pub view: &'static str,
    /// How the result's columns are named.
    pub output: OutputNames,
    /// Whether polyglot's `normalize_pair` spells the pair's regular expression match (the
    /// source's call or predicate as the target's, `regexp_matches` and `LIKE_REGEXPR`): a
    /// match the walker keeps as the source writes it is only translated where it does.
    pub regex: bool,
}

impl SourceSide {
    /// The proven `Exact` translation to `to`, if any.
    pub(crate) fn exact(&self, to: Engine) -> Option<&'static ExactTo> {
        self.exact_to.iter().find(|e| e.to == to)
    }
}

/// How a source's input is split into statements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Split {
    /// SqlRender's `splitSql` (`split_sql_terminated`), with its hint comments.
    SqlRender,
    /// The input is one statement.
    Whole,
}

/// What is protected from the source's reader before parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protect {
    /// OHDSI SQL's `@parameters` and the other SqlRender text the T-SQL reader cannot parse.
    OhdsiText,
    /// HANA's `?` parameters and `$$NAME$$` schema placeholders (`params::protect`).
    HanaTokens,
    /// Nothing.
    None,
}

impl Protect {
    /// Whether this is what `params::protect` protects: `?` parameters numbered `$n` in the
    /// order they appear, and `$$NAME$$` placeholders.
    pub(crate) fn numbers_question_marks(self) -> bool {
        self == Protect::HanaTokens
    }
}

/// The targets a source translates to in one mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Targets {
    /// Every SqlRender dialect ([`Engine::all()`]).
    #[allow(dead_code)] // no source side has it yet
    AllSqlRender,
    /// These targets.
    Only(&'static [Engine]),
    /// None.
    None,
}

impl Targets {
    /// Whether `to` is one of the targets.
    pub fn contains(&self, to: Engine) -> bool {
        match self {
            Self::AllSqlRender => Engine::all().contains(&to),
            Self::Only(targets) => targets.contains(&to),
            Self::None => false,
        }
    }
}

/// Everything the OHDSI pipeline needs to know about one SqlRender target.
#[cfg(feature = "sqlrender")]
#[derive(Debug)]
pub(crate) struct TargetSide {
    /// The OHDSI write dialect's name: `"ohdsi-<name with spaces as ->"`.
    pub writer: &'static str,
    /// polyglot's built-in write dialect, for a transpile without the OHDSI hooks.
    pub plain: &'static str,
    /// How `#temp` tables are written (read by `temp_tables::rewrite`).
    pub temp: TempStrategy,
    /// Run on the statement text before parsing, in order.
    pub text: &'static [TextTransform],
    /// Run on the parsed T-SQL AST, before polyglot's own rewrites, in order.
    pub source: &'static [Transform],
    /// Run before the target dialect's own transform, in order.
    pub pre_target: &'static [Transform],
    /// Run right before generation, in order.
    pub target: &'static [Transform],
}
