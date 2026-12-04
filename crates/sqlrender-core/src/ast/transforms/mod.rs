//! OHDSI transforms per target. Each runs on the source T-SQL AST before polyglot's own
//! tsql → target rewrites.

use super::Transform;
use crate::dialect::TargetDialect;

pub(crate) fn for_target(target: TargetDialect) -> &'static [Transform] {
    match target {
        TargetDialect::DuckDb | TargetDialect::TrexDb | TargetDialect::PostgreSql => &[],
        _ => &[],
    }
}
