//! A pair's rules, derived from two engines' semantics ([`EngineSemantics`]) and the view the
//! source has of the target's columns ([`View`]): a construct translates when both engines
//! give it the same result, as written ([`Verdict::Agrees`]) or rewritten
//! ([`Verdict::Rewrite`]); otherwise it is declined. A fact either engine leaves unverified
//! never lets a construct through. Pair overrides ([`PairOverride`]) add what the semantics
//! cannot say.
//!
//! Operands are [`Operand`]s: a [`Typed`] value has its source type (through the view, for a
//! target column) and its target type; where the view converted the value (a target decimal
//! the source sees as a float), the target computes on its `cast_dst`.

#![allow(dead_code)] // read by the generic walker

use std::borrow::Cow;

use super::capabilities::{Rewrite, Verdict};
use super::label::class;
use super::overrides::{for_pair, Condition, OverrideConstruct, OverrideRule, PairOverride};
use super::regex;
use super::semantics::{
    AliasRule, AvgRule, CaseMap, CommaJoin, DivByZero, Edge, EngineSemantics, Escape, FnId,
    FnResult, FunctionFact, IntDivision, Overflow, RegexCi, Rounding, TextEquality, TextOrder,
    TextToInt,
};
use super::types::{NType, Operand, Typed, View};
use super::Engine;
use crate::ast::engines;

/// Two engines' semantics, the source's view of the target's columns, and the pair's
/// overrides.
#[derive(Debug, Clone)]
pub(crate) struct Pair {
    /// The source engine's semantics.
    pub from: &'static EngineSemantics,
    /// The target engine's semantics.
    pub to: &'static EngineSemantics,
    /// How the source sees the target's columns.
    pub view: &'static View,
    /// The overrides of the pair.
    pub overrides: Vec<&'static PairOverride>,
}

/// The pair `from` → `to` through `view`; `None` unless both engines have semantics.
pub(crate) fn pair(from: Engine, to: Engine, view: &'static View) -> Option<Pair> {
    let from = engines::profile(from).semantics?;
    let to = engines::profile(to).semantics?;
    Some(Pair {
        from,
        to,
        view,
        overrides: for_pair(from.engine, to.engine),
    })
}

/// How the target checks a text at run time ([`Pair::text_check`]): `s <regex> '^…<end>'`, its
/// regular expression match (`FnId::RegexpMatch`, as polyglot's `regex_match` writes it)
/// anchored at the end of the text, and the failure of [`Pair::fails_on_value`] where the
/// check does not hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextCheck {
    /// The target's escape matching at the end of the text only.
    pub end: &'static str,
}

/// An arithmetic operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArithOp {
    /// `+`.
    Add,
    /// `-`.
    Sub,
    /// `*`.
    Mul,
    /// `/`.
    Div,
}

/// A literal, as the source writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiteralKind<'a> {
    /// A string literal.
    Text(&'a str),
    /// An integer literal.
    Integer(i128),
    /// A decimal literal, its text (`-12.50`).
    Decimal(&'a str),
    /// `DATE 'yyyy-mm-dd'`.
    Date,
    /// `TIMESTAMP '…'`.
    Timestamp,
}

/// A clause that may read a select-list alias.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AliasClause {
    /// `ORDER BY`.
    OrderBy,
    /// `GROUP BY`.
    GroupBy,
    /// `HAVING`.
    Having,
}

/// The type of a decimal literal of text `text` (`12.50`: `DECIMAL(4,2)`): its digits, less
/// leading zeros, and those after the point. `None` for anything but digits, at most one
/// point and a sign.
pub(crate) fn decimal_literal(text: &str) -> Option<NType> {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if (whole.is_empty() && frac.is_empty())
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.trim_start_matches('0').len();
    let scale = u8::try_from(frac.len()).ok()?;
    let precision = u8::try_from(whole + frac.len()).ok()?.max(1).max(scale);
    Some(NType::Decimal {
        precision: Some(precision),
        scale: Some(scale),
    })
}

/// A type's family: a conversion within one keeps the kind of value (an integer widened, a
/// date as its midnight), one across them changes it.
fn family(t: &NType) -> u8 {
    match t {
        NType::Bool => 0,
        NType::Int { .. } => 1,
        NType::Decimal { .. } => 2,
        NType::Float { .. } => 3,
        NType::Text { .. } => 4,
        NType::Date | NType::Timestamp { .. } => 5,
        NType::Time => 6,
        NType::Opaque(_) => 7,
    }
}

/// `s`'s fact for `f`.
fn fact(s: &'static EngineSemantics, f: FnId) -> Option<&'static FunctionFact> {
    s.functions.iter().find(|x| x.id == f)
}

fn is_float(t: &NType) -> bool {
    matches!(t, NType::Float { .. })
}

fn is_int(t: &NType) -> bool {
    matches!(t, NType::Int { .. })
}

fn is_text(t: &NType) -> bool {
    matches!(t, NType::Text { .. })
}

fn is_temporal(t: &NType) -> bool {
    matches!(t, NType::Date | NType::Time | NType::Timestamp { .. })
}

/// How an engine's text order is named in messages.
fn order_name(o: TextOrder) -> &'static str {
    match o {
        TextOrder::CodePoint => "UTF-8",
        TextOrder::Utf16CodeUnit => "UTF-16 code units",
        TextOrder::Collation(name) => name,
        TextOrder::Unverified => "unverified",
    }
}

/// How a zero of a computation is written in messages.
fn zero_name(z: super::semantics::SignedZero) -> &'static str {
    use super::semantics::SignedZero;
    match z {
        SignedZero::Preserved => "-0.0",
        SignedZero::Normalized => "0.0",
    }
}

fn declines(message: impl Into<Cow<'static, str>>) -> Verdict {
    Verdict::Declines(message.into())
}

impl Pair {
    /// The type the target computes `t` in: its `cast_dst` where the view converted it (a
    /// target decimal the source sees as a float, cast to that float), else its own; `None`
    /// where that cast does not reproduce the view's conversion and no override accepts the
    /// difference.
    fn computed(&self, t: &Typed) -> Option<NType> {
        let Some(cast) = &t.cast_dst else {
            return Some(t.dst.clone());
        };
        let alike = match (&t.dst, cast) {
            (NType::Decimal { .. }, NType::Float { .. }) => {
                self.from.numeric.decimal_to_float == Rounding::Correct
                    && self.to.numeric.decimal_to_float == Rounding::Correct
            }
            _ => false,
        };
        let accepted = matches!(
            self.override_rule(OverrideConstruct::DecimalCastToFloat),
            Some(OverrideRule::AcceptedDifference(_))
        );
        (alike || accepted).then(|| cast.clone())
    }

    /// The rule an override gives `construct`, if any.
    pub(crate) fn override_rule(&self, construct: OverrideConstruct) -> Option<OverrideRule> {
        self.overrides
            .iter()
            .find(|o| o.construct == construct)
            .map(|o| o.rule)
    }

    /// Whether `op` has known semantics on both engines: `NULL`, or a value whose type each
    /// engine compares with itself.
    pub(crate) fn known(&self, op: &Operand) -> bool {
        match op {
            Operand::Null => true,
            Operand::Predicate => false,
            Operand::Typed(t) => self.typed_known(t),
        }
    }

    fn typed_known(&self, t: &Typed) -> bool {
        let Some(dst) = self.computed(t) else {
            return false;
        };
        (self.from.coerce)(&t.src, &t.src).is_some() && (self.to.coerce)(&dst, &dst).is_some()
    }

    /// Whether `t` is the same value on both engines (its type on one holds its type on the
    /// other exactly), rather than a value the view turned into another kind (a target date
    /// the source sees as ISO text).
    fn same_value(&self, t: &Typed, dst: &NType) -> bool {
        t.src.exactly_into(dst) || dst.exactly_into(&t.src)
    }

    /// The types `a` and `b` are compared in on the source and on the target, where both
    /// engines compare them alike; else why not.
    fn compared(&self, a: &Typed, b: &Typed) -> Result<(NType, NType), Cow<'static, str>> {
        let no = || -> Cow<'static, str> {
            format!(
                "{} comparison of {:?} and {:?} ({} and {} convert differently)",
                self.from.display,
                class(&Operand::Typed(a.clone())),
                class(&Operand::Typed(b.clone())),
                self.from.display,
                self.to.display
            )
            .into()
        };
        let (Some(da), Some(db)) = (self.computed(a), self.computed(b)) else {
            return Err(no());
        };
        let s = (self.from.coerce)(&a.src, &b.src).ok_or_else(no)?;
        let d = (self.to.coerce)(&da, &db).ok_or_else(no)?;
        match (self.same_value(a, &da), self.same_value(b, &db)) {
            (true, true) => {
                let exact = a.src.exactly_into(&s)
                    && b.src.exactly_into(&s)
                    && da.exactly_into(&d)
                    && db.exactly_into(&d);
                if !exact {
                    return Err(no());
                }
                if (is_text(&s) || is_text(&d))
                    && (self.from.text.equality != self.to.text.equality
                        || self.from.text.equality == TextEquality::Unverified)
                {
                    return Err(no());
                }
            }
            // Both seen through the view as text: alike where the text orders (and so equals)
            // as the value does, for values of one target type.
            (false, false) => {
                let alike = self.view.text_orders_as_value
                    && is_text(&a.src)
                    && is_text(&b.src)
                    && da == db
                    && self.from.text.equality != TextEquality::Unverified;
                if !alike {
                    return Err(no());
                }
            }
            _ => return Err(no()),
        }
        Ok((s, d))
    }

    /// `a = b` (and `<>`, `IN`, a join key, a `CASE` operand): whether both engines compare them
    /// alike.
    pub fn compare(&self, a: &Operand, b: &Operand) -> Verdict {
        match (a, b) {
            (Operand::Null, x) | (x, Operand::Null) => {
                if matches!(x, Operand::Null) || self.known(x) {
                    Verdict::Agrees
                } else {
                    declines(format!(
                        "{} comparison of {:?} and Null",
                        self.from.display,
                        class(x)
                    ))
                }
            }
            (Operand::Typed(x), Operand::Typed(y)) => match self.compared(x, y) {
                Ok(_) => Verdict::Agrees,
                Err(m) => Verdict::Declines(m),
            },
            _ => declines(format!(
                "{} comparison of {:?} and {:?}",
                self.from.display,
                class(a),
                class(b)
            )),
        }
    }

    /// `<`, `<=`, `>`, `>=`, `BETWEEN` of `a` and `b`, each perhaps an ASCII string literal: they
    /// [`compare`](Pair::compare) alike, and two texts order alike, or one is an ASCII literal
    /// and both engines order by code point or by UTF-16 code unit (an ASCII character sorts
    /// before every other character in both).
    pub fn inequality(
        &self,
        a: &Operand,
        a_ascii_literal: bool,
        b: &Operand,
        b_ascii_literal: bool,
    ) -> Verdict {
        let v = self.compare(a, b);
        if !v.agrees() {
            return v;
        }
        let (Operand::Typed(x), Operand::Typed(y)) = (a, b) else {
            return v;
        };
        let Ok((s, d)) = self.compared(x, y) else {
            return v;
        };
        let (Some(dx), Some(dy)) = (self.computed(x), self.computed(y)) else {
            return v;
        };
        let text = is_text(&s) && is_text(&d) && self.same_value(x, &dx) && self.same_value(y, &dy);
        if !text || self.text_orders_alike() {
            return v;
        }
        let lemma = |o: TextOrder| matches!(o, TextOrder::CodePoint | TextOrder::Utf16CodeUnit);
        if (a_ascii_literal || b_ascii_literal)
            && lemma(self.from.text.order)
            && lemma(self.to.text.order)
        {
            return v;
        }
        declines(self.text_order_message())
    }

    fn text_orders_alike(&self) -> bool {
        self.from.text.order == self.to.text.order && self.from.text.order != TextOrder::Unverified
    }

    /// The message of an inequality of two texts the engines order differently.
    pub(crate) fn text_order_message(&self) -> String {
        format!(
            "{} <, <=, >, >= or BETWEEN of two texts ({} orders {}, {} {})",
            self.from.display,
            self.from.display,
            order_name(self.from.text.order),
            self.to.display,
            order_name(self.to.text.order)
        )
    }

    /// `GROUP BY`, `DISTINCT`, `PARTITION BY` of `a`: whether both engines tell its values apart
    /// alike (it compares alike with itself).
    pub fn groups(&self, a: &Operand) -> Verdict {
        let ok = matches!(a, Operand::Typed(_)) && self.compare(a, a).agrees();
        if ok {
            Verdict::Agrees
        } else {
            declines(format!("{} GROUP BY {:?}", self.from.display, class(a)))
        }
    }

    /// `ORDER BY` of `a` (and a window's): it [`groups`](Pair::groups) alike, and a text orders
    /// alike, as written or in a collation of the target that orders as the source does
    /// ([`Rewrite::Collate`]); where the engines' `NULL` defaults differ (in either direction),
    /// [`Rewrite::NullsExplicit`]: each item's `NULL` order is the walker's
    /// [`nulls`](Pair::nulls), written where the target reads `NULLS FIRST` and `NULLS LAST`
    /// (`NullOrder::nulls_clause`), else as the target's default where it is the source's in
    /// that item's direction, and declined where it is not.
    pub fn orders(&self, a: &Operand) -> Verdict {
        let no = || declines(format!("{} ORDER BY {:?}", self.from.display, class(a)));
        if !self.groups(a).agrees() {
            return no();
        }
        let mut collate = None;
        if let Operand::Typed(t) = a {
            let Some(dst) = self.computed(t) else {
                return no();
            };
            let text = is_text(&t.src) && is_text(&dst) && self.same_value(t, &dst);
            if text && !self.text_orders_alike() {
                match self.collation_ordering_as_source() {
                    Some(name) => collate = Some(name),
                    None => return no(),
                }
            }
        }
        if let Some(name) = collate {
            Verdict::Rewrite(Rewrite::Collate(name))
        } else if self.from.nulls.same_defaults(&self.to.nulls) {
            Verdict::Agrees
        } else {
            Verdict::Rewrite(Rewrite::NullsExplicit)
        }
    }

    /// The target's collation that orders texts as the source does (its verified
    /// `TextSemantics::collations`), where the source's order is a verified one other than a
    /// named collation.
    fn collation_ordering_as_source(&self) -> Option<&'static str> {
        let order = self.from.text.order;
        if matches!(order, TextOrder::Unverified | TextOrder::Collation(_)) {
            return None;
        }
        self.to
            .text
            .collations
            .iter()
            .find(|(_, o)| *o == order)
            .map(|(name, _)| *name)
    }

    /// Where the `NULL`s of an order item (`desc`, and `written`: the source's `NULLS FIRST`
    /// (`Some(true)`) or `NULLS LAST`, if any) go on the target, as the target writes it: where
    /// the engines' defaults differ (in either direction, [`Rewrite::NullsExplicit`]) or the
    /// source wrote one, the source's order made explicit, `Some(first)`; else none (`None`, the
    /// default both share). A target without `NULLS FIRST` and `NULLS LAST` takes none where
    /// its default is the source's order; otherwise `Err` with the message declining it.
    pub fn nulls(&self, desc: bool, written: Option<bool>) -> Result<Option<bool>, String> {
        let first = written.unwrap_or(self.from.nulls.first(desc));
        if written.is_none() && self.from.nulls.same_defaults(&self.to.nulls) {
            return Ok(None);
        }
        if self.to.nulls.nulls_clause {
            Ok(Some(first))
        } else if first == self.to.nulls.first(desc) {
            Ok(None)
        } else {
            Err(format!(
                "{} ORDER BY with NULLs {} ({} has no NULLS FIRST or NULLS LAST)",
                self.from.display,
                if first { "first" } else { "last" },
                self.to.display
            ))
        }
    }

    /// `min` and `max` of `a`: it [`orders`](Pair::orders) alike as written (not through a
    /// collation: `min` and `max` take none), and neither engine's `min` or `max` refuses its
    /// type ([`Edge::NoBoolean`]).
    pub fn extremum(&self, a: &Operand) -> Verdict {
        let no = || {
            declines(format!(
                "{} min or max of {:?}",
                self.from.display,
                class(a)
            ))
        };
        if !matches!(
            self.orders(a),
            Verdict::Agrees | Verdict::Rewrite(Rewrite::NullsExplicit)
        ) {
            return no();
        }
        let boolean = match a {
            Operand::Typed(t) => t.src == NType::Bool || t.dst == NType::Bool,
            _ => false,
        };
        let refuses = |s: &EngineSemantics| {
            s.functions
                .iter()
                .filter(|f| matches!(f.id, FnId::Min | FnId::Max))
                .any(|f| f.edges.contains(&Edge::NoBoolean))
        };
        if boolean && (refuses(self.from) || refuses(self.to)) {
            return no();
        }
        Verdict::Agrees
    }

    /// Whether values of `a` that are equal are the same bits: not a float, where -0.0 equals
    /// 0.0, unless neither engine keeps -0.0.
    pub fn same_bits(&self, a: &Operand) -> bool {
        use super::semantics::SignedZero::Normalized;
        let normalized = self.from.numeric.signed_zero == Normalized
            && self.to.numeric.signed_zero == Normalized;
        match a {
            Operand::Typed(t) => {
                normalized
                    || !(is_float(&t.src)
                        || is_float(&t.dst)
                        || t.cast_dst.as_ref().is_some_and(is_float))
            }
            _ => true,
        }
    }

    /// Whether `a` computes alike in its own type: every value the source's type holds lies
    /// within the target's (not a target `TINYINT`, 0 to 255, the source sees as a
    /// `SMALLINT`).
    pub fn computes(&self, a: &Operand) -> bool {
        match a {
            Operand::Null => true,
            Operand::Predicate => false,
            Operand::Typed(t) => self.computed(t).is_some_and(|dst| t.src.range_within(&dst)),
        }
    }

    /// The operand a `CASE` or `coalesce` of `ops` gives, where both engines give one alike:
    /// `NULL` takes the other's type; operands of one type keep it; otherwise both engines
    /// convert to a type holding each exactly, within each operand's family (an integer
    /// widened, a date as its midnight, never an integer as a decimal or a float), and an
    /// operand the target converts computes alike ([`computes`](Pair::computes)).
    pub fn unify(&self, ops: &[Operand]) -> Option<Operand> {
        let mut out = Operand::Null;
        for op in ops {
            let next = match (&out, op) {
                (_, Operand::Null) => None,
                (Operand::Null, c) if self.known(c) => Some(c.clone()),
                (o, c) if o == c => None,
                (Operand::Typed(a), Operand::Typed(b)) => Some(Operand::Typed(self.unified(a, b)?)),
                _ => return None,
            };
            if let Some(next) = next {
                out = next;
            }
        }
        Some(out)
    }

    fn unified(&self, a: &Typed, b: &Typed) -> Option<Typed> {
        let (s, d) = self.compared(a, b).ok()?;
        for t in [a, b] {
            let dst = self.computed(t)?;
            if family(&t.src) != family(&s) || family(&dst) != family(&d) {
                return None;
            }
            if dst != d && !t.src.range_within(&dst) {
                return None;
            }
        }
        Some(Typed {
            src: s,
            dst: d,
            cast_dst: None,
        })
    }

    /// Whether both engines return `a` alike, after the caller's cast to the source's type: the
    /// source's type is what the view gives of the target's, or the target's value fits the
    /// source's type exactly and the view gives it whole (as itself, or a temporal as text).
    pub fn outputs(&self, a: &Operand) -> bool {
        let Operand::Typed(t) = a else {
            return false;
        };
        let seen = (self.view.source_type)(&t.dst);
        if seen == t.src {
            return true;
        }
        let whole = t.dst.exactly_into(&seen) || (is_text(&seen) && is_temporal(&t.dst));
        t.dst.exactly_into(&t.src) && whole
    }

    /// `a op b`, `b_positive_int_literal` when `b` is an integer literal of at least 1: both
    /// operands numbers that compute alike ([`computes`](Pair::computes)) and compare alike;
    /// where one engine keeps -0.0 and the other does not, no float `*` but by a positive
    /// integer literal and no `/` but of an integer by one; an integer `/` cast to `DOUBLE` on
    /// the target where the source divides integers so; an integer `+`, `-` or `*` only where
    /// an overflow gives the same ([`overflows_alike`](Pair::overflows_alike)). Integers the
    /// source divides as `DOUBLE`s are not computed in their own types: they need only be the
    /// same value on both (a HANA `TINYINT` the view widens, divided by `2`).
    pub fn arithmetic(
        &self,
        op: ArithOp,
        a: &Operand,
        b: &Operand,
        b_positive_int_literal: bool,
    ) -> Verdict {
        let (Operand::Typed(x), Operand::Typed(y)) = (a, b) else {
            return declines(format!(
                "{} arithmetic on {:?} and {:?}",
                self.from.display,
                class(a),
                class(b)
            ));
        };
        let in_double = op == ArithOp::Div
            && self.from.numeric.int_div == IntDivision::ToDouble
            && is_int(&x.src)
            && is_int(&y.src);
        if !in_double && (!self.computes(a) || !self.computes(b)) {
            return declines(format!(
                "{} computation on {:?} and {:?} (the target holds fewer values)",
                self.from.display,
                class(a),
                class(b)
            ));
        }
        let numbers = match self.compared(x, y) {
            Ok((s, d)) if (is_int(&s) || is_float(&s)) && (is_int(&d) || is_float(&d)) => {
                Some((s, d))
            }
            _ => None,
        };
        let Some((s, _)) = numbers else {
            return declines(format!(
                "{} arithmetic on {:?} and {:?}",
                self.from.display,
                class(a),
                class(b)
            ));
        };
        let zero_differs = self.from.numeric.signed_zero != self.to.numeric.signed_zero;
        match op {
            ArithOp::Add | ArithOp::Sub | ArithOp::Mul
                if is_int(&s) && self.source_unbounded_ints() =>
            {
                declines(format!(
                    "{} arithmetic on integers ({} computes them as NUMBER, {} in fixed widths)",
                    self.from.display, self.from.display, self.to.display
                ))
            }
            ArithOp::Add | ArithOp::Sub | ArithOp::Mul if is_int(&s) && !self.overflows_alike() => {
                declines(self.overflow_message())
            }
            ArithOp::Add | ArithOp::Sub => Verdict::Agrees,
            ArithOp::Mul if is_float(&s) && zero_differs && !b_positive_int_literal => {
                declines(format!(
                    "{} * of a float other than by a positive integer literal (a zero product \
                     may be -0.0 on one engine, 0.0 on the other)",
                    self.from.display
                ))
            }
            ArithOp::Mul => Verdict::Agrees,
            ArithOp::Div => {
                if zero_differs && !(is_int(&x.src) && b_positive_int_literal) {
                    return declines(format!(
                        "{} / other than of an integer by a positive integer literal (a zero \
                         quotient may be -0.0 on one engine, 0.0 on the other)",
                        self.from.display
                    ));
                }
                if !b_positive_int_literal && !self.zero_divisor_alike() {
                    return declines(self.zero_divisor_message());
                }
                if !is_int(&s) {
                    return Verdict::Agrees;
                }
                let (f, t) = (self.from.numeric.int_div, self.to.numeric.int_div);
                if f == t && f != IntDivision::Unverified {
                    Verdict::Agrees
                } else if f == IntDivision::ToDouble
                    && self.target_writes(&NType::Float { bits: 64 })
                {
                    Verdict::Rewrite(Rewrite::CastDst(NType::Float { bits: 64 }))
                } else if f == IntDivision::ToDouble {
                    // Oracle's `CAST(… AS DOUBLE)` is a `DOUBLE PRECISION`, a decimal.
                    declines(format!(
                        "{} / of integers (it divides them as {}s; {} has no such type a CAST \
                         writes)",
                        self.from.display, self.from.wording.float64, self.to.display
                    ))
                } else {
                    declines(format!(
                        "{} / of integers (the engines divide integers differently)",
                        self.from.display
                    ))
                }
            }
        }
    }

    /// Whether the source computes integers without a fixed width (`Numeric::fixed_width_ints`)
    /// and the target in fixed widths: a sum, product or negation the source returns may
    /// overflow on the target.
    fn source_unbounded_ints(&self) -> bool {
        !self.from.numeric.fixed_width_ints && self.to.numeric.fixed_width_ints
    }

    /// Whether an integer `+`, `-`, `*`, unary `-` or narrowing `CAST` whose result leaves its
    /// type gives the same on both engines (`Numeric::overflow`): the source fails (a source
    /// error, whatever the target gives, is the error policy), or both engines do the same
    /// verified thing. Where the source's overflow is unverified, or differs from the target's,
    /// the source may return a value where the target fails or returns another.
    pub(crate) fn overflows_alike(&self) -> bool {
        match (self.from.numeric.overflow, self.to.numeric.overflow) {
            (Overflow::Error, _) => true,
            (Overflow::Unverified, _) => false,
            (f, t) => f == t,
        }
    }

    /// The message of an integer computation or narrowing `CAST` that may leave its type where
    /// the engines' overflow differs or is unverified ([`overflows_alike`](Pair::overflows_alike)).
    pub(crate) fn overflow_message(&self) -> String {
        let name = |o: Overflow| match o {
            Overflow::Error => "an error",
            Overflow::Widens => "a wider integer",
            Overflow::Unverified => "unverified",
        };
        let (f, t) = (self.from.display, self.to.display);
        format!(
            "{f} integer arithmetic or narrowing CAST (an integer past its type is {} on {f}, {} \
             on {t})",
            name(self.from.numeric.overflow),
            name(self.to.numeric.overflow)
        )
    }

    /// Whether `v` declines for the overflow alone ([`overflow_message`](Pair::overflow_message)).
    pub(crate) fn declines_for_overflow(&self, v: &Verdict) -> bool {
        matches!(v, Verdict::Declines(m) if *m == self.overflow_message())
    }

    /// A `CAST` to the common type `to` (`SMALLINT`, `INTEGER`, `BIGINT`, `DOUBLE PRECISION`):
    /// where the source spells that type as another it knows (Oracle's `INTEGER` and `SMALLINT`
    /// are `NUMBER(38)`, its `DOUBLE PRECISION` a decimal float), its cast gives that type,
    /// which the target's does not; else `Ok`.
    pub(crate) fn common_cast(&self, to: &NType) -> Result<(), String> {
        let name = match to {
            NType::Int {
                bits: 16,
                signed: true,
            } => "SMALLINT",
            NType::Int {
                bits: 32,
                signed: true,
            } => "INTEGER",
            NType::Int {
                bits: 64,
                signed: true,
            } => "BIGINT",
            NType::Float { bits: 64 } => "DOUBLE PRECISION",
            _ => return Ok(()),
        };
        match (self.from.column_type)(name) {
            NType::Opaque(_) => Ok(()),
            own if own == *to => Ok(()),
            own => Err(format!(
                "{} CAST to {name} (a {:?} on {}, a {:?} on {})",
                self.from.display, own, self.from.display, to, self.to.display
            )),
        }
    }

    /// Whether a `CAST` on the target can name a type that is `t` there (one of its
    /// `EngineSemantics::types`).
    fn target_writes(&self, t: &NType) -> bool {
        self.to.types.iter().any(|n| (self.to.column_type)(n) == *t)
    }

    /// Unary `-` of `a` (`literal` when it is a numeric literal): a number that computes alike,
    /// not a float (but a literal) where one engine keeps -0.0 and the other does not, not an
    /// integer (but a literal) where an overflow may differ
    /// ([`overflows_alike`](Pair::overflows_alike)).
    pub fn negate(&self, a: &Operand, literal: bool) -> Verdict {
        let no = || declines(format!("{} unary - of {:?}", self.from.display, class(a)));
        let Operand::Typed(t) = a else {
            return no();
        };
        let Some(dst) = self.computed(t) else {
            return no();
        };
        if !self.computes(a) {
            return no();
        }
        let zero_differs = self.from.numeric.signed_zero != self.to.numeric.signed_zero;
        match (&t.src, &dst) {
            (NType::Int { .. }, NType::Int { .. }) if self.source_unbounded_ints() => no(),
            // A literal's negation is within its type.
            (NType::Int { .. }, NType::Int { .. }) if !literal && !self.overflows_alike() => {
                declines(self.overflow_message())
            }
            (NType::Int { .. }, NType::Int { .. }) => Verdict::Agrees,
            (NType::Decimal { .. }, NType::Decimal { .. }) if literal => Verdict::Agrees,
            (NType::Float { .. }, NType::Float { .. }) if literal || !zero_differs => {
                Verdict::Agrees
            }
            (NType::Float { .. }, NType::Float { .. }) => declines(format!(
                "{} unary - of a float ({} and {} negate 0.0 differently)",
                self.from.display, self.from.display, self.to.display
            )),
            _ => no(),
        }
    }

    /// `CAST(a AS to)`, `to` the source's type, for an operand of known types on both engines,
    /// where the target has a type equal to `to` (one of its `EngineSemantics::types`):
    ///
    /// - to a signed integer of at least 16 bits, from an integer that is the same value on
    ///   both, a narrower one only where a value beyond `to` fails on the source (the error
    ///   policy: [`overflows_alike`](Pair::overflows_alike)); not to an unsigned or 8-bit one,
    ///   whose failures on the two engines are unverified (`overflow`); from a
    ///   float only where both engines convert floats to integers alike (verified);
    /// - to a 64-bit float, from an integer or a float (each engine rounds to the nearest
    ///   `DOUBLE`), or from a decimal where both engines round it correctly; never to a 32-bit
    ///   float (no conversion to one is verified);
    /// - to text, from text (no cast is written), or from an integer or a date that is the
    ///   same value on both (the target casts it to its `params.text_cast`);
    /// - to a date, from a date or a timestamp that is the same value on both, or from a target
    ///   date or timestamp the view gives as text ordered as the value.
    ///
    /// Not `NULL`, a predicate or anything else.
    pub fn cast(&self, a: &Operand, to: &NType) -> Verdict {
        use super::semantics::FloatToInt;
        let no = || {
            declines(format!(
                "{} CAST of {:?} to {:?} (conversions differ)",
                self.from.display,
                class(a),
                to
            ))
        };
        let Operand::Typed(t) = a else {
            return no();
        };
        let Some(dst) = self.computed(t) else {
            return no();
        };
        let target_has = self
            .to
            .types
            .iter()
            .any(|n| (self.to.column_type)(n) == *to);
        if !target_has || !self.typed_known(t) {
            return no();
        }
        let same = self.same_value(t, &dst);
        let viewed_temporal = !same
            && is_text(&t.src)
            && matches!(dst, NType::Date | NType::Timestamp { .. })
            && self.view.text_orders_as_value;
        match to {
            NType::Int { bits, signed: true } if *bits >= 16 && same => match (&t.src, &dst) {
                // A value beyond `to` fails on the source only where its integers are of fixed
                // widths (`Numeric::fixed_width_ints`) and its overflow is an error
                // (`overflows_alike`).
                (NType::Int { .. }, NType::Int { .. }) if self.source_unbounded_ints() => no(),
                (NType::Int { .. }, NType::Int { .. })
                    if !t.src.range_within(to) && !self.overflows_alike() =>
                {
                    declines(self.overflow_message())
                }
                (NType::Int { .. }, NType::Int { .. }) => Verdict::Agrees,
                (NType::Float { .. }, NType::Float { .. })
                    if self.from.numeric.float_to_int == self.to.numeric.float_to_int
                        && self.from.numeric.float_to_int != FloatToInt::Unverified =>
                {
                    Verdict::Agrees
                }
                _ => no(),
            },
            NType::Float { bits: 64 } if same => match (&t.src, &dst) {
                (
                    NType::Int { .. } | NType::Float { .. },
                    NType::Int { .. } | NType::Float { .. },
                ) => Verdict::Agrees,
                (NType::Decimal { .. }, NType::Decimal { .. })
                    if self.from.numeric.decimal_to_float == Rounding::Correct
                        && self.to.numeric.decimal_to_float == Rounding::Correct =>
                {
                    Verdict::Agrees
                }
                _ => no(),
            },
            NType::Text { fixed: false, .. } if is_text(&t.src) => Verdict::Agrees,
            NType::Text { fixed: false, .. }
                if same
                    && matches!(
                        (&t.src, &dst),
                        (NType::Int { .. }, NType::Int { .. }) | (NType::Date, NType::Date)
                    ) =>
            {
                Verdict::Rewrite(Rewrite::CastDst(self.to.params.text_cast.clone()))
            }
            NType::Date if viewed_temporal => Verdict::Agrees,
            NType::Date if same => match (&t.src, &dst) {
                (NType::Date | NType::Timestamp { .. }, NType::Date | NType::Timestamp { .. }) => {
                    Verdict::Agrees
                }
                _ => no(),
            },
            _ => no(),
        }
    }

    /// A call of `f` on `args` (`units`: its unit argument, lower case): an override decides
    /// first; then both engines have a fact for `f`, neither leaves it unverified, their edges
    /// agree, `units` are among both engines' units, the arguments are of the kinds the facts
    /// take, and what the engines' numeric and temporal facts say about `f` holds; a date part
    /// (`year`, `month`, `day`) an integer on both, or one the source gives as an integer and
    /// the target as a decimal, cast to the source's ([`Rewrite::CastResult`]).
    pub fn function(&self, f: FnId, args: &[Operand], units: Option<&str>) -> Verdict {
        match self.override_rule(OverrideConstruct::Function(f)) {
            Some(OverrideRule::Decline(m)) => return declines(m),
            // As a value: the walker admits the condition's form only.
            Some(OverrideRule::AllowOnly(c)) => return declines(c.declines()),
            _ => {}
        }
        let no = |why: &str| {
            let classes: Vec<_> = args.iter().map(class).collect();
            declines(format!(
                "{} function {:?} of {:?} ({why})",
                self.from.display, f, classes
            ))
        };
        let (Some(sf), Some(tf)) = (fact(self.from, f), fact(self.to, f)) else {
            return no("no verified mapping");
        };
        if f == FnId::Avg {
            if let Some(v) = self.avg_rewrite(sf, args) {
                return v;
            }
        }
        if sf.edges.contains(&Edge::Unverified) || tf.edges.contains(&Edge::Unverified) {
            return no("unverified");
        }
        for e in [
            Edge::NullPropagates,
            Edge::SpacesOnly,
            Edge::CountsBoundaries,
        ] {
            if sf.edges.contains(&e) != tf.edges.contains(&e) {
                return no("the engines differ at its edges");
            }
        }
        let units_of = |x: &FunctionFact| {
            x.edges.iter().find_map(|e| match e {
                Edge::Units(u) => Some(*u),
                _ => None,
            })
        };
        match (units_of(sf), units_of(tf), units) {
            (None, None, None) => {}
            (Some(a), Some(b), Some(u)) => {
                let u = u.to_ascii_lowercase();
                if !a.contains(&u.as_str()) || !b.contains(&u.as_str()) {
                    return no("unit without a verified meaning");
                }
            }
            _ => return no("unit without a verified meaning"),
        }
        if !self.arguments_fit(sf, args) {
            return no("arguments of other kinds");
        }
        let numeric = (&self.from.numeric, &self.to.numeric);
        match f {
            FnId::Upper | FnId::Lower
                if self.from.text.case_map != self.to.text.case_map
                    || self.from.text.case_map == CaseMap::Unverified =>
            {
                no("the engines map case differently")
            }
            FnId::Sum => {
                // Each engine's sum of the argument's integers, by their width on it.
                let sum = |n: &super::semantics::Numeric, t: &NType| match t {
                    NType::Int { bits, .. } if *bits > 32 => n.sum_bigint.clone(),
                    _ => n.sum_int.clone(),
                };
                let (s, t) = match args {
                    [Operand::Typed(a)] => (sum(numeric.0, &a.src), sum(numeric.1, &a.dst)),
                    _ => (numeric.0.sum_int.clone(), numeric.1.sum_int.clone()),
                };
                // Cast to the narrower of the two sums; neither within the other: declined.
                if s == t {
                    Verdict::Agrees
                } else if t.range_within(&s) {
                    Verdict::Rewrite(Rewrite::CastResult(t))
                } else if s.range_within(&t) {
                    Verdict::Rewrite(Rewrite::CastResult(s))
                } else {
                    no("the engines sum integers in unrelated types")
                }
            }
            FnId::Avg
                if numeric.0.avg_int != numeric.1.avg_int
                    || numeric.0.avg_int == AvgRule::Unverified =>
            {
                no("averaged differently")
            }
            FnId::Min | FnId::Max => match args {
                [a] => self.extremum(a),
                _ => no("one argument"),
            },
            FnId::CountDistinct => match args {
                [a] => self.groups(a),
                _ => no("one argument"),
            },
            FnId::Coalesce => match self.unify(args) {
                Some(_) => Verdict::Agrees,
                None => no("results of different types"),
            },
            FnId::CurrentDate
                if self.from.temporal.current_zone != self.to.temporal.current_zone =>
            {
                no("the engines take the date in different time zones")
            }
            FnId::Year | FnId::Month | FnId::Day => match (&sf.result, &tf.result) {
                (FnResult::Type(NType::Int { .. }), FnResult::Type(NType::Int { .. })) => {
                    Verdict::Agrees
                }
                // The same integral value as a decimal on the target: cast to the source's
                // integer.
                (FnResult::Type(s @ NType::Int { .. }), FnResult::Type(NType::Decimal { .. })) => {
                    Verdict::Rewrite(Rewrite::CastResult(s.clone()))
                }
                _ => no("results of different types"),
            },
            _ => Verdict::Agrees,
        }
    }

    /// The result of `f` (`count`, a date part) on each engine, by their facts, where the
    /// target's integer holds fewer values than the source's and the target computes integers
    /// in their own type, failing past it (`narrow_arith_fails_bits` above 0: SQL Server's
    /// `COUNT` and `YEAR` are `INT` where DuckDB's are `BIGINT`, and `count(*) * 1000` fails
    /// there): a computation on it then declines ([`computes`](Pair::computes)). `None`
    /// otherwise: the caller keeps its own type (HANA's `INTEGER` date parts are not known to
    /// fail, `narrow_arith_fails_bits` 0).
    pub fn narrower_result(&self, f: FnId) -> Option<Typed> {
        let (Some(sf), Some(tf)) = (fact(self.from, f), fact(self.to, f)) else {
            return None;
        };
        match (&sf.result, &tf.result) {
            // An integral decimal on the source (Oracle's `COUNT` is a `NUMBER`) and an integer
            // on the target: the same value where it fits the target's integer (a count does),
            // held as that many digits on the source, so the target computes it in fewer
            // values ([`computes`](Pair::computes) is false) and a computation on it declines.
            (
                FnResult::Type(NType::Decimal { scale: Some(0), .. }),
                FnResult::Type(t @ NType::Int { bits, signed }),
            ) => Some(Typed {
                src: NType::Decimal {
                    precision: Some(match (bits, signed) {
                        (8, _) => 3,
                        (16, _) => 5,
                        (32, _) => 10,
                        (_, true) => 19,
                        (_, false) => 20,
                    }),
                    scale: Some(0),
                },
                dst: t.clone(),
                cast_dst: None,
            }),
            (FnResult::Type(s @ NType::Int { .. }), FnResult::Type(t @ NType::Int { .. }))
                if !s.range_within(t) && self.to.numeric.narrow_arith_fails_bits > 0 =>
            {
                Some(Typed {
                    src: s.clone(),
                    dst: t.clone(),
                    cast_dst: None,
                })
            }
            _ => None,
        }
    }

    /// `avg` of `args` where the engines average integers differently and the source divides
    /// the sum by the count, each a `DOUBLE` ([`AvgRule::DoubleOfSumOverCount`]): written so
    /// on the target, from its `sum` and `count` (verified), for one integer of at most the
    /// source's bits that computes alike; declined for another integer; `None` where the rule
    /// does not apply.
    fn avg_rewrite(&self, source: &FunctionFact, args: &[Operand]) -> Option<Verdict> {
        let (a, b) = (self.from.numeric.avg_int, self.to.numeric.avg_int);
        let AvgRule::DoubleOfSumOverCount { max_bits } = a else {
            return None;
        };
        if a == b {
            return None;
        }
        let verified = |id| fact(self.to, id).is_some_and(|x| !x.edges.contains(&Edge::Unverified));
        let narrow = self.arguments_fit(source, args)
            && args.iter().all(|a| match a {
                Operand::Typed(t) => matches!(t.src, NType::Int { bits, .. } if bits <= max_bits),
                _ => false,
            });
        Some(if narrow && verified(FnId::Sum) && verified(FnId::Count) {
            Verdict::Rewrite(Rewrite::SumOverCount)
        } else {
            declines(format!(
                "{} avg of {:?} (averaged otherwise)",
                self.from.display,
                args.iter().map(class).collect::<Vec<_>>()
            ))
        })
    }

    /// Whether `args` are of the kinds `fact` takes, each computing alike where it is computed
    /// (`sum`, `avg` of integers).
    fn arguments_fit(&self, fact: &FunctionFact, args: &[Operand]) -> bool {
        use super::semantics::ArgKind;
        let operands: Vec<ArgKind> = fact
            .args
            .iter()
            .copied()
            .filter(|k| !matches!(k, ArgKind::Unit | ArgKind::Pattern | ArgKind::Options))
            .collect();
        if fact.id == FnId::Count && args.is_empty() {
            return true;
        }
        let variadic = operands.len() == 1 && fact.id == FnId::Coalesce;
        if !variadic && operands.len() != args.len() {
            return false;
        }
        args.iter().enumerate().all(|(i, a)| {
            let kind = operands[if variadic { 0 } else { i }];
            match kind {
                ArgKind::Any => match fact.id {
                    // `count` of any value, not of a predicate; `coalesce` as `unify` says.
                    FnId::Count => !matches!(a, Operand::Predicate),
                    FnId::Coalesce => true,
                    _ => self.known(a),
                },
                ArgKind::Integer => {
                    self.computes(a) && self.typed_arg(a, |s, d| is_int(s) && is_int(d))
                }
                ArgKind::Text => self.typed_arg(a, |s, d| is_text(s) && is_text(d)),
                ArgKind::Date => self.typed_arg(a, |s, d| *s == NType::Date && *d == NType::Date),
                ArgKind::Unit | ArgKind::Pattern | ArgKind::Options => true,
            }
        })
    }

    /// Whether `a` is `NULL`, or the same value of known types on both engines whose source and
    /// target types `ok` takes.
    fn typed_arg(&self, a: &Operand, ok: fn(&NType, &NType) -> bool) -> bool {
        match a {
            Operand::Null => true,
            Operand::Predicate => false,
            Operand::Typed(t) => self.computed(t).is_some_and(|dst| {
                ok(&t.src, &dst) && self.same_value(t, &dst) && self.typed_known(t)
            }),
        }
    }

    /// A literal: within what both engines read as written (the intersection of their
    /// [`Literals`](super::semantics::Literals)).
    pub fn literal(&self, l: &LiteralKind) -> Verdict {
        let (a, b) = (&self.from.literals, &self.to.literals);
        let ok = match l {
            LiteralKind::Text(s) => s.is_ascii() || !(a.string_ascii_only || b.string_ascii_only),
            LiteralKind::Integer(n) => {
                let bits = u32::from(a.max_int_bits.min(b.max_int_bits)).clamp(1, 128);
                let max = if bits >= 128 {
                    i128::MAX
                } else {
                    (1i128 << (bits - 1)) - 1
                };
                *n >= -max - 1 && *n <= max
            }
            LiteralKind::Decimal(text) => {
                let digits = text.bytes().filter(u8::is_ascii_digit).count();
                decimal_literal(text).is_some()
                    && digits <= usize::from(a.max_decimal_digits.min(b.max_decimal_digits))
            }
            LiteralKind::Date => a.date && b.date,
            LiteralKind::Timestamp => a.timestamp && b.timestamp,
        };
        if ok {
            Verdict::Agrees
        } else {
            declines(format!(
                "{} literal outside what {} and {} both read as written",
                self.from.display, self.from.display, self.to.display
            ))
        }
    }

    /// A `CAST` to `DATE`: both engines' `DATE` is a date (`column_type("DATE")`); else why
    /// not. Oracle's holds a time of day: as the target, `CAST('yyyy-mm-dd' AS DATE)` reads the
    /// text by the session's date format (and gives a timestamp); as the source, its
    /// `CAST(x AS DATE)` keeps the time a date drops.
    pub(crate) fn date_cast(&self) -> Result<(), String> {
        for s in [self.from, self.to] {
            let what = match (s.column_type)("DATE") {
                NType::Date => continue,
                NType::Timestamp { .. } => "holds a time of day",
                _ => "is not a date",
            };
            return Err(format!(
                "{} CAST to DATE ({}'s DATE {what})",
                self.from.display, s.display
            ));
        }
        Ok(())
    }

    /// A column a `*` or `t.*` returns, as a bare column of the select list is: under the
    /// native view, one the target returns as the source's value ([`outputs`](Pair::outputs):
    /// Oracle's `DATE` is no DuckDB `DATE`, nor a DuckDB `DECIMAL(10,2)` PostgreSQL's
    /// `NUMERIC`), else why not. Under another view (trex's, whose caller casts each output
    /// column to the source's type), of one kind of type on both engines: a boolean, a number,
    /// a text or a date and time, a text the view shows for a target date or time too.
    pub(crate) fn star_column(&self, op: &Operand) -> Result<(), String> {
        if self.view.name == super::types::views::NATIVE.name {
            if self.outputs(op) {
                return Ok(());
            }
            return Err(format!(
                "{} select-list item of {:?}",
                self.from.display,
                class(op)
            ));
        }
        let Operand::Typed(t) = op else {
            return Ok(());
        };
        let family = |n: &NType| match n {
            NType::Bool => Some(0),
            NType::Int { .. } | NType::Decimal { .. } | NType::Float { .. } => Some(1),
            NType::Text { .. } => Some(2),
            NType::Date | NType::Time | NType::Timestamp { .. } => Some(3),
            NType::Opaque(_) => None,
        };
        let (Some(s), Some(d)) = (family(&t.src), family(&t.dst)) else {
            return Ok(());
        };
        if s == d || (is_text(&t.src) && is_temporal(&t.dst)) {
            return Ok(());
        }
        Err(format!(
            "{} * column of {:?} that is {:?} on {}",
            self.from.display, t.src, t.dst, self.to.display
        ))
    }

    /// A text value (a column, a parameter, `''`): where one engine reads the empty text as
    /// `NULL` and the other keeps it (`TextSemantics::empty_is_null`), a text that is `''` on
    /// one engine is `NULL` on the other, so no text value translates; else `Ok`.
    pub(crate) fn empty_text(&self, op: &Operand) -> Result<(), String> {
        let text = matches!(op, Operand::Typed(t)
            if is_text(&t.src) || is_text(&t.dst) || t.cast_dst.as_ref().is_some_and(is_text));
        let (f, t) = (self.from.text.empty_is_null, self.to.text.empty_is_null);
        if !text || f == t {
            return Ok(());
        }
        let (null, kept) = if f {
            (self.from.display, self.to.display)
        } else {
            (self.to.display, self.from.display)
        };
        Err(format!(
            "{} text value ({null} reads '' as NULL, {kept} keeps it)",
            self.from.display
        ))
    }

    /// A source's `CAST` to a common text type, of `length` (`VARCHAR(n)`) or none (`VARCHAR`,
    /// `TEXT`): read as unbounded text only where the source's cast gives the whole text
    /// (`TextSemantics::cast`); else why not (SQL Server's `VARCHAR` is `VARCHAR(30)`).
    pub fn source_text_cast(&self, length: Option<u32>) -> Result<(), String> {
        use super::semantics::TextCast;
        let whole = match self.from.text.cast {
            TextCast::Whole => true,
            TextCast::WholeWithoutLength => length.is_none(),
            TextCast::Bounded | TextCast::Unverified => false,
        };
        if whole {
            return Ok(());
        }
        let what = match length {
            Some(n) => format!("VARCHAR({n})"),
            None => "text without a length".to_string(),
        };
        Err(format!(
            "{} CAST to {what} ({} may cut or convert the text)",
            self.from.display, self.from.display
        ))
    }

    /// A `LIKE` pattern (a literal, no `ESCAPE`): both engines compare text alike (the same
    /// verified `TextEquality`: SQL Server's case-insensitive `LIKE 'a%'` also matches `'A…'`);
    /// no `_` where the engines' `_` matches different units, no `\` where either engine's
    /// default escape is unverified or they differ.
    pub fn like(&self, pattern: &str) -> Verdict {
        let (f, t) = (self.from.text.equality, self.to.text.equality);
        if f != t || f == TextEquality::Unverified {
            return declines(format!(
                "{} LIKE of text ({} and {} compare text differently)",
                self.from.display, self.from.display, self.to.display
            ));
        }
        let (a, b) = (&self.from.text.like, &self.to.text.like);
        let underscore = !pattern.contains('_') || a.underscore == b.underscore;
        let backslash = !pattern.contains('\\')
            || (a.default_escape == b.default_escape && a.default_escape != Escape::Unverified);
        if underscore && backslash {
            Verdict::Agrees
        } else {
            declines(format!(
                "{} LIKE pattern other than a literal without _ or \\",
                self.from.display
            ))
        }
    }

    /// A regular expression match of `pattern` (a literal), case-insensitive or not: in the
    /// subset both flavours read alike (`engine::regex::portable`), and with case-insensitivity
    /// only where both engines' folds are verified and the same.
    pub fn regex(&self, pattern: &str, case_insensitive: bool) -> Verdict {
        let (a, b) = (&self.from.regex, &self.to.regex);
        let folds = !case_insensitive
            || (a.ci == RegexCi::Verified
                && b.ci == RegexCi::Verified
                && a.ci_extra_folds == b.ci_extra_folds);
        if folds && regex::portable(pattern, a, b) {
            Verdict::Agrees
        } else {
            declines(format!(
                "{} regular expression other than a literal of the portable subset",
                self.from.display
            ))
        }
    }

    /// How the walker reads a bare name in `clause` that is a select-list alias, or
    /// [`AliasRule::Unverified`] to decline it. The source's reading where it is verified: a
    /// name it reads as the alias is written as the item's expression, so the target never
    /// reads it as a name (`AliasFirst`); a name it reads as a column is written as that
    /// column, which the target reads alike only when it puts columns first or reads no
    /// aliases (`ColumnFirst`, `NotAllowed`), else unverified. Whether the name may be written
    /// bare: [`writes_bare_alias`](Pair::writes_bare_alias).
    pub fn alias(&self, clause: AliasClause) -> AliasRule {
        let (s, t) = self.alias_rules(clause);
        match s {
            AliasRule::Unverified => AliasRule::Unverified,
            AliasRule::AliasFirst => AliasRule::AliasFirst,
            AliasRule::ColumnFirst | AliasRule::NotAllowed => {
                if matches!(t, AliasRule::ColumnFirst | AliasRule::NotAllowed) {
                    s
                } else {
                    AliasRule::Unverified
                }
            }
        }
    }

    /// Whether a bare alias in `clause` may be written as it is: both engines read it by the
    /// same verified rule.
    pub fn writes_bare_alias(&self, clause: AliasClause) -> bool {
        let (s, t) = self.alias_rules(clause);
        s == t && matches!(s, AliasRule::AliasFirst | AliasRule::ColumnFirst)
    }

    fn alias_rules(&self, clause: AliasClause) -> (AliasRule, AliasRule) {
        let rule = |s: &EngineSemantics| match clause {
            AliasClause::OrderBy => s.queries.order_by_alias,
            AliasClause::GroupBy => s.queries.group_by_alias,
            AliasClause::Having => s.queries.having_alias,
        };
        (rule(self.from), rule(self.to))
    }

    /// Whether the source keeps a `WITH` query's or derived table's order (through projection
    /// and `WHERE`) that the target does not, so the walker writes it again where it holds
    /// ([`Rewrite::Hoist`]).
    pub fn keeps_inner_order(&self) -> bool {
        self.from.queries.keeps_inner_order && !self.to.queries.keeps_inner_order
    }

    /// A window aggregate written without a frame clause (the walker writes none: the default
    /// frame, or the whole partition without an `ORDER BY`): both engines frame it alike, the
    /// same verified `QueryRules::default_frame`; else why not (SQL Server's is unverified).
    pub fn default_frame(&self) -> Result<(), String> {
        use super::semantics::Frame;
        let (f, t) = (
            self.from.queries.default_frame,
            self.to.queries.default_frame,
        );
        let why = if f == Frame::Unverified {
            format!("unverified on {}", self.from.display)
        } else if t == Frame::Unverified {
            format!("unverified on {}", self.to.display)
        } else if f != t {
            "the engines' default frames differ".to_string()
        } else {
            return Ok(());
        };
        Err(format!(
            "{} window aggregate with the default frame ({why})",
            self.from.display
        ))
    }

    /// Whether the target fails at run time on a value the translation builds (a cast of
    /// `'x…'` to an integer, [`Checks::invalid_number_fails`]) and the caller then runs the
    /// statement on the source ([`falls_back`](Pair::falls_back)): the failure every checked
    /// construct writes where its check does not hold, so that the statement runs on the
    /// source (the error policy). Without the fallback a checked construct's failure is the
    /// caller's error, not the source's result: it declines.
    ///
    /// [`Checks::invalid_number_fails`]: super::semantics::Checks::invalid_number_fails
    pub(crate) fn fails_on_value(&self) -> bool {
        self.to.checks.invalid_number_fails && self.falls_back()
    }

    /// Whether the caller runs the statement on the source where the target fails: trex's
    /// topology, whose scan falls back to DuckDB on a HANA error. It is the view whose output
    /// the caller casts ([`View::source_casts_output`], trex's HANA scan); a caller reading
    /// natively (the engine API's bindings) has no fallback for a run-time error.
    pub(crate) fn falls_back(&self) -> bool {
        self.view.source_casts_output
    }

    /// How the target checks a text against a regular expression of ASCII, where it fails on
    /// a value ([`fails_on_value`](Pair::fails_on_value)), matches regular expressions and has
    /// an end-of-text escape.
    pub(crate) fn text_check(&self) -> Option<TextCheck> {
        if !self.fails_on_value() {
            return None;
        }
        if fact(self.to, FnId::RegexpMatch)?.names.is_empty() {
            return None;
        }
        let end = self.to.regex.end_of_text?;
        Some(TextCheck { end })
    }

    /// Whether both engines order printable ASCII by code point (ordering by code point or by
    /// UTF-16 code unit, both do).
    fn ascii_orders_alike(&self) -> bool {
        let lemma = |o: TextOrder| matches!(o, TextOrder::CodePoint | TextOrder::Utf16CodeUnit);
        lemma(self.from.text.order) && lemma(self.to.text.order)
    }

    /// `CAST(a AS to)` of a text `a` to the signed integer `to` (of at least 16 bits), checked
    /// (see "Text to integer" in `ast/exact/mod.rs`): both engines read the canonical text of
    /// an integer within `to` as that integer ([`TextToInt`]), the target compares texts of
    /// ASCII digits as numbers of the same length compare (it orders ASCII by code), has
    /// `to`, and checks text ([`text_check`](Pair::text_check)); any other text is the
    /// target's failure. `None` otherwise.
    pub(crate) fn checked_text_to_int(&self, a: &Operand, to: &NType) -> Option<TextCheck> {
        let reads = |t: TextToInt| matches!(t, TextToInt::Canonical | TextToInt::Lenient);
        let Operand::Typed(t) = a else {
            return None;
        };
        let dst = self.computed(t)?;
        let text = is_text(&t.src) && is_text(&dst) && self.same_value(t, &dst);
        let target_has = self
            .to
            .types
            .iter()
            .any(|n| (self.to.column_type)(n) == *to);
        let int = matches!(to, NType::Int { bits, signed: true } if (16..=64).contains(bits));
        let ok = text
            && int
            && target_has
            && reads(self.from.numeric.text_to_int)
            && reads(self.to.numeric.text_to_int)
            && self.ascii_orders_alike();
        ok.then(|| self.text_check()).flatten()
    }

    /// `ORDER BY a` (and a window's) of a text the engines order differently
    /// ([`orders`](Pair::orders) declines it), checked (see "Text order"): both order
    /// printable ASCII by code point, so the key is `a` where it is printable ASCII and the
    /// target's failure elsewhere. `None` where `a` is no such text or the target cannot check.
    pub(crate) fn checked_text_order(&self, a: &Operand) -> Option<TextCheck> {
        let Operand::Typed(t) = a else {
            return None;
        };
        let dst = self.computed(t)?;
        let text = is_text(&t.src) && is_text(&dst) && self.same_value(t, &dst);
        let ok = text && self.groups(a).agrees() && self.ascii_orders_alike();
        ok.then(|| self.text_check()).flatten()
    }

    /// `lower(s)` of text, checked (see "Case mapping"): where the pair's override admits it
    /// so ([`Condition::PrintableAsciiChecked`]) and both engines map printable ASCII alike
    /// (`ascii_case`), its value where `s` is printable ASCII and the target's failure
    /// elsewhere.
    pub(crate) fn checked_lower(&self) -> Option<TextCheck> {
        let admitted = matches!(
            self.override_rule(OverrideConstruct::Function(FnId::Lower)),
            Some(OverrideRule::AllowOnly(Condition::PrintableAsciiChecked))
        );
        let ok = admitted && self.from.text.ascii_case && self.to.text.ascii_case;
        ok.then(|| self.text_check()).flatten()
    }

    /// The source's `concat(…)`, which skips `NULL` arguments ([`Edge::NullSkipped`]), checked
    /// (see "concat"): written as `||` of each argument or `''`, where the target's `||` is
    /// verified up to the units returned (`concat_units`); a longer result is the target's
    /// failure. `None` otherwise.
    pub(crate) fn checked_concat(&self) -> Option<u32> {
        let skips = fact(self.from, FnId::Concat)?
            .edges
            .contains(&Edge::NullSkipped);
        let units = self.to.text.concat_units?;
        (skips && self.fails_on_value()).then_some(units)
    }

    /// `/` of integers by an integer that is not a literal (or of an integral decimal literal
    /// times an integer), checked (see "Division"): where the source divides integers as
    /// `DOUBLE`s ([`IntDivision::ToDouble`]) and both engines' `DOUBLE` is IEEE 754 (every
    /// integer within ±2^53 exact, `/` correctly rounded), the bound 2^53: the target divides
    /// the two `DOUBLE`s where the dividend is within ±2^53 and the divisor from 1 to 2^53, and
    /// fails elsewhere (a zero quotient's sign, a division by zero, inexact operands). An
    /// integral decimal literal times an integer is the source's decimal, converted exactly
    /// where it converts decimals correctly. `None` otherwise.
    pub(crate) fn checked_division(&self) -> Option<i64> {
        let ok = self.from.numeric.int_div == IntDivision::ToDouble
            && self.from.numeric.ieee_double
            && self.to.numeric.ieee_double
            && self.fails_on_value();
        ok.then_some(1 << 53)
    }

    /// Whether an integral decimal literal times an integer converts to the same `DOUBLE` on
    /// both engines within ±2^53: the source converts decimals correctly rounded.
    pub(crate) fn exact_decimal_product(&self) -> bool {
        self.from.numeric.decimal_to_float == Rounding::Correct
    }

    /// Whether `FROM a, b JOIN c ON …` is translated (see "Joins"): the source binds a comma
    /// looser than `JOIN`, so its groups are written as one chain of joins.
    pub(crate) fn comma_groups_joins(&self) -> bool {
        self.from.queries.comma_join == CommaJoin::LooserThanJoin
    }

    /// Whether a top-level `CAST` to the source's type of the column is the caller's own (see
    /// "Decimal output columns"): the caller casts each output column so with the source's
    /// `CAST` ([`View::source_casts_output`]).
    pub(crate) fn caller_casts_output(&self) -> bool {
        self.view.source_casts_output
    }

    /// The message of unary `-` of a float that may give -0.0 on one engine only.
    pub(crate) fn negative_zero_message(&self) -> String {
        let (f, t) = (self.from.display, self.to.display);
        format!(
            "{f} unary - of a {} ({f} negates 0.0 to {}, {t} to {})",
            self.from.wording.float64,
            zero_name(self.from.numeric.signed_zero),
            zero_name(self.to.numeric.signed_zero)
        )
    }

    /// The message of `*` of a float whose zero product may be -0.0 on one engine only.
    pub(crate) fn multiply_message(&self) -> String {
        let (f, t) = (self.from.display, self.to.display);
        format!(
            "{f} * of a {} other than by a positive integer literal (a zero product may be {} \
             on {f}, {} on {t})",
            self.from.wording.float64,
            zero_name(self.from.numeric.signed_zero),
            zero_name(self.to.numeric.signed_zero)
        )
    }

    /// The message of `/` whose zero quotient may be -0.0 on one engine only.
    pub(crate) fn divide_message(&self) -> String {
        let (f, t) = (self.from.display, self.to.display);
        format!(
            "{f} / other than of an integer by a positive integer literal (a zero quotient may \
             be {} on {f}, {} on {t})",
            zero_name(self.from.numeric.signed_zero),
            zero_name(self.to.numeric.signed_zero)
        )
    }

    /// Whether `/` by zero gives what the source gives, or the source raises an error (the
    /// error policy: then any target result is admitted): a target that raises where the
    /// source returns a value (`NULL`) is not an equal result.
    fn zero_divisor_alike(&self) -> bool {
        let (f, t) = (self.from.numeric.div_by_zero, self.to.numeric.div_by_zero);
        f == DivByZero::Error || (f == t && f != DivByZero::Unverified)
    }

    /// The message of `/` whose zero divisor the engines treat differently.
    fn zero_divisor_message(&self) -> String {
        let name = |d: DivByZero| match d {
            DivByZero::Null => "NULL",
            DivByZero::Error => "an error",
            DivByZero::Unverified => "an unverified result",
        };
        let (f, t) = (self.from.display, self.to.display);
        format!(
            "{f} / by other than a positive integer literal (a zero divisor gives {} on {f}, {} \
             on {t})",
            name(self.from.numeric.div_by_zero),
            name(self.to.numeric.div_by_zero)
        )
    }

    /// Whether `a` is an integer the target computes `+`, `-`, `*` and unary `-` of in its own
    /// type and fails past it (its `narrow_arith_fails_bits`), where the source may return a
    /// value: a target error on ordinary values is not an equal result.
    pub fn arith_fails_on_target(&self, a: &Operand) -> bool {
        let Operand::Typed(t) = a else {
            return false;
        };
        matches!(t.src, NType::Int { .. })
            && self.computed(t).is_some_and(|dst| {
                matches!(dst, NType::Int { bits, .. } if bits <= self.to.numeric.narrow_arith_fails_bits)
            })
    }

    /// The message of [`arith_fails_on_target`](Pair::arith_fails_on_target).
    pub(crate) fn narrow_arith_message(&self) -> String {
        format!(
            "{} arithmetic on an integer {} computes in {} bits (it fails past them)",
            self.from.display, self.to.display, self.to.numeric.narrow_arith_fails_bits
        )
    }

    /// The message of a computation on an integer the target holds fewer values of than the
    /// source sees in it ([`computes`](Pair::computes) is false).
    pub(crate) fn narrow_int_message(&self) -> String {
        match self.to.wording.narrow_int {
            Some(name) => format!(
                "{} computation on a {} {name}",
                self.from.display, self.to.display
            ),
            None => format!(
                "{} computation on an integer {} holds fewer values of",
                self.from.display, self.to.display
            ),
        }
    }

    /// The longest text parameter both engines take as written, in the target's units (the
    /// source's limit counts only where its units are the target's).
    pub fn text_param_units(&self) -> Option<u32> {
        let target = self.to.text.max_param_units;
        let source = (self.from.text.unit == self.to.text.unit)
            .then_some(self.from.text.max_param_units)
            .flatten();
        match (source, target) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

#[cfg(all(test, feature = "engine-duckdb", feature = "engine-hana"))]
mod tests {
    use super::*;
    use crate::engine::types::views;

    fn duckdb_hana() -> Pair {
        pair(Engine::DuckDb, Engine::Hana, &views::TREX_HANA_SCAN).expect("both have semantics")
    }

    fn both(n: NType) -> Operand {
        Operand::Typed(Typed {
            src: n.clone(),
            dst: n,
            cast_dst: None,
        })
    }

    #[test]
    fn pairs_need_semantics_on_both_sides() {
        assert!(pair(Engine::DuckDb, Engine::Snowflake, &views::NATIVE).is_none());
        assert!(pair(Engine::Redshift, Engine::Hana, &views::NATIVE).is_none());
        let p = pair(Engine::TrexDb, Engine::Hana, &views::NATIVE).expect("TrexDB is DuckDB");
        assert_eq!(p.from.engine, Engine::DuckDb);
        assert_eq!(p.overrides.len(), 4);
        assert_eq!(
            pair(Engine::Hana, Engine::DuckDb, &views::NATIVE)
                .expect("both have semantics")
                .overrides
                .len(),
            2
        );
    }

    #[test]
    fn alias_rules_of_duckdb_hana() {
        let p = duckdb_hana();
        // Both read a bare ORDER BY alias first (the walker still writes the item's
        // expression).
        assert_eq!(p.to.queries.order_by_alias, AliasRule::AliasFirst);
        assert!(p.writes_bare_alias(AliasClause::OrderBy));
        // DuckDB reads the alias first: written as the item's expression.
        assert_eq!(p.alias(AliasClause::OrderBy), AliasRule::AliasFirst);
        assert!(!p.writes_bare_alias(AliasClause::GroupBy));
        assert_eq!(p.alias(AliasClause::GroupBy), AliasRule::ColumnFirst);
        assert!(!p.writes_bare_alias(AliasClause::Having));
        assert_eq!(p.alias(AliasClause::Having), AliasRule::Unverified);
    }

    #[test]
    fn decimal_literals_carry_their_digits() {
        let dec = |p, s| NType::Decimal {
            precision: Some(p),
            scale: Some(s),
        };
        assert_eq!(decimal_literal("12.50"), Some(dec(4, 2)));
        assert_eq!(decimal_literal("-0.5"), Some(dec(1, 1)));
        assert_eq!(decimal_literal("007"), Some(dec(1, 0)));
        assert_eq!(decimal_literal("1."), Some(dec(1, 0)));
        assert_eq!(decimal_literal("1e5"), None);
        assert_eq!(decimal_literal("."), None);
        let p = duckdb_hana();
        let int = both(NType::Int {
            bits: 32,
            signed: true,
        });
        let lit = both(decimal_literal("-2.5").expect("a decimal"));
        assert_eq!(p.compare(&int, &lit), Verdict::Agrees);
        assert_eq!(p.compare(&lit, &lit), Verdict::Agrees);
        let double = both(NType::Float { bits: 64 });
        assert!(!p.compare(&double, &lit).agrees());
    }

    #[test]
    fn derived_rewrites_and_declines() {
        let p = duckdb_hana();
        let int = both(NType::Int {
            bits: 32,
            signed: true,
        });
        let wide = both(NType::Int {
            bits: 64,
            signed: true,
        });
        let double = both(NType::Float { bits: 64 });
        let text = both(NType::Text {
            max_units: None,
            fixed: false,
        });
        assert_eq!(p.orders(&int), Verdict::Rewrite(Rewrite::NullsExplicit));
        assert!(!p.orders(&text).agrees());
        assert!(!p.inequality(&text, false, &text, false).agrees());
        assert!(p.inequality(&text, true, &text, false).agrees());
        assert_eq!(
            p.function(FnId::Sum, std::slice::from_ref(&int), None),
            Verdict::Rewrite(Rewrite::CastResult(NType::Int {
                bits: 64,
                signed: true
            }))
        );
        // A BIGINT's sum: a HUGEINT on DuckDB, a BIGINT on HANA, as a narrower integer's.
        assert_eq!(
            p.function(FnId::Sum, std::slice::from_ref(&wide), None),
            Verdict::Rewrite(Rewrite::CastResult(NType::Int {
                bits: 64,
                signed: true
            }))
        );
        assert_eq!(
            p.function(FnId::Avg, std::slice::from_ref(&int), None),
            Verdict::Rewrite(Rewrite::SumOverCount)
        );
        assert!(!p
            .function(FnId::Avg, std::slice::from_ref(&wide), None)
            .agrees());
        assert!(!p.function(FnId::CurrentDate, &[], None).agrees());
        assert!(!p
            .function(FnId::Length, std::slice::from_ref(&text), None)
            .agrees());
        assert_eq!(
            p.function(FnId::Lower, std::slice::from_ref(&text), None),
            Verdict::Declines(Cow::Borrowed(super::super::overrides::CASE_MAPPING))
        );
        assert_eq!(
            p.function(FnId::Upper, std::slice::from_ref(&text), None),
            Verdict::Declines(Cow::Borrowed(super::super::overrides::CASE_MAPPING))
        );
        let date = both(NType::Date);
        assert!(p
            .function(FnId::DateTrunc, std::slice::from_ref(&date), Some("month"))
            .agrees());
        assert!(!p
            .function(FnId::DateTrunc, std::slice::from_ref(&date), Some("week"))
            .agrees());
        assert!(p
            .function(FnId::Trim, std::slice::from_ref(&text), None)
            .agrees());
        assert_eq!(
            p.arithmetic(ArithOp::Div, &int, &int, true),
            Verdict::Rewrite(Rewrite::CastDst(NType::Float { bits: 64 }))
        );
        assert!(!p.arithmetic(ArithOp::Div, &int, &int, false).agrees());
        assert!(!p.arithmetic(ArithOp::Div, &double, &int, true).agrees());
        assert!(!p.arithmetic(ArithOp::Mul, &double, &int, false).agrees());
        assert!(p.arithmetic(ArithOp::Mul, &double, &int, true).agrees());
        assert!(p.arithmetic(ArithOp::Add, &double, &int, false).agrees());
        assert!(!p.arithmetic(ArithOp::Add, &double, &wide, false).agrees());
        assert!(!p.negate(&double, false).agrees());
        assert!(p.negate(&double, true).agrees());
        assert!(p.negate(&int, false).agrees());
        assert!(p.like("a%b").agrees());
        assert!(!p.like("a_b").agrees());
        assert!(!p.like("a\\%").agrees());
        assert!(p.literal(&LiteralKind::Text("abc")).agrees());
        assert!(!p.literal(&LiteralKind::Text("é")).agrees());
        assert!(p
            .literal(&LiteralKind::Integer(i128::from(i32::MIN)))
            .agrees());
        assert!(!p
            .literal(&LiteralKind::Integer(i128::from(i32::MAX) + 1))
            .agrees());
        assert!(p
            .literal(&LiteralKind::Decimal("123456789.123456789"))
            .agrees());
        assert!(!p
            .literal(&LiteralKind::Decimal("1234567890.123456789"))
            .agrees());
        assert!(p.literal(&LiteralKind::Date).agrees());
        assert!(!p.literal(&LiteralKind::Timestamp).agrees());
        assert!(p.keeps_inner_order());
        assert_eq!(p.text_param_units(), Some(5000));
        assert!(!p
            .cast(
                &double,
                &NType::Int {
                    bits: 32,
                    signed: true
                }
            )
            .agrees());
        assert!(p.cast(&int, &NType::Float { bits: 64 }).agrees());
        assert_eq!(
            p.cast(
                &int,
                &NType::Text {
                    max_units: None,
                    fixed: false
                }
            ),
            Verdict::Rewrite(Rewrite::CastDst(NType::Text {
                max_units: Some(5000),
                fixed: false
            }))
        );
    }

    #[test]
    fn the_text_order_message_is_the_legacy_one() {
        assert_eq!(
            duckdb_hana().text_order_message(),
            "DuckDB <, <=, >, >= or BETWEEN of two texts (DuckDB orders UTF-8, HANA UTF-16 \
             code units)"
        );
    }

    #[test]
    fn the_walker_messages_are_the_legacy_ones() {
        let p = duckdb_hana();
        assert_eq!(
            p.negative_zero_message(),
            "DuckDB unary - of a DOUBLE (DuckDB negates 0.0 to -0.0, HANA to 0.0)"
        );
        assert_eq!(
            p.multiply_message(),
            "DuckDB * of a DOUBLE other than by a positive integer literal (a zero product may \
             be -0.0 on DuckDB, 0.0 on HANA)"
        );
        assert_eq!(
            p.divide_message(),
            "DuckDB / other than of an integer by a positive integer literal (a zero quotient \
             may be -0.0 on DuckDB, 0.0 on HANA)"
        );
        assert_eq!(
            p.narrow_int_message(),
            "DuckDB computation on a HANA TINYINT (unsigned on HANA; cast it to INTEGER)"
        );
    }
}

/// The derived rules against the legacy DuckDB → HANA predicates they replace, frozen as
/// tables.
#[cfg(all(
    test,
    feature = "exact",
    feature = "engine-duckdb",
    feature = "engine-hana"
))]
mod legacy_equivalence {
    use super::*;
    use crate::ast::exact::regex::portable_regex;
    use crate::engine::label::{Class, Width};
    use crate::engine::types::{hana_column_type, views};

    struct Frozen {
        classes: [Class; 17],
        known: [bool; 17],
        orderable: [bool; 17],
        sortable: [bool; 17],
        extremum: [bool; 17],
        exact: [bool; 17],
        outputs: [bool; 17],
        computes: [bool; 3],
        comparable: [[bool; 17]; 17],
        inequality_column_column: [[bool; 17]; 17],
        inequality_literal_column: [[bool; 17]; 17],
        inequality_column_literal: [[bool; 17]; 17],
        unify2: [[u8; 17]; 17],
        unify3: [[[u8; 17]; 17]; 17],
        cast: [[bool; 19]; 17],
    }

    /// The legacy predicates' tables (`ast::exact::types`, removed in Task 5.5), computed once
    /// over the 17 classes by the helper test that printed them (CI focus run 51159747143, commit
    /// bcedfe0) and frozen here. Row and column `i` is `LEGACY.classes[i]`.
    #[rustfmt::skip]
    const LEGACY: Frozen = Frozen {
        classes: [Class::Int(Width::Tiny), Class::Int(Width::Narrow), Class::Int(Width::Wide), Class::Decimal, Class::Double, Class::Real, Class::Text, Class::Date, Class::Midnight, Class::DateText, Class::TimeText, Class::SecondDateText, Class::TimestampText, Class::Boolean, Class::Predicate, Class::Null, Class::Unknown],
        known: [true, true, true, true, true, true, true, true, true, true, true, true, true, true, false, true, false],
        orderable: [true, true, true, true, true, true, true, true, true, true, true, true, true, true, false, false, false],
        sortable: [true, true, true, true, true, true, false, true, true, true, true, true, true, true, false, false, false],
        extremum: [true, true, true, true, true, true, false, true, true, true, true, true, true, false, false, false, false],
        exact: [true, true, true, true, false, false, true, true, true, true, true, true, true, true, true, true, true],
        outputs: [true, true, true, false, true, true, true, true, true, true, true, true, true, true, false, false, true],
        computes: [false, true, true],
        comparable: [
            [true, true, true, true, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, false, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, false, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, false, false, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, true, false, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, true, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, true, true, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, true, true, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, true, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, true, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, true, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, true, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
            [true, true, true, true, true, true, true, true, true, true, true, true, true, true, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
        ],
        inequality_column_column: [
            [true, true, true, true, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, false, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, false, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, false, false, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, true, false, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, true, true, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, true, true, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, true, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, true, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, true, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, true, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
            [true, true, true, true, true, true, true, true, true, true, true, true, true, true, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
        ],
        inequality_literal_column: [
            [true, true, true, true, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, false, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, false, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, false, false, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, true, false, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, true, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, true, true, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, true, true, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, true, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, true, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, true, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, true, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
            [true, true, true, true, true, true, true, true, true, true, true, true, true, true, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
        ],
        inequality_column_literal: [
            [true, true, true, true, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, false, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, true, true, false, false, false, false, false, false, false, false, false, false, false, true, false],
            [true, true, false, false, true, false, false, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, true, false, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, true, false, false, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, true, true, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, true, true, false, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, true, false, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, true, false, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, true, false, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, true, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
            [true, true, true, true, true, true, true, true, true, true, true, true, true, true, false, true, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
        ],
        unify2: [
            [0, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 0, 17],
            [17, 1, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 1, 17],
            [17, 2, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 2, 17],
            [17, 17, 17, 3, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 3, 17],
            [17, 17, 17, 17, 4, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 4, 17],
            [17, 17, 17, 17, 17, 5, 17, 17, 17, 17, 17, 17, 17, 17, 17, 5, 17],
            [17, 17, 17, 17, 17, 17, 6, 17, 17, 17, 17, 17, 17, 17, 17, 6, 17],
            [17, 17, 17, 17, 17, 17, 17, 7, 8, 17, 17, 17, 17, 17, 17, 7, 17],
            [17, 17, 17, 17, 17, 17, 17, 8, 8, 17, 17, 17, 17, 17, 17, 8, 17],
            [17, 17, 17, 17, 17, 17, 17, 17, 17, 9, 17, 17, 17, 17, 17, 9, 17],
            [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 10, 17, 17, 17, 17, 10, 17],
            [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 11, 17, 17, 17, 11, 17],
            [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 12, 17, 17, 12, 17],
            [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 13, 17, 13, 17],
            [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 17, 15, 17],
            [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
        ],
        unify3: [
            [
                [0, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 0, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [0, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 0, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 1, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 1, 17],
                [17, 2, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 2, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 1, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 1, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 2, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 2, 17],
                [17, 2, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 2, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 2, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 2, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 3, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 3, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 3, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 3, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 4, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 4, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 4, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 4, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 5, 17, 17, 17, 17, 17, 17, 17, 17, 17, 5, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 5, 17, 17, 17, 17, 17, 17, 17, 17, 17, 5, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 6, 17, 17, 17, 17, 17, 17, 17, 17, 6, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 6, 17, 17, 17, 17, 17, 17, 17, 17, 6, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 7, 8, 17, 17, 17, 17, 17, 17, 7, 17],
                [17, 17, 17, 17, 17, 17, 17, 8, 8, 17, 17, 17, 17, 17, 17, 8, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 7, 8, 17, 17, 17, 17, 17, 17, 7, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 8, 8, 17, 17, 17, 17, 17, 17, 8, 17],
                [17, 17, 17, 17, 17, 17, 17, 8, 8, 17, 17, 17, 17, 17, 17, 8, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 8, 8, 17, 17, 17, 17, 17, 17, 8, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 9, 17, 17, 17, 17, 17, 9, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 9, 17, 17, 17, 17, 17, 9, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 10, 17, 17, 17, 17, 10, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 10, 17, 17, 17, 17, 10, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 11, 17, 17, 17, 11, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 11, 17, 17, 17, 11, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 12, 17, 17, 12, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 12, 17, 17, 12, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 13, 17, 13, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 13, 17, 13, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [0, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 0, 17],
                [17, 1, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 1, 17],
                [17, 2, 2, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 2, 17],
                [17, 17, 17, 3, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 3, 17],
                [17, 17, 17, 17, 4, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 4, 17],
                [17, 17, 17, 17, 17, 5, 17, 17, 17, 17, 17, 17, 17, 17, 17, 5, 17],
                [17, 17, 17, 17, 17, 17, 6, 17, 17, 17, 17, 17, 17, 17, 17, 6, 17],
                [17, 17, 17, 17, 17, 17, 17, 7, 8, 17, 17, 17, 17, 17, 17, 7, 17],
                [17, 17, 17, 17, 17, 17, 17, 8, 8, 17, 17, 17, 17, 17, 17, 8, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 9, 17, 17, 17, 17, 17, 9, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 10, 17, 17, 17, 17, 10, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 11, 17, 17, 17, 11, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 12, 17, 17, 12, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 13, 17, 13, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 17, 15, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
            [
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
                [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17],
            ],
        ],
        cast: [
            [false, true, true, true, false, false, false, false, false, false, true, false, true, false, false, false, false, false, false],
            [false, true, true, true, false, false, false, false, false, false, true, false, true, false, false, false, false, false, false],
            [false, true, true, true, false, false, false, false, false, false, true, false, true, false, false, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, true, false, false, false, false, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, true, false, false, false, false, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, false, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, true, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, true, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, true, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, false, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, true, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, true, false, true, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
            [false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false],
        ],
    };

    fn duckdb_hana() -> Pair {
        pair(Engine::DuckDb, Engine::Hana, &views::TREX_HANA_SCAN).expect("both have semantics")
    }

    /// Every legacy class (17), each realised as one or more operands: HANA columns through
    /// trex's scan, literals and calls as both engines type them.
    fn operands() -> Vec<(Class, Operand)> {
        let col = |name: &str| {
            Operand::Typed(Typed::column(
                &views::TREX_HANA_SCAN,
                hana_column_type(name),
            ))
        };
        let both = |n: NType| {
            Operand::Typed(Typed {
                src: n.clone(),
                dst: n,
                cast_dst: None,
            })
        };
        let decimal = |p, s| {
            both(NType::Decimal {
                precision: Some(p),
                scale: Some(s),
            })
        };
        vec![
            (Class::Int(Width::Tiny), col("TINYINT")),
            (Class::Int(Width::Narrow), col("SMALLINT")),
            (Class::Int(Width::Narrow), col("INTEGER")),
            (Class::Int(Width::Wide), col("BIGINT")),
            (Class::Decimal, decimal(18, 0)),
            (Class::Decimal, decimal(18, 18)),
            (Class::Double, col("DOUBLE")),
            (Class::Double, col("DECIMAL")),
            (Class::Real, col("REAL")),
            (Class::Text, col("NVARCHAR")),
            (Class::Date, both(NType::Date)),
            (
                Class::Midnight,
                Operand::Typed(Typed {
                    src: NType::Timestamp { frac_digits: 6 },
                    dst: NType::Date,
                    cast_dst: None,
                }),
            ),
            (Class::DateText, col("DATE")),
            (Class::TimeText, col("TIME")),
            (Class::SecondDateText, col("SECONDDATE")),
            (Class::TimestampText, col("TIMESTAMP")),
            (Class::Boolean, col("BOOLEAN")),
            (Class::Predicate, Operand::Predicate),
            (Class::Null, Operand::Null),
            (Class::Unknown, col("CLOB")),
        ]
    }

    fn label(op: Option<&Operand>) -> String {
        format!("{:?}", op.map(class))
    }

    /// The row of `c` in the frozen tables.
    fn at(c: Class) -> usize {
        LEGACY
            .classes
            .iter()
            .position(|k| *k == c)
            .expect("a legacy class")
    }

    /// A frozen `unify` cell: an index into the classes, 17 for `None`.
    fn cell(i: u8) -> String {
        format!("{:?}", LEGACY.classes.get(usize::from(i)))
    }

    #[test]
    fn every_legacy_class_is_realised() {
        let ops = operands();
        for (c, op) in &ops {
            assert_eq!(class(op), *c);
        }
        let mut classes: Vec<String> = ops.iter().map(|(c, _)| format!("{c:?}")).collect();
        classes.sort();
        classes.dedup();
        assert_eq!(classes.len(), 17);
        assert_eq!(LEGACY.classes.len(), 17);
        for c in LEGACY.classes {
            assert!(ops.iter().any(|(k, _)| *k == c), "{c:?}");
        }
    }

    #[test]
    fn derived_rules_equal_legacy() {
        let p = duckdb_hana();
        let ops = operands();
        for (c, a) in &ops {
            let c = *c;
            let i = at(c);
            assert_eq!(p.known(a), LEGACY.known[i], "known {c:?}");
            assert_eq!(p.groups(a).agrees(), LEGACY.orderable[i], "groups {c:?}");
            assert_eq!(p.orders(a).agrees(), LEGACY.sortable[i], "orders {c:?}");
            assert_eq!(p.extremum(a).agrees(), LEGACY.extremum[i], "extremum {c:?}");
            assert_eq!(p.same_bits(a), LEGACY.exact[i], "same_bits {c:?}");
            assert_eq!(p.outputs(a), LEGACY.outputs[i], "outputs {c:?}");
            if let Class::Int(w) = c {
                let w = match w {
                    Width::Tiny => 0,
                    Width::Narrow => 1,
                    Width::Wide => 2,
                };
                assert_eq!(p.computes(a), LEGACY.computes[w], "computes {c:?}");
            }
            for (d, b) in &ops {
                let d = *d;
                let j = at(d);
                assert_eq!(
                    p.compare(a, b).agrees(),
                    LEGACY.comparable[i][j],
                    "compare {c:?} {d:?}"
                );
                for (x, y, table) in [
                    (false, false, &LEGACY.inequality_column_column),
                    (true, false, &LEGACY.inequality_literal_column),
                    (false, true, &LEGACY.inequality_column_literal),
                ] {
                    assert_eq!(
                        p.inequality(a, x, b, y).agrees(),
                        table[i][j],
                        "inequality {c:?} ({x}) {d:?} ({y})"
                    );
                }
                assert_eq!(
                    label(p.unify(&[a.clone(), b.clone()]).as_ref()),
                    cell(LEGACY.unify2[i][j]),
                    "unify {c:?} {d:?}"
                );
                for (e, z) in &ops {
                    assert_eq!(
                        label(p.unify(&[a.clone(), b.clone(), z.clone()]).as_ref()),
                        cell(LEGACY.unify3[i][j][at(*e)]),
                        "unify {c:?} {d:?} {e:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn cast_equals_legacy() {
        let p = duckdb_hana();
        let int = |bits, signed| NType::Int { bits, signed };
        let targets = [
            int(8, true),
            int(16, true),
            int(32, true),
            int(64, true),
            int(128, true),
            int(8, false),
            int(16, false),
            int(32, false),
            int(64, false),
            NType::Float { bits: 32 },
            NType::Float { bits: 64 },
            NType::Decimal {
                precision: Some(18),
                scale: Some(3),
            },
            NType::Text {
                max_units: None,
                fixed: false,
            },
            NType::Bool,
            NType::Date,
            NType::Time,
            NType::Timestamp { frac_digits: 6 },
            NType::Timestamp { frac_digits: 0 },
            NType::Opaque("TIMESTAMPTZ".into()),
        ];
        assert_eq!(targets.len(), LEGACY.cast[0].len());
        for (c, a) in operands() {
            for (t, to) in targets.iter().enumerate() {
                assert_eq!(
                    p.cast(&a, to).agrees(),
                    LEGACY.cast[at(c)][t],
                    "CAST of {c:?} to {to:?}"
                );
            }
        }
    }

    /// Legacy `Scope::count`: `count(x)` of anything but a predicate, `count(DISTINCT x)` of
    /// an orderable class.
    #[test]
    fn count_equals_legacy() {
        let p = duckdb_hana();
        for (c, a) in operands() {
            let one = std::slice::from_ref(&a);
            assert_eq!(
                p.function(FnId::Count, one, None).agrees(),
                c != Class::Predicate,
                "count {c:?}"
            );
            assert_eq!(
                p.function(FnId::CountDistinct, one, None).agrees(),
                c != Class::Predicate && LEGACY.orderable[at(c)],
                "count(DISTINCT) {c:?}"
            );
        }
        assert!(p.function(FnId::Count, &[], None).agrees());
    }

    /// The `regexp_matches` patterns of the probes, with whether they are case-insensitive:
    /// each string literal second argument (`''` an escaped quote).
    fn probe_patterns() -> Vec<(String, bool)> {
        // The neutral probes once the probe harness has them, the DuckDB → HANA ones before.
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let path = [
            root.join("probes/probes.jsonl"),
            root.join("duckdb_to_hana/probes.jsonl"),
        ]
        .into_iter()
        .find(|p| p.exists())
        .expect("a probes.jsonl");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let mut out = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let probe: serde_json::Value = serde_json::from_str(line).expect("a probe");
            let sql = probe["sql"].as_str().expect("sql");
            let mut rest = sql;
            while let Some(at) = rest.find("regexp_matches(") {
                rest = &rest[at + "regexp_matches(".len()..];
                // The first argument: up to the first comma outside parentheses.
                let mut depth = 0;
                let Some(comma) = rest.char_indices().find_map(|(i, ch)| match ch {
                    '(' => {
                        depth += 1;
                        None
                    }
                    ')' => {
                        depth -= 1;
                        None
                    }
                    ',' if depth == 0 => Some(i),
                    _ => None,
                }) else {
                    break;
                };
                let after = rest[comma + 1..].trim_start();
                let Some(lit) = after.strip_prefix('\'') else {
                    continue;
                };
                let (pattern, tail) = string_literal(lit);
                let ci = tail.trim_start().starts_with(", 'i'");
                out.push((pattern, ci));
            }
        }
        out
    }

    /// A SQL string literal's text (after its opening quote) and what follows it.
    fn string_literal(s: &str) -> (String, &str) {
        let mut out = String::new();
        let mut chars = s.char_indices().peekable();
        while let Some((i, ch)) = chars.next() {
            if ch == '\'' {
                if matches!(chars.peek(), Some((_, '\''))) {
                    chars.next();
                    out.push('\'');
                } else {
                    return (out, &s[i + 1..]);
                }
            } else {
                out.push(ch);
            }
        }
        (out, "")
    }

    #[test]
    fn regex_equals_legacy() {
        let p = duckdb_hana();
        let patterns = probe_patterns();
        assert!(patterns.len() >= 40, "{}", patterns.len());
        assert!(patterns.iter().any(|(_, ci)| *ci));
        assert!(patterns.iter().any(|(p, _)| p == "x' OR '1'='1"));
        let mut vectors: Vec<String> = [
            "",
            "diab",
            "x' OR '1'='1",
            "^a|b",
            "(dia|sug)b?",
            "()",
            "a|",
            "[0-9]+",
            "[a-cx-zA-Z0-9]{2,3}",
            "a{2}b{1,}",
            "a\\.b\\$\\^\\(\\)\\[\\]\\{\\}\\*\\+\\?\\|\\\\",
            "a{100}b{0,100}",
            "^[a-z]+[0-9]{1,3}",
            "-_ !\"#%&,/:;<=>@`~",
            ".",
            "a$",
            "[^a]",
            "\\d",
            "\\w",
            "\\b",
            "\\1",
            "\\p{L}",
            "\\-",
            "(?:a)",
            "(?=a)",
            "(?i)a",
            "ä",
            "😀",
            "a*?",
            "a*+",
            "a**",
            "*a",
            "^*",
            "|*",
            "(*)",
            "(a){2}",
            "(a+)*",
            "(a)*",
            "(ab)+",
            "(a)?",
            "a+b*",
            "a*|b+",
            "a{2,}b+",
            "a{101}",
            "a{1,101}",
            "a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{100}a{1}",
            "a{256}",
            "a{3,2}",
            "a{,2}",
            "a{x}",
            "a{2",
            "[a-Z]",
            "[z-a]",
            "[a-]",
            "[-a]",
            "[]",
            "[]a]",
            "[a",
            "[[:alpha:]]",
            "[\\d]",
            "[ ]",
            "(a",
            "a)",
            "]",
            "}",
            "\t",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        vectors.push("a".repeat(256));
        vectors.push("a".repeat(257));
        let all = patterns.into_iter().chain(
            vectors
                .into_iter()
                .flat_map(|v| [(v.clone(), false), (v, true)]),
        );
        for (pattern, ci) in all {
            assert_eq!(
                p.regex(&pattern, ci).agrees(),
                portable_regex(&pattern),
                "{pattern:?} (case-insensitive: {ci})"
            );
        }
    }
}
