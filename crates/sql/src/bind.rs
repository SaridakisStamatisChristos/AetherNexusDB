//! Name resolution and typing. Produces typed expressions with explicit coercions, so the
//! evaluator never guesses types at run time.
use crate::ast::{self, BinaryOp, Expr, Literal, UnaryOp};
use crate::error::{err, Code, Result};
use crate::value::{Type, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Abs,
    Length,
    Upper,
    Lower,
    Coalesce,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggFn {
    CountStar,
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BExpr {
    Const(Value),
    Col(usize),
    Param(usize),
    Neg(Box<BExpr>),
    Not(Box<BExpr>),
    Arith(Arith, Box<BExpr>, Box<BExpr>),
    Concat(Box<BExpr>, Box<BExpr>),
    Cmp(Cmp, Box<BExpr>, Box<BExpr>),
    And(Box<BExpr>, Box<BExpr>),
    Or(Box<BExpr>, Box<BExpr>),
    IsNull(Box<BExpr>, bool),
    InList(Box<BExpr>, Vec<BExpr>, bool),
    Like(Box<BExpr>, Box<BExpr>, bool),
    ToReal(Box<BExpr>),
    Cast(Box<BExpr>, Type),
    Case(Vec<(BExpr, BExpr)>, Option<Box<BExpr>>),
    Scalar(Scalar, Vec<BExpr>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct AggCall {
    pub func: AggFn,
    pub arg: Option<BExpr>,
    pub distinct: bool,
    pub arg_ty: Option<Type>,
}

/// Static type of a bound expression. `Null` is an untyped NULL literal; `Param` an
/// unresolved parameter whose type is fixed by the first context that constrains it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum T {
    Known(Type),
    Null,
    Param(usize),
}

#[derive(Clone, Debug)]
pub struct ScopeCol {
    pub table: String,
    pub name: String,
    pub ty: Type,
}

#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub cols: Vec<ScopeCol>,
}

impl Scope {
    fn resolve(&self, table: Option<&str>, name: &str) -> Result<(usize, Type)> {
        if let Some(t) = table {
            if !self.cols.iter().any(|c| c.table == t) {
                return err(
                    Code::UndefinedTable,
                    format!("missing FROM-clause entry for table \"{t}\""),
                );
            }
        }
        let mut found = None;
        for (i, c) in self.cols.iter().enumerate() {
            if c.name == name && table.is_none_or(|t| c.table == t) {
                if found.is_some() {
                    return err(
                        Code::AmbiguousColumn,
                        format!("column reference \"{name}\" is ambiguous"),
                    );
                }
                found = Some((i, c.ty));
            }
        }
        match found {
            Some(f) => Ok(f),
            None => {
                let q = table.map(|t| format!("{t}.")).unwrap_or_default();
                err(
                    Code::UndefinedColumn,
                    format!("column \"{q}{name}\" does not exist"),
                )
            }
        }
    }
}

pub struct GroupCtx {
    pub keys: Vec<BExpr>,
    pub key_types: Vec<T>,
    pub aggs: Vec<AggCall>,
}

pub struct Binder {
    /// Parameter types indexed by `$n - 1`.
    pub params: Vec<Option<Type>>,
    pub allow_params: bool,
}

fn agg_fn(name: &str) -> Option<AggFn> {
    Some(match name {
        "count" => AggFn::Count,
        "sum" => AggFn::Sum,
        "avg" => AggFn::Avg,
        "min" => AggFn::Min,
        "max" => AggFn::Max,
        _ => return None,
    })
}

pub fn contains_agg(e: &Expr) -> bool {
    match e {
        Expr::Func {
            name, star, args, ..
        } => *star || agg_fn(name).is_some() || args.iter().any(contains_agg),
        Expr::Literal(_) | Expr::Column { .. } | Expr::Param(_) => false,
        Expr::Unary { expr, .. } | Expr::IsNull { expr, .. } | Expr::Cast { expr, .. } => {
            contains_agg(expr)
        }
        Expr::Binary { left, right, .. } => contains_agg(left) || contains_agg(right),
        Expr::Between {
            expr, low, high, ..
        } => contains_agg(expr) || contains_agg(low) || contains_agg(high),
        Expr::InList { expr, list, .. } => contains_agg(expr) || list.iter().any(contains_agg),
        Expr::Like { expr, pattern, .. } => contains_agg(expr) || contains_agg(pattern),
        Expr::Case {
            operand,
            whens,
            otherwise,
        } => {
            operand.as_deref().is_some_and(contains_agg)
                || whens
                    .iter()
                    .any(|(a, b)| contains_agg(a) || contains_agg(b))
                || otherwise.as_deref().is_some_and(contains_agg)
        }
    }
}

fn mismatch<X>(what: &str, a: impl std::fmt::Display, b: impl std::fmt::Display) -> Result<X> {
    err(
        Code::TypeMismatch,
        format!("{what}: {a} and {b} are not compatible"),
    )
}

fn show(t: T) -> String {
    match t {
        T::Known(t) => t.to_string(),
        T::Null => "NULL".into(),
        T::Param(p) => format!("${}", p + 1),
    }
}

impl Binder {
    pub fn new(allow_params: bool) -> Self {
        Self {
            params: Vec::new(),
            allow_params,
        }
    }

    pub fn resolved(&self, t: T) -> Option<Type> {
        match t {
            T::Known(t) => Some(t),
            T::Null => None,
            T::Param(p) => self.params[p],
        }
    }

    fn refresh(&self, t: T) -> T {
        match t {
            T::Param(p) => self.params[p].map_or(t, T::Known),
            other => other,
        }
    }

    /// Coerce a bound expression of type `t` into `want` (only INTEGER -> REAL is implicit).
    fn coerce(&mut self, e: BExpr, t: T, want: Type, ctx: &str) -> Result<BExpr> {
        match self.refresh(t) {
            T::Known(x) if x == want => Ok(e),
            T::Known(Type::Integer) if want == Type::Real => Ok(BExpr::ToReal(Box::new(e))),
            T::Known(x) => mismatch(ctx, x, want),
            T::Null => Ok(e),
            T::Param(p) => {
                self.params[p] = Some(want);
                Ok(e)
            }
        }
    }

    /// Common type for comparison-like contexts; `None` when both sides are untyped NULL.
    fn unify(&mut self, a: T, b: T, ctx: &str) -> Result<Option<Type>> {
        let (a, b) = (self.refresh(a), self.refresh(b));
        Ok(match (a, b) {
            (T::Known(x), T::Known(y)) if x == y => Some(x),
            (T::Known(Type::Integer), T::Known(Type::Real))
            | (T::Known(Type::Real), T::Known(Type::Integer)) => Some(Type::Real),
            (T::Known(x), T::Known(y)) => return mismatch(ctx, x, y),
            (T::Known(x), _) | (_, T::Known(x)) => Some(x),
            (T::Null, T::Null) => None,
            (T::Param(p), _) | (_, T::Param(p)) => {
                return err(
                    Code::IndeterminateParameter,
                    format!("could not determine data type of parameter ${}", p + 1),
                )
            }
        })
    }

    pub fn bind(
        &mut self,
        e: &Expr,
        scope: &Scope,
        group: Option<&mut GroupCtx>,
    ) -> Result<(BExpr, T)> {
        // Grouped context: whole sub-expressions equal to a GROUP BY key become key references.
        let mut group = group;
        if let Some(g) = group.as_deref_mut() {
            if !g.keys.is_empty()
                && !contains_agg(e)
                && !matches!(e, Expr::Literal(_) | Expr::Param(_))
            {
                let saved = self.params.clone();
                match self.bind(e, scope, None) {
                    Ok((b, _)) => {
                        if let Some(i) = g.keys.iter().position(|k| *k == b) {
                            return Ok((BExpr::Col(i), g.key_types[i]));
                        }
                    }
                    Err(_) => self.params = saved,
                }
            }
        }
        match e {
            Expr::Literal(l) => Ok(match l {
                Literal::Null => (BExpr::Const(Value::Null), T::Null),
                Literal::Bool(b) => (BExpr::Const(Value::Bool(*b)), T::Known(Type::Boolean)),
                Literal::Int(i) => (BExpr::Const(Value::Int(*i)), T::Known(Type::Integer)),
                Literal::Real(r) => (BExpr::Const(Value::Real(*r)), T::Known(Type::Real)),
                Literal::Text(s) => (BExpr::Const(Value::Text(s.clone())), T::Known(Type::Text)),
            }),
            Expr::Param(n) => {
                if !self.allow_params {
                    return err(
                        Code::UndefinedParameter,
                        format!("there is no parameter ${n}"),
                    );
                }
                let i = *n as usize - 1;
                if self.params.len() <= i {
                    self.params.resize(i + 1, None);
                }
                Ok((BExpr::Param(i), self.refresh(T::Param(i))))
            }
            Expr::Column { table, name } => {
                if group.is_some() {
                    return err(
                        Code::GroupingError,
                        format!("column \"{name}\" must appear in the GROUP BY clause or be used in an aggregate function"),
                    );
                }
                let (i, ty) = scope.resolve(table.as_deref(), name)?;
                Ok((BExpr::Col(i), T::Known(ty)))
            }
            Expr::Unary { op, expr } => {
                let (b, t) = self.bind(expr, scope, group)?;
                match op {
                    UnaryOp::Not => Ok((
                        BExpr::Not(Box::new(self.coerce(b, t, Type::Boolean, "NOT")?)),
                        T::Known(Type::Boolean),
                    )),
                    UnaryOp::Neg => match self.refresh(t) {
                        T::Known(x @ (Type::Integer | Type::Real)) => {
                            Ok((BExpr::Neg(Box::new(b)), T::Known(x)))
                        }
                        T::Null => Ok((BExpr::Const(Value::Null), T::Null)),
                        T::Known(x) => mismatch("unary minus", x, "a number"),
                        T::Param(p) => err(
                            Code::IndeterminateParameter,
                            format!("could not determine data type of parameter ${}", p + 1),
                        ),
                    },
                }
            }
            Expr::Binary { op, left, right } => {
                let (l, lt) = self.bind(left, scope, group.as_deref_mut())?;
                let (r, rt) = self.bind(right, scope, group)?;
                self.binary(*op, l, lt, r, rt)
            }
            Expr::IsNull { expr, negated } => {
                let (b, t) = self.bind(expr, scope, group)?;
                if let T::Param(p) = self.refresh(t) {
                    return err(
                        Code::IndeterminateParameter,
                        format!("could not determine data type of parameter ${}", p + 1),
                    );
                }
                Ok((
                    BExpr::IsNull(Box::new(b), *negated),
                    T::Known(Type::Boolean),
                ))
            }
            Expr::Between {
                expr,
                low,
                high,
                negated,
            } => {
                // x BETWEEN a AND b  ==  x >= a AND x <= b
                let (x, xt) = self.bind(expr, scope, group.as_deref_mut())?;
                let (lo, lot) = self.bind(low, scope, group.as_deref_mut())?;
                let (hi, hit) = self.bind(high, scope, group)?;
                let (ge, _) = self.binary(BinaryOp::Ge, x.clone(), xt, lo, lot)?;
                let (le, _) = self.binary(BinaryOp::Le, x, xt, hi, hit)?;
                let both = BExpr::And(Box::new(ge), Box::new(le));
                Ok((
                    if *negated {
                        BExpr::Not(Box::new(both))
                    } else {
                        both
                    },
                    T::Known(Type::Boolean),
                ))
            }
            Expr::InList {
                expr,
                list,
                negated,
            } => {
                let (x, xt) = self.bind(expr, scope, group.as_deref_mut())?;
                let mut items = Vec::new();
                let mut common = self.refresh(xt);
                for item in list {
                    let (b, t) = self.bind(item, scope, group.as_deref_mut())?;
                    if let Some(c) = self.unify(common, t, "IN")? {
                        common = T::Known(c);
                    }
                    items.push((b, t));
                }
                let target = self.resolved(common);
                let x = match target {
                    Some(want) => self.coerce(x, xt, want, "IN")?,
                    None => x,
                };
                let mut out = Vec::new();
                for (b, t) in items {
                    out.push(match target {
                        Some(want) => self.coerce(b, t, want, "IN")?,
                        None => b,
                    });
                }
                Ok((
                    BExpr::InList(Box::new(x), out, *negated),
                    T::Known(Type::Boolean),
                ))
            }
            Expr::Like {
                expr,
                pattern,
                negated,
            } => {
                let (x, xt) = self.bind(expr, scope, group.as_deref_mut())?;
                let (p, pt) = self.bind(pattern, scope, group)?;
                let x = self.coerce(x, xt, Type::Text, "LIKE")?;
                let p = self.coerce(p, pt, Type::Text, "LIKE")?;
                Ok((
                    BExpr::Like(Box::new(x), Box::new(p), *negated),
                    T::Known(Type::Boolean),
                ))
            }
            Expr::Cast { expr, ty } => {
                let (b, t) = self.bind(expr, scope, group)?;
                match self.refresh(t) {
                    T::Param(p) => {
                        self.params[p] = Some(*ty);
                        Ok((b, T::Known(*ty)))
                    }
                    T::Null => Ok((BExpr::Const(Value::Null), T::Known(*ty))),
                    T::Known(from) if from == *ty => Ok((b, T::Known(*ty))),
                    T::Known(from) => {
                        let ok = matches!(
                            (from, *ty),
                            (_, Type::Text)
                                | (Type::Text, _)
                                | (Type::Integer, Type::Real)
                                | (Type::Real, Type::Integer)
                                | (Type::Integer, Type::Boolean)
                                | (Type::Boolean, Type::Integer)
                        );
                        if !ok {
                            return mismatch("CAST", from, ty);
                        }
                        Ok((BExpr::Cast(Box::new(b), *ty), T::Known(*ty)))
                    }
                }
            }
            Expr::Case {
                operand,
                whens,
                otherwise,
            } => self.case(
                operand.as_deref(),
                whens,
                otherwise.as_deref(),
                scope,
                group,
            ),
            Expr::Func {
                name,
                args,
                star,
                distinct,
            } => self.func(name, args, *star, *distinct, scope, group),
        }
    }

    fn binary(&mut self, op: BinaryOp, l: BExpr, lt: T, r: BExpr, rt: T) -> Result<(BExpr, T)> {
        let bx = Box::new;
        match op {
            BinaryOp::And | BinaryOp::Or => {
                let l = self.coerce(l, lt, Type::Boolean, "AND/OR")?;
                let r = self.coerce(r, rt, Type::Boolean, "AND/OR")?;
                let e = if op == BinaryOp::And {
                    BExpr::And(bx(l), bx(r))
                } else {
                    BExpr::Or(bx(l), bx(r))
                };
                Ok((e, T::Known(Type::Boolean)))
            }
            BinaryOp::Concat => {
                let l = self.coerce(l, lt, Type::Text, "||")?;
                let r = self.coerce(r, rt, Type::Text, "||")?;
                Ok((BExpr::Concat(bx(l), bx(r)), T::Known(Type::Text)))
            }
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                let c = match op {
                    BinaryOp::Eq => Cmp::Eq,
                    BinaryOp::Ne => Cmp::Ne,
                    BinaryOp::Lt => Cmp::Lt,
                    BinaryOp::Le => Cmp::Le,
                    BinaryOp::Gt => Cmp::Gt,
                    _ => Cmp::Ge,
                };
                match self.unify(lt, rt, "comparison")? {
                    None => Ok((BExpr::Const(Value::Null), T::Known(Type::Boolean))),
                    Some(want) => {
                        let l = self.coerce(l, lt, want, "comparison")?;
                        let r = self.coerce(r, rt, want, "comparison")?;
                        Ok((BExpr::Cmp(c, bx(l), bx(r)), T::Known(Type::Boolean)))
                    }
                }
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                let a = match op {
                    BinaryOp::Add => Arith::Add,
                    BinaryOp::Sub => Arith::Sub,
                    BinaryOp::Mul => Arith::Mul,
                    BinaryOp::Div => Arith::Div,
                    _ => Arith::Mod,
                };
                let want = self.unify(lt, rt, "arithmetic")?.unwrap_or(Type::Integer);
                if !matches!(want, Type::Integer | Type::Real)
                    || (a == Arith::Mod && want != Type::Integer)
                {
                    return mismatch("arithmetic", show(lt), show(rt));
                }
                let l = self.coerce(l, lt, want, "arithmetic")?;
                let r = self.coerce(r, rt, want, "arithmetic")?;
                Ok((BExpr::Arith(a, bx(l), bx(r)), T::Known(want)))
            }
        }
    }

    fn case(
        &mut self,
        operand: Option<&Expr>,
        whens: &[(Expr, Expr)],
        otherwise: Option<&Expr>,
        scope: &Scope,
        mut group: Option<&mut GroupCtx>,
    ) -> Result<(BExpr, T)> {
        let op = match operand {
            Some(o) => Some(self.bind(o, scope, group.as_deref_mut())?),
            None => None,
        };
        let mut conds = Vec::new();
        let mut results = Vec::new();
        for (c, r) in whens {
            let (cb, ct) = self.bind(c, scope, group.as_deref_mut())?;
            let cond = match &op {
                Some((ob, ot)) => self.binary(BinaryOp::Eq, ob.clone(), *ot, cb, ct)?.0,
                None => self.coerce(cb, ct, Type::Boolean, "CASE WHEN")?,
            };
            conds.push(cond);
            results.push(self.bind(r, scope, group.as_deref_mut())?);
        }
        let other = match otherwise {
            Some(o) => Some(self.bind(o, scope, group)?),
            None => None,
        };
        let mut common = T::Null;
        for (_, t) in results.iter().chain(other.iter()) {
            if let Some(c) = self.unify(common, *t, "CASE branches")? {
                common = T::Known(c);
            }
        }
        let want = self.resolved(common);
        let mut arms = Vec::new();
        for (cond, (b, t)) in conds.into_iter().zip(results) {
            arms.push((
                cond,
                match want {
                    Some(w) => self.coerce(b, t, w, "CASE")?,
                    None => b,
                },
            ));
        }
        let other = match other {
            Some((b, t)) => Some(Box::new(match want {
                Some(w) => self.coerce(b, t, w, "CASE")?,
                None => b,
            })),
            None => None,
        };
        Ok((BExpr::Case(arms, other), common))
    }

    fn func(
        &mut self,
        name: &str,
        args: &[Expr],
        star: bool,
        distinct: bool,
        scope: &Scope,
        group: Option<&mut GroupCtx>,
    ) -> Result<(BExpr, T)> {
        let is_agg = star || agg_fn(name).is_some();
        if is_agg {
            let Some(g) = group else {
                return err(
                    Code::GroupingError,
                    format!("aggregate function {name} is not allowed here"),
                );
            };
            if star && name != "count" {
                return err(Code::Syntax, format!("{name}(*) is not valid"));
            }
            let (func, arg, arg_ty, result) = if star {
                (AggFn::CountStar, None, None, T::Known(Type::Integer))
            } else {
                if args.len() != 1 {
                    return err(
                        Code::UndefinedFunction,
                        format!("{name} takes exactly one argument"),
                    );
                }
                if contains_agg(&args[0]) {
                    return err(
                        Code::GroupingError,
                        "aggregate function calls cannot be nested",
                    );
                }
                // Arguments are evaluated per input row, in the ungrouped scope.
                let (b, t) = self.bind(&args[0], scope, None)?;
                let t = self.refresh(t);
                if let T::Param(p) = t {
                    return err(
                        Code::IndeterminateParameter,
                        format!("could not determine data type of parameter ${}", p + 1),
                    );
                }
                let at = self.resolved(t);
                let f = agg_fn(name).unwrap();
                let result = match f {
                    AggFn::Count => T::Known(Type::Integer),
                    AggFn::Avg => T::Known(Type::Real),
                    AggFn::Sum => T::Known(at.unwrap_or(Type::Integer)),
                    _ => at.map_or(T::Null, T::Known),
                };
                if matches!(f, AggFn::Sum | AggFn::Avg)
                    && !matches!(at, None | Some(Type::Integer | Type::Real))
                {
                    return mismatch(name, show(t), "a number");
                }
                (f, Some(b), at, result)
            };
            let call = AggCall {
                func,
                arg,
                distinct,
                arg_ty,
            };
            let i = match g.aggs.iter().position(|a| *a == call) {
                Some(i) => i,
                None => {
                    g.aggs.push(call);
                    g.aggs.len() - 1
                }
            };
            return Ok((BExpr::Col(g.keys.len() + i), result));
        }
        if distinct {
            return err(
                Code::Syntax,
                format!("DISTINCT is only valid in aggregate functions, not {name}"),
            );
        }
        let mut group = group;
        let mut bound = Vec::new();
        for a in args {
            bound.push(self.bind(a, scope, group.as_deref_mut())?);
        }
        let arity = |n: usize| -> Result<()> {
            if bound.len() == n {
                Ok(())
            } else {
                err(
                    Code::UndefinedFunction,
                    format!("{name} takes {n} argument(s)"),
                )
            }
        };
        match name {
            "abs" => {
                arity(1)?;
                let (b, t) = bound.pop().unwrap();
                match self.refresh(t) {
                    T::Known(x @ (Type::Integer | Type::Real)) => {
                        Ok((BExpr::Scalar(Scalar::Abs, vec![b]), T::Known(x)))
                    }
                    T::Null => Ok((BExpr::Const(Value::Null), T::Null)),
                    other => mismatch("abs", show(other), "a number"),
                }
            }
            "length" | "upper" | "lower" => {
                arity(1)?;
                let (b, t) = bound.pop().unwrap();
                let b = self.coerce(b, t, Type::Text, name)?;
                let (f, rt) = match name {
                    "length" => (Scalar::Length, Type::Integer),
                    "upper" => (Scalar::Upper, Type::Text),
                    _ => (Scalar::Lower, Type::Text),
                };
                Ok((BExpr::Scalar(f, vec![b]), T::Known(rt)))
            }
            "coalesce" => {
                if bound.is_empty() {
                    return err(
                        Code::UndefinedFunction,
                        "coalesce needs at least one argument",
                    );
                }
                let mut common = T::Null;
                for (_, t) in &bound {
                    if let Some(c) = self.unify(common, *t, "COALESCE")? {
                        common = T::Known(c);
                    }
                }
                let want = self.resolved(common);
                let mut out = Vec::new();
                for (b, t) in bound {
                    out.push(match want {
                        Some(w) => self.coerce(b, t, w, "COALESCE")?,
                        None => b,
                    });
                }
                Ok((BExpr::Scalar(Scalar::Coalesce, out), common))
            }
            _ => err(
                Code::UndefinedFunction,
                format!("function {name} does not exist"),
            ),
        }
    }

    /// Bind an expression and require a type (used for WHERE, ON, HAVING, LIMIT, assignments).
    pub fn bind_as(
        &mut self,
        e: &Expr,
        scope: &Scope,
        group: Option<&mut GroupCtx>,
        want: Type,
        ctx: &str,
    ) -> Result<BExpr> {
        let (b, t) = self.bind(e, scope, group)?;
        self.coerce(b, t, want, ctx)
    }

    /// Every referenced parameter must have a type and numbering must have no gaps.
    pub fn finish(&self) -> Result<Vec<Type>> {
        self.params
            .iter()
            .enumerate()
            .map(|(i, t)| {
                t.ok_or_else(|| {
                    crate::error::SqlError::new(
                        Code::IndeterminateParameter,
                        format!("could not determine data type of parameter ${}", i + 1),
                    )
                })
            })
            .collect()
    }
}

pub fn output_name(item: &ast::Expr) -> String {
    match item {
        Expr::Column { name, .. } => name.clone(),
        Expr::Func { name, .. } => name.clone(),
        Expr::Cast { expr, .. } => output_name(expr),
        _ => "?column?".into(),
    }
}
