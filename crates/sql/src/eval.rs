//! Scalar reference evaluator with SQL three-valued logic.
use crate::bind::{AggCall, AggFn, Arith, BExpr, Cmp, Scalar};
use crate::error::{err, Code, Result};
use crate::value::{Type, Value};
use std::cmp::Ordering;

fn real(r: f64) -> Result<Value> {
    if r.is_finite() {
        Ok(Value::Real(if r == 0.0 { 0.0 } else { r }))
    } else {
        err(Code::NumericOutOfRange, "real value out of range")
    }
}

fn overflow<T>() -> Result<T> {
    err(Code::NumericOutOfRange, "integer out of range")
}

/// `None` is SQL UNKNOWN.
pub fn truth(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        _ => None,
    }
}

pub fn eval(e: &BExpr, row: &[Value], params: &[Value]) -> Result<Value> {
    Ok(match e {
        BExpr::Const(v) => v.clone(),
        BExpr::Col(i) => row[*i].clone(),
        BExpr::Param(i) => params[*i].clone(),
        BExpr::Neg(x) => match eval(x, row, params)? {
            Value::Int(i) => Value::Int(i.checked_neg().map_or_else(overflow, Ok)?),
            Value::Real(r) => real(-r)?,
            _ => Value::Null,
        },
        BExpr::Not(x) => match truth(&eval(x, row, params)?) {
            Some(b) => Value::Bool(!b),
            None => Value::Null,
        },
        BExpr::And(a, b) => {
            // FALSE dominates UNKNOWN; the right side is not evaluated after a FALSE left side.
            let l = truth(&eval(a, row, params)?);
            if l == Some(false) {
                return Ok(Value::Bool(false));
            }
            match (l, truth(&eval(b, row, params)?)) {
                (_, Some(false)) => Value::Bool(false),
                (Some(true), Some(true)) => Value::Bool(true),
                _ => Value::Null,
            }
        }
        BExpr::Or(a, b) => {
            let l = truth(&eval(a, row, params)?);
            if l == Some(true) {
                return Ok(Value::Bool(true));
            }
            match (l, truth(&eval(b, row, params)?)) {
                (_, Some(true)) => Value::Bool(true),
                (Some(false), Some(false)) => Value::Bool(false),
                _ => Value::Null,
            }
        }
        BExpr::Arith(op, a, b) => arith(*op, eval(a, row, params)?, eval(b, row, params)?)?,
        BExpr::Concat(a, b) => match (eval(a, row, params)?, eval(b, row, params)?) {
            (Value::Text(x), Value::Text(y)) => Value::Text(x + &y),
            _ => Value::Null,
        },
        BExpr::Cmp(op, a, b) => {
            let (x, y) = (eval(a, row, params)?, eval(b, row, params)?);
            match compare(&x, &y) {
                None => Value::Null,
                Some(o) => Value::Bool(match op {
                    Cmp::Eq => o == Ordering::Equal,
                    Cmp::Ne => o != Ordering::Equal,
                    Cmp::Lt => o == Ordering::Less,
                    Cmp::Le => o != Ordering::Greater,
                    Cmp::Gt => o == Ordering::Greater,
                    Cmp::Ge => o != Ordering::Less,
                }),
            }
        }
        BExpr::IsNull(x, negated) => Value::Bool(eval(x, row, params)?.is_null() != *negated),
        BExpr::InList(x, list, negated) => {
            let v = eval(x, row, params)?;
            let mut unknown = v.is_null();
            let mut found = false;
            if !v.is_null() {
                for item in list {
                    match compare(&v, &eval(item, row, params)?) {
                        Some(Ordering::Equal) => {
                            found = true;
                            break;
                        }
                        None => unknown = true,
                        _ => {}
                    }
                }
            }
            if found {
                Value::Bool(!negated)
            } else if unknown {
                Value::Null
            } else {
                Value::Bool(*negated)
            }
        }
        BExpr::Like(x, p, negated) => match (eval(x, row, params)?, eval(p, row, params)?) {
            (Value::Text(s), Value::Text(p)) => Value::Bool(like(&s, &p) != *negated),
            _ => Value::Null,
        },
        BExpr::ToReal(x) => match eval(x, row, params)? {
            Value::Int(i) => Value::Real(i as f64),
            other => other,
        },
        BExpr::Cast(x, ty) => cast(eval(x, row, params)?, *ty)?,
        BExpr::Case(arms, other) => {
            for (c, r) in arms {
                if truth(&eval(c, row, params)?) == Some(true) {
                    return eval(r, row, params);
                }
            }
            match other {
                Some(o) => eval(o, row, params)?,
                None => Value::Null,
            }
        }
        BExpr::Scalar(f, args) => {
            if *f == Scalar::Coalesce {
                for a in args {
                    let v = eval(a, row, params)?;
                    if !v.is_null() {
                        return Ok(v);
                    }
                }
                return Ok(Value::Null);
            }
            match (f, eval(&args[0], row, params)?) {
                (_, Value::Null) => Value::Null,
                (Scalar::Abs, Value::Int(i)) => {
                    Value::Int(i.checked_abs().map_or_else(overflow, Ok)?)
                }
                (Scalar::Abs, Value::Real(r)) => Value::Real(r.abs()),
                (Scalar::Length, Value::Text(s)) => Value::Int(s.chars().count() as i64),
                (Scalar::Upper, Value::Text(s)) => Value::Text(s.to_uppercase()),
                (Scalar::Lower, Value::Text(s)) => Value::Text(s.to_lowercase()),
                (f, v) => return err(Code::TypeMismatch, format!("{f:?} cannot take {v:?}")),
            }
        }
    })
}

/// Comparison of two non-null values of the same type; `None` if either is NULL.
pub fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Null, _) | (_, Value::Null) => None,
        _ => Some(a.total_cmp(b)),
    }
}

fn arith(op: Arith, a: Value, b: Value) -> Result<Value> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => {
            let r = match op {
                Arith::Add => x.checked_add(y),
                Arith::Sub => x.checked_sub(y),
                Arith::Mul => x.checked_mul(y),
                Arith::Div | Arith::Mod => {
                    if y == 0 {
                        return err(Code::DivisionByZero, "division by zero");
                    }
                    if op == Arith::Div {
                        x.checked_div(y)
                    } else {
                        // i64::MIN % -1 is mathematically 0.
                        Some(x.checked_rem(y).unwrap_or(0))
                    }
                }
            };
            r.map(Value::Int).map_or_else(overflow, Ok)
        }
        (Value::Real(x), Value::Real(y)) => match op {
            Arith::Add => real(x + y),
            Arith::Sub => real(x - y),
            Arith::Mul => real(x * y),
            Arith::Div if y == 0.0 => err(Code::DivisionByZero, "division by zero"),
            Arith::Div => real(x / y),
            Arith::Mod => err(Code::TypeMismatch, "% requires INTEGER operands"),
        },
        _ => Ok(Value::Null),
    }
}

/// SQL LIKE: `%` matches any run, `_` one character. Case-sensitive. O(len(s) * len(p)).
pub fn like(s: &str, p: &str) -> bool {
    let s: Vec<char> = s.chars().collect();
    let p: Vec<char> = p.chars().collect();
    let (mut si, mut pi) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '_' || (p[pi] != '%' && p[pi] == s[si])) {
            si += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '%' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '%' {
        pi += 1;
    }
    pi == p.len()
}

pub fn cast(v: Value, ty: Type) -> Result<Value> {
    let bad = |s: &str| {
        err(
            Code::InvalidTextRepresentation,
            format!("invalid input syntax for type {ty}: \"{s}\""),
        )
    };
    Ok(match (v, ty) {
        (Value::Null, _) => Value::Null,
        (v, Type::Text) => Value::Text(v.to_string()),
        (Value::Text(s), Type::Integer) => match s.trim().parse::<i64>() {
            Ok(i) => Value::Int(i),
            Err(_) => return bad(&s),
        },
        (Value::Text(s), Type::Real) => match s.trim().parse::<f64>() {
            Ok(r)
                if r.is_finite()
                    && !s
                        .trim()
                        .chars()
                        .any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E') =>
            {
                real(r)?
            }
            _ => return bad(&s),
        },
        (Value::Text(s), Type::Boolean) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "t" | "yes" | "y" | "on" | "1" => Value::Bool(true),
            "false" | "f" | "no" | "n" | "off" | "0" => Value::Bool(false),
            _ => return bad(&s),
        },
        (Value::Int(i), Type::Real) => Value::Real(i as f64),
        (Value::Real(r), Type::Integer) => {
            let r = r.round();
            if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&r) {
                return overflow();
            }
            Value::Int(r as i64)
        }
        (Value::Int(i), Type::Boolean) => Value::Bool(i != 0),
        (Value::Bool(b), Type::Integer) => Value::Int(b as i64),
        (v, ty) if v.ty() == Some(ty) => v,
        (v, ty) => return err(Code::TypeMismatch, format!("cannot cast {v:?} to {ty}")),
    })
}

/// Running state of one aggregate within one group.
pub struct AggState {
    count: i64,
    int_sum: i128,
    real_sum: f64,
    best: Option<Value>,
    seen: Option<Vec<Value>>,
}

impl AggState {
    pub fn new(call: &AggCall) -> Self {
        Self {
            count: 0,
            int_sum: 0,
            real_sum: 0.0,
            best: None,
            seen: call.distinct.then(Vec::new),
        }
    }

    pub fn update(&mut self, call: &AggCall, row: &[Value], params: &[Value]) -> Result<()> {
        let v = match &call.arg {
            None => {
                self.count += 1;
                return Ok(());
            }
            Some(a) => eval(a, row, params)?,
        };
        if v.is_null() {
            return Ok(());
        }
        if let Some(seen) = &mut self.seen {
            match seen.binary_search_by(|x| x.total_cmp(&v)) {
                Ok(_) => return Ok(()),
                Err(i) => seen.insert(i, v.clone()),
            }
        }
        self.count += 1;
        match (&call.func, &v) {
            (AggFn::Sum | AggFn::Avg, Value::Int(i)) => self.int_sum += *i as i128,
            (AggFn::Sum | AggFn::Avg, Value::Real(r)) => self.real_sum += r,
            (AggFn::Min, _) => {
                if self
                    .best
                    .as_ref()
                    .is_none_or(|b| v.total_cmp(b) == Ordering::Less)
                {
                    self.best = Some(v);
                }
            }
            (AggFn::Max, _)
                if self
                    .best
                    .as_ref()
                    .is_none_or(|b| v.total_cmp(b) == Ordering::Greater) =>
            {
                self.best = Some(v);
            }
            _ => {}
        }
        Ok(())
    }

    pub fn finish(self, call: &AggCall) -> Result<Value> {
        let is_real = call.arg_ty == Some(Type::Real);
        Ok(match call.func {
            AggFn::CountStar | AggFn::Count => Value::Int(self.count),
            _ if self.count == 0 => Value::Null,
            AggFn::Sum if is_real => real(self.real_sum)?,
            AggFn::Sum => Value::Int(i64::try_from(self.int_sum).map_or_else(|_| overflow(), Ok)?),
            AggFn::Avg if is_real => real(self.real_sum / self.count as f64)?,
            AggFn::Avg => real(self.int_sum as f64 / self.count as f64)?,
            AggFn::Min | AggFn::Max => self.best.unwrap_or(Value::Null),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_patterns() {
        for (s, p, want) in [
            ("abc", "abc", true),
            ("abc", "a%", true),
            ("abc", "%c", true),
            ("abc", "a_c", true),
            ("abc", "a_", false),
            ("", "%", true),
            ("", "_", false),
            ("aXbXc", "a%b%c", true),
            ("abc", "ABC", false),
            ("mississippi", "%iss%pi", true),
            ("mississippi", "%iss%px", false),
        ] {
            assert_eq!(like(s, p), want, "{s} LIKE {p}");
        }
    }

    #[test]
    fn integer_edges() {
        assert_eq!(
            arith(Arith::Add, Value::Int(i64::MAX), Value::Int(1))
                .unwrap_err()
                .code,
            Code::NumericOutOfRange
        );
        assert_eq!(
            arith(Arith::Div, Value::Int(i64::MIN), Value::Int(-1))
                .unwrap_err()
                .code,
            Code::NumericOutOfRange
        );
        assert_eq!(
            arith(Arith::Mod, Value::Int(i64::MIN), Value::Int(-1)).unwrap(),
            Value::Int(0)
        );
        assert_eq!(
            arith(Arith::Div, Value::Int(-7), Value::Int(2)).unwrap(),
            Value::Int(-3)
        );
        assert_eq!(
            arith(Arith::Mod, Value::Int(-7), Value::Int(2)).unwrap(),
            Value::Int(-1)
        );
        assert_eq!(
            arith(Arith::Div, Value::Int(1), Value::Int(0))
                .unwrap_err()
                .code,
            Code::DivisionByZero
        );
        assert_eq!(
            arith(Arith::Mul, Value::Real(1e308), Value::Real(10.0))
                .unwrap_err()
                .code,
            Code::NumericOutOfRange
        );
    }

    #[test]
    fn casts() {
        assert_eq!(
            cast(Value::Text(" 42 ".into()), Type::Integer).unwrap(),
            Value::Int(42)
        );
        assert_eq!(
            cast(Value::Text("4x".into()), Type::Integer)
                .unwrap_err()
                .code,
            Code::InvalidTextRepresentation
        );
        assert_eq!(
            cast(Value::Text("nan".into()), Type::Real)
                .unwrap_err()
                .code,
            Code::InvalidTextRepresentation
        );
        assert_eq!(
            cast(Value::Text("inf".into()), Type::Real)
                .unwrap_err()
                .code,
            Code::InvalidTextRepresentation
        );
        assert_eq!(
            cast(Value::Real(2.5), Type::Integer).unwrap(),
            Value::Int(3)
        );
        assert_eq!(
            cast(Value::Real(1e19), Type::Integer).unwrap_err().code,
            Code::NumericOutOfRange
        );
        assert_eq!(
            cast(Value::Text("Yes".into()), Type::Boolean).unwrap(),
            Value::Bool(true)
        );
    }
}
