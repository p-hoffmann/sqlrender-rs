//! Calls by the source's names for them. A reader may give a call as a typed node (DuckDB's
//! `upper(s)`, `Expression::Upper`) or as a plain function (HANA's `UPPER(s)`,
//! `Expression::Function`): both are found by the source's names for the function
//! (`FunctionFact::names`, [`Translator::function_id`]), and a plain call of a function the
//! walker reads as a typed node is rewritten into that node before the walk, so the rules
//! of the typed node (see "Case mapping", "Allow-list") hold for either reader. A regular
//! expression match a reader gives as a predicate node named as the source writes it (HANA's
//! `s LIKE_REGEXPR pattern [FLAG f]`) is rewritten into the plain call of that name, which
//! the walker reads as DuckDB's `regexp_matches` (see "Regular expressions").

use super::build::unary;
use super::scope::Translator;
use crate::engine::semantics::FnId;
use polyglot_sql::expressions::{
    DateTimeField, ExtractFunc, Function, Literal, RegexpFunc, UnaryOp, VarArgFunc,
};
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
    /// least one; every named regular expression match as its plain call
    /// ([`Self::named_match`]); and `EXTRACT` of a date part as that part's node
    /// ([`Self::typed_extract`]). Any other call stays as it is.
    pub(super) fn typed_calls(&self, e: Expression) -> polyglot_sql::Result<Expression> {
        transform_all(e, &|node| {
            Ok(match node {
                Expression::Function(f) => self.typed_call(*f),
                Expression::RegexpLike(r) => self.named_match(*r),
                Expression::Extract(x) => self.typed_extract(*x),
                other => other,
            })
        })
    }

    /// The name of a regular expression match its reader gives as a predicate node named as
    /// the source writes it (in its options, without a start, occurrence or position), where
    /// the source's facts know that name as the match (`FnId::RegexpMatch`).
    pub(super) fn match_name(&self, r: &RegexpFunc) -> Option<String> {
        r.options
            .as_ref()
            .filter(|o| {
                o.start.is_none()
                    && o.occurrence.is_none()
                    && o.flags.is_none()
                    && o.position_after.is_none()
            })
            .map(|o| o.source_name.clone())
            .filter(|name| self.function_id(name) == Some(FnId::RegexpMatch))
    }

    /// A named regular expression match ([`Self::match_name`]) without a flag or with the
    /// flag `'i'`: as the plain call `name(s, pattern[, flag])`, under a `NOT` where it is
    /// negated. Any other stays as it is (with another flag, the walker declines it:
    /// `Scope::regexp_like`).
    fn named_match(&self, r: RegexpFunc) -> Expression {
        let flag_i = match &r.flags {
            None => true,
            Some(Expression::Literal(l)) => matches!(l.as_ref(), Literal::String(f) if f == "i"),
            Some(_) => false,
        };
        let named = self.match_name(&r).filter(|_| flag_i);
        let Some(name) = named else {
            return Expression::RegexpLike(Box::new(r));
        };
        let negated = r.options.as_ref().is_some_and(|o| o.negated);
        let mut args = vec![r.this, r.pattern];
        args.extend(r.flags);
        let call = Expression::Function(Box::new(Function::new(name, args)));
        if negated {
            Expression::Not(Box::new(UnaryOp::new(call)))
        } else {
            call
        }
    }

    /// `EXTRACT(YEAR | MONTH | DAY FROM d)` as the date part's node (`year(d)`, …), where the
    /// source writes that part so: its fact for it has no name. Any other stays as it is (a
    /// source that names the part reads `EXTRACT` as no verified function).
    fn typed_extract(&self, x: ExtractFunc) -> Expression {
        let id = match x.field {
            DateTimeField::Year => FnId::Year,
            DateTimeField::Month => FnId::Month,
            DateTimeField::Day => FnId::Day,
            _ => return Expression::Extract(Box::new(x)),
        };
        let known = self
            .pair
            .from
            .functions
            .iter()
            .any(|f| f.id == id && f.names.is_empty());
        match id {
            FnId::Year if known => Expression::Year(unary(x.this)),
            FnId::Month if known => Expression::Month(unary(x.this)),
            FnId::Day if known => Expression::Day(unary(x.this)),
            _ => Expression::Extract(Box::new(x)),
        }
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
