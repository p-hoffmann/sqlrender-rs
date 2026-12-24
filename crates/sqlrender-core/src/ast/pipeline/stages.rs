//! What a [`Plan`](super::Plan) runs: the stages, and for each translation path the
//! transforms and steps it fills them with ([`Stages`]).

#[cfg(feature = "sqlrender")]
use crate::ast::engines::TargetSide;
#[cfg(feature = "sqlrender")]
use crate::ast::{TextTransform, Transform};

/// The stages of a translation, in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Stage {
    /// The input split into statements (the source side's `split`).
    Split,
    /// What the source's reader must not see, rewritten (OHDSI SQL's text transforms, HANA's
    /// `?` and `$$NAME$$`).
    Protect,
    /// A statement parsed by the source's reader.
    Parse,
    /// The parsed tree normalised as the source reads it (the source transforms and
    /// polyglot's own source rules).
    SourceNormalise,
    /// The semantic pass that proves the result (`Exact` mode only).
    Semantic,
    /// The tree rewritten for the target (the target transforms, polyglot's target rules, the
    /// pair's spelling).
    Target,
    /// The target's text generated.
    Generate,
    /// The parameters written and bound as the caller asked.
    Bind,
}

/// How the parse, source normalisation, target and generate stages run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnginePath {
    /// In one polyglot transpile per statement, through the OHDSI dialects' hooks, which run
    /// [`Stages::source`], [`Stages::pre_target`] and [`Stages::target`].
    #[cfg(feature = "sqlrender")]
    Hooked,
    /// In one polyglot transpile of the whole input from polyglot's `read` dialect to its
    /// `write` dialect, without hooks (a `Preserving` pair without verified mappings).
    #[cfg(feature = "sqlrender")]
    Plain {
        read: polyglot_sql::DialectType,
        write: polyglot_sql::DialectType,
    },
    /// As calls: the source's parser, the semantic pass, the pair's spelling
    /// (`polyglot_sql::dialects::normalize_pair`) and the placing generator (`params::place`).
    Direct,
}

/// How the bind stage writes the output's parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindStep {
    /// As the earlier stages wrote them.
    None,
    /// Each numbered parameter `?n` written `?`, only where every one appears once and in
    /// input order (HANA input with [`crate::ParamStyle::Question`]).
    QuestionMarks,
    /// Each written `?`, with the input parameter it binds in [`crate::engine::Translated`]'s
    /// `binds` (`Exact` mode).
    Placed,
}

/// Which transforms run in which stage, and how the engine stages run.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stages {
    /// Protect: run on the statement text before it is parsed, in order.
    #[cfg(feature = "sqlrender")]
    pub text: &'static [TextTransform],
    /// SourceNormalise: run on the parsed T-SQL AST, before polyglot's own rewrites, in order.
    #[cfg(feature = "sqlrender")]
    pub source: &'static [Transform],
    /// Target: run after polyglot's cross-dialect normalisation, before the target dialect's
    /// own transform (which can move nodes, e.g. `WITHIN GROUP` orderings into a DuckDB
    /// call's argument list), in order.
    #[cfg(feature = "sqlrender")]
    pub pre_target: &'static [Transform],
    /// Target: run after polyglot's rewrites for the target, right before generation, in
    /// order.
    #[cfg(feature = "sqlrender")]
    pub target: &'static [Transform],
    /// Generate through the OHDSI write dialect (target hook + SqlRender generator settings).
    /// `false` means polyglot's built-in write dialect, which never runs `pre_target` or
    /// `target`.
    #[cfg(feature = "sqlrender")]
    pub ohdsi_writer: bool,
    /// How the engine stages run.
    pub engine: EnginePath,
    /// How the bind stage writes the parameters.
    pub bind: BindStep,
}

#[cfg(feature = "sqlrender")]
impl Stages {
    /// No OHDSI transforms and polyglot's own write dialect: plain tsql → target.
    pub(crate) const EMPTY: Stages = Stages {
        text: &[],
        source: &[],
        pre_target: &[],
        target: &[],
        ohdsi_writer: false,
        engine: EnginePath::Hooked,
        bind: BindStep::None,
    };

    /// SqlRender's stages for a target: its [`TargetSide`]'s transforms, through its OHDSI
    /// write dialect.
    pub(crate) fn compatible(side: &'static TargetSide) -> Stages {
        Stages {
            text: side.text,
            source: side.source,
            pre_target: side.pre_target,
            target: side.target,
            ohdsi_writer: true,
            engine: EnginePath::Hooked,
            bind: BindStep::None,
        }
    }

    /// HANA input's stages: no OHDSI transform; the parameters `protect` numbered are bound
    /// before the target's own transform and the schema placeholders written back right before
    /// generation, through the target's OHDSI write dialect (SqlRender's spelling).
    pub(crate) fn hana(bind: BindStep) -> Stages {
        Stages {
            pre_target: &[crate::ast::params::bind::bind],
            target: &[crate::ast::params::bind::unprotect],
            ohdsi_writer: true,
            bind,
            ..Stages::EMPTY
        }
    }

    /// polyglot's own transpilation from `read` to `write`, without hooks.
    pub(crate) fn plain(read: polyglot_sql::DialectType, write: polyglot_sql::DialectType) -> Self {
        Stages {
            engine: EnginePath::Plain { read, write },
            ..Stages::EMPTY
        }
    }
}

impl Stages {
    /// The proven translation's stages: parse, the semantic pass, the pair's spelling, and
    /// generation with each `?` placed.
    pub(crate) fn direct() -> Stages {
        Stages {
            #[cfg(feature = "sqlrender")]
            text: &[],
            #[cfg(feature = "sqlrender")]
            source: &[],
            #[cfg(feature = "sqlrender")]
            pre_target: &[],
            #[cfg(feature = "sqlrender")]
            target: &[],
            #[cfg(feature = "sqlrender")]
            ohdsi_writer: false,
            engine: EnginePath::Direct,
            bind: BindStep::Placed,
        }
    }
}
