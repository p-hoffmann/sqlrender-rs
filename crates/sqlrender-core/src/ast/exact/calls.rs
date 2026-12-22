//! Calls by the source's names for them. A reader may give a call as a typed node (DuckDB's
//! `upper(s)`, `Expression::Upper`) or as a plain function (HANA's `UPPER(s)`,
//! `Expression::Function`): both are found by the source's names for the function
//! (`FunctionFact::names`, [`Translator::function_id`]), and a plain call of a function the
//! walker reads as a typed node is rewritten into that node before the walk, so the rules
//! of the typed node (see "Case mapping", "Allow-list") hold for either reader.

use super::build::unary;
use super::scope::Translator;
use crate::engine::semantics::FnId;
use polyglot_sql::expressions::{Function, VarArgFunc};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::Expression;

impl Translator<'_> {
    /// The function the source calls `name` (its case rule applied), if its facts know it.
    pub(super) fn function_id(&self, name: &str) -> Option<FnId> {
        let name = self.key(name);
        self.pair
            .from
            .functions
            .iter()
            .find(|x| x.names.iter().any(|n| *n == name))
            .map(|x| x.id)
    }

    /// `e` with every plain call of a function the walker reads as a typed node rewritten into
    /// that node: `upper`, `lower`, `year`, `month`, `day` of one argument, `coalesce` of at
    /// least one. Any other call stays as it is.
    pub(super) fn typed_calls(&self, e: Expression) -> polyglot_sql::Result<Expression> {
        transform_all(e, &|node| {
            Ok(match node {
                Expression::Function(f) => self.typed_call(*f),
                other => other,
            })
        })
    }

    fn typed_call(&self, f: Function) -> Expression {
        let plain = !f.quoted
            && f.qualified_name.is_empty()
            && !f.distinct
            && !f.no_parens
            && !f.use_bracket_syntax
            && f.on_error.is_none();
        let id = if plain {
            self.function_id(&f.name)
        } else {
            None
        };
        let one = |f: Function| {
            let [this] = <[Expression; 1]>::try_from(f.args).expect("one argument checked");
            unary(this)
        };
        match (id, f.args.len()) {
            (Some(FnId::Upper), 1) => Expression::Upper(one(f)),
            (Some(FnId::Lower), 1) => Expression::Lower(one(f)),
            (Some(FnId::Year), 1) => Expression::Year(one(f)),
            (Some(FnId::Month), 1) => Expression::Month(one(f)),
            (Some(FnId::Day), 1) => Expression::Day(one(f)),
            (Some(FnId::Coalesce), n) if n >= 1 => Expression::Coalesce(Box::new(VarArgFunc {
                expressions: f.args,
                original_name: None,
                inferred_type: None,
            })),
            _ => Expression::Function(Box::new(f)),
        }
    }
}
