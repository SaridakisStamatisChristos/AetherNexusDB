//! Recursive-descent parser. Expression nesting is bounded by `MAX_DEPTH` while the tree is
//! built, so no later recursive pass (binding, evaluation, drop) can exhaust the stack.
use crate::ast::*;
use crate::error::{err, Code, Result};
use crate::lexer::{lex, Tok, Token};
use crate::value::Type;

pub const MAX_DEPTH: usize = 64;

const RESERVED: &[&str] = &[
    "select",
    "from",
    "where",
    "group",
    "by",
    "having",
    "order",
    "limit",
    "offset",
    "join",
    "inner",
    "left",
    "outer",
    "cross",
    "on",
    "and",
    "or",
    "not",
    "is",
    "null",
    "true",
    "false",
    "as",
    "distinct",
    "all",
    "between",
    "in",
    "like",
    "case",
    "when",
    "then",
    "else",
    "end",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "table",
    "drop",
    "primary",
    "key",
    "unique",
    "if",
    "exists",
    "asc",
    "desc",
    "nulls",
    "first",
    "last",
    "cast",
    "escape",
    "union",
    "intersect",
    "except",
    "right",
    "full",
    "natural",
    "using",
    "with",
    "returning",
];

pub fn parse_statements(sql: &str) -> Result<Vec<Statement>> {
    let mut p = Parser {
        toks: lex(sql)?,
        i: 0,
        open: 0,
    };
    let mut out = Vec::new();
    loop {
        while p.eat_sym(";") {}
        if p.peek() == &Tok::Eof {
            return Ok(out);
        }
        out.push(p.statement()?);
        if !p.eat_sym(";") && p.peek() != &Tok::Eof {
            return p.unexpected("end of statement");
        }
    }
}

type P = (Expr, usize);

struct Parser {
    toks: Vec<Token>,
    i: usize,
    open: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.i].tok
    }
    fn peek_at(&self, n: usize) -> &Tok {
        &self.toks[(self.i + n).min(self.toks.len() - 1)].tok
    }
    fn bump(&mut self) -> Tok {
        let t = self.toks[self.i].tok.clone();
        if self.i < self.toks.len() - 1 {
            self.i += 1;
        }
        t
    }
    fn unexpected<T>(&self, wanted: &str) -> Result<T> {
        let t = &self.toks[self.i];
        let found = match &t.tok {
            Tok::Eof => "end of input".to_string(),
            other => format!("{other:?}"),
        };
        err(
            Code::Syntax,
            format!("expected {wanted}, found {found} at {}", t.pos),
        )
    }
    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Word(w) if w == kw)
    }
    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.is_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn expect_kw(&mut self, kw: &str) -> Result<()> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            self.unexpected(&kw.to_ascii_uppercase())
        }
    }
    fn eat_sym(&mut self, s: &str) -> bool {
        if matches!(self.peek(), Tok::Sym(x) if *x == s) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn expect_sym(&mut self, s: &str) -> Result<()> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            self.unexpected(&format!("'{s}'"))
        }
    }
    fn ident(&mut self) -> Result<String> {
        match self.peek().clone() {
            Tok::Word(w) if !RESERVED.contains(&w.as_str()) => {
                self.bump();
                Ok(w)
            }
            Tok::Quoted(q) => {
                self.bump();
                Ok(q)
            }
            _ => self.unexpected("identifier"),
        }
    }
    fn is_ident_start(&self) -> bool {
        match self.peek() {
            Tok::Word(w) => !RESERVED.contains(&w.as_str()),
            Tok::Quoted(_) => true,
            _ => false,
        }
    }
    fn comma_list<T>(&mut self, mut f: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let mut v = vec![f(self)?];
        while self.eat_sym(",") {
            v.push(f(self)?);
        }
        Ok(v)
    }

    fn statement(&mut self) -> Result<Statement> {
        match self.peek() {
            Tok::Word(w) => match w.as_str() {
                "select" => Ok(Statement::Select(Box::new(self.select()?))),
                "create" => self.create(),
                "drop" => self.drop_table(),
                "insert" => self.insert(),
                "update" => self.update(),
                "delete" => self.delete(),
                "with" | "alter" | "begin" | "commit" | "rollback" | "explain" | "union" => err(
                    Code::FeatureNotSupported,
                    format!("{} is not supported", w.to_ascii_uppercase()),
                ),
                _ => self.unexpected("statement"),
            },
            _ => self.unexpected("statement"),
        }
    }

    fn type_name(&mut self) -> Result<Type> {
        let Tok::Word(w) = self.peek().clone() else {
            return self.unexpected("type name");
        };
        let ty = match w.as_str() {
            "integer" | "int" | "bigint" | "int8" => Type::Integer,
            "real" | "double" | "float" | "float8" => Type::Real,
            "text" | "varchar" => Type::Text,
            "boolean" | "bool" => Type::Boolean,
            _ => {
                return err(
                    Code::FeatureNotSupported,
                    format!("type {w} is not supported"),
                )
            }
        };
        self.bump();
        if w == "double" {
            self.eat_kw("precision");
        }
        Ok(ty)
    }

    fn create(&mut self) -> Result<Statement> {
        self.expect_kw("create")?;
        if !self.is_kw("table") {
            return err(Code::FeatureNotSupported, "only CREATE TABLE is supported");
        }
        self.bump();
        let if_not_exists = if self.eat_kw("if") {
            self.expect_kw("not")?;
            self.expect_kw("exists")?;
            true
        } else {
            false
        };
        let name = self.ident()?;
        self.expect_sym("(")?;
        let mut columns = Vec::new();
        let mut constraints = Vec::new();
        loop {
            if self.eat_kw("primary") {
                self.expect_kw("key")?;
                constraints.push(TableConstraint::PrimaryKey(self.column_list()?));
            } else if self.eat_kw("unique") {
                constraints.push(TableConstraint::Unique(self.column_list()?));
            } else {
                let name = self.ident()?;
                let ty = self.type_name()?;
                let mut c = ColumnDef {
                    name,
                    ty,
                    not_null: false,
                    primary_key: false,
                    unique: false,
                };
                loop {
                    if self.eat_kw("not") {
                        self.expect_kw("null")?;
                        c.not_null = true;
                    } else if self.eat_kw("null") {
                    } else if self.eat_kw("primary") {
                        self.expect_kw("key")?;
                        c.primary_key = true;
                    } else if self.eat_kw("unique") {
                        c.unique = true;
                    } else if self.is_kw("default")
                        || self.is_kw("references")
                        || self.is_kw("check")
                    {
                        return err(
                            Code::FeatureNotSupported,
                            "DEFAULT, REFERENCES and CHECK are not supported",
                        );
                    } else {
                        break;
                    }
                }
                columns.push(c);
            }
            if !self.eat_sym(",") {
                break;
            }
        }
        self.expect_sym(")")?;
        Ok(Statement::CreateTable {
            name,
            if_not_exists,
            columns,
            constraints,
        })
    }

    fn column_list(&mut self) -> Result<Vec<String>> {
        self.expect_sym("(")?;
        let v = self.comma_list(|p| p.ident())?;
        self.expect_sym(")")?;
        Ok(v)
    }

    fn drop_table(&mut self) -> Result<Statement> {
        self.expect_kw("drop")?;
        self.expect_kw("table")?;
        let if_exists = if self.eat_kw("if") {
            self.expect_kw("exists")?;
            true
        } else {
            false
        };
        Ok(Statement::DropTable {
            name: self.ident()?,
            if_exists,
        })
    }

    fn insert(&mut self) -> Result<Statement> {
        self.expect_kw("insert")?;
        self.expect_kw("into")?;
        let table = self.ident()?;
        let columns = if matches!(self.peek(), Tok::Sym("(")) {
            Some(self.column_list()?)
        } else {
            None
        };
        if self.is_kw("select") {
            return err(
                Code::FeatureNotSupported,
                "INSERT ... SELECT is not supported",
            );
        }
        self.expect_kw("values")?;
        let rows = self.comma_list(|p| {
            p.expect_sym("(")?;
            let v = p.comma_list(|p| p.expr())?;
            p.expect_sym(")")?;
            Ok(v)
        })?;
        Ok(Statement::Insert {
            table,
            columns,
            rows,
        })
    }

    fn update(&mut self) -> Result<Statement> {
        self.expect_kw("update")?;
        let table = self.ident()?;
        self.expect_kw("set")?;
        let sets = self.comma_list(|p| {
            let c = p.ident()?;
            p.expect_sym("=")?;
            Ok((c, p.expr()?))
        })?;
        let filter = if self.eat_kw("where") {
            Some(self.expr()?)
        } else {
            None
        };
        Ok(Statement::Update {
            table,
            sets,
            filter,
        })
    }

    fn delete(&mut self) -> Result<Statement> {
        self.expect_kw("delete")?;
        self.expect_kw("from")?;
        let table = self.ident()?;
        let filter = if self.eat_kw("where") {
            Some(self.expr()?)
        } else {
            None
        };
        Ok(Statement::Delete { table, filter })
    }

    fn table_ref(&mut self) -> Result<TableRef> {
        let name = self.ident()?;
        let alias = if self.eat_kw("as") || self.is_ident_start() {
            Some(self.ident()?)
        } else {
            None
        };
        Ok(TableRef { name, alias })
    }

    fn select(&mut self) -> Result<Select> {
        self.expect_kw("select")?;
        let distinct = self.eat_kw("distinct");
        if !distinct {
            self.eat_kw("all");
        }
        let items = self.comma_list(|p| {
            if p.eat_sym("*") {
                return Ok(SelectItem::Wildcard);
            }
            if p.is_ident_start()
                && matches!(p.peek_at(1), Tok::Sym("."))
                && matches!(p.peek_at(2), Tok::Sym("*"))
            {
                let t = p.ident()?;
                p.bump();
                p.bump();
                return Ok(SelectItem::QualifiedWildcard(t));
            }
            let expr = p.expr()?;
            let alias = if p.eat_kw("as") || p.is_ident_start() {
                Some(p.ident()?)
            } else {
                None
            };
            Ok(SelectItem::Expr { expr, alias })
        })?;
        let from = if self.eat_kw("from") {
            let base = self.table_ref()?;
            let mut joins = Vec::new();
            loop {
                let kind = if self.eat_sym(",") {
                    JoinKind::Cross
                } else if self.eat_kw("cross") {
                    self.expect_kw("join")?;
                    JoinKind::Cross
                } else if self.eat_kw("left") {
                    self.eat_kw("outer");
                    self.expect_kw("join")?;
                    JoinKind::Left
                } else if self.eat_kw("inner") {
                    self.expect_kw("join")?;
                    JoinKind::Inner
                } else if self.eat_kw("join") {
                    JoinKind::Inner
                } else if self.is_kw("right") || self.is_kw("full") || self.is_kw("natural") {
                    return err(
                        Code::FeatureNotSupported,
                        "RIGHT, FULL and NATURAL joins are not supported",
                    );
                } else {
                    break;
                };
                let table = self.table_ref()?;
                let on = if kind == JoinKind::Cross {
                    None
                } else {
                    self.expect_kw("on")?;
                    Some(self.expr()?)
                };
                joins.push(Join { kind, table, on });
            }
            Some(From { base, joins })
        } else {
            None
        };
        let filter = if self.eat_kw("where") {
            Some(self.expr()?)
        } else {
            None
        };
        let group_by = if self.eat_kw("group") {
            self.expect_kw("by")?;
            self.comma_list(|p| p.expr())?
        } else {
            Vec::new()
        };
        let having = if self.eat_kw("having") {
            Some(self.expr()?)
        } else {
            None
        };
        let order_by = if self.eat_kw("order") {
            self.expect_kw("by")?;
            self.comma_list(|p| {
                let expr = p.expr()?;
                let desc = if p.eat_kw("desc") {
                    true
                } else {
                    p.eat_kw("asc");
                    false
                };
                let nulls_first = if p.eat_kw("nulls") {
                    if p.eat_kw("first") {
                        Some(true)
                    } else {
                        p.expect_kw("last")?;
                        Some(false)
                    }
                } else {
                    None
                };
                Ok(OrderItem {
                    expr,
                    desc,
                    nulls_first,
                })
            })?
        } else {
            Vec::new()
        };
        let mut limit = None;
        let mut offset = None;
        loop {
            if limit.is_none() && self.eat_kw("limit") {
                limit = Some(self.expr()?);
            } else if offset.is_none() && self.eat_kw("offset") {
                offset = Some(self.expr()?);
            } else {
                break;
            }
        }
        if self.is_kw("union") || self.is_kw("intersect") || self.is_kw("except") {
            return err(
                Code::FeatureNotSupported,
                "set operations are not supported",
            );
        }
        Ok(Select {
            distinct,
            items,
            from,
            filter,
            group_by,
            having,
            order_by,
            limit,
            offset,
        })
    }

    // ---------- expressions (precedence climbing) ----------
    //
    // Binding powers, loosest first: OR 1, AND 2, NOT (prefix) 3, comparison / IS / BETWEEN /
    // IN / LIKE 4 (non-associative), || 5, + - 6, * / % 7, unary minus 8. Each nesting level
    // costs two or three stack frames, and every entry to `expr_bp` is counted against
    // MAX_DEPTH, so recursion is bounded independently of the input.

    pub fn expr(&mut self) -> Result<Expr> {
        Ok(self.expr_bp(0)?.0)
    }

    fn deeper(d: usize) -> Result<usize> {
        if d >= MAX_DEPTH {
            err(
                Code::TooComplex,
                format!("expression nesting exceeds {MAX_DEPTH}"),
            )
        } else {
            Ok(d + 1)
        }
    }

    fn binary(op: BinaryOp, l: P, r: P) -> Result<P> {
        let d = Self::deeper(l.1.max(r.1))?;
        Ok((
            Expr::Binary {
                op,
                left: Box::new(l.0),
                right: Box::new(r.0),
            },
            d,
        ))
    }

    fn infix_power(&self) -> Option<u8> {
        Some(match self.peek() {
            Tok::Word(w) => match w.as_str() {
                "or" => 1,
                "and" => 2,
                "is" | "between" | "in" | "like" => 4,
                "not" if matches!(self.peek_at(1), Tok::Word(x) if x == "between" || x == "in" || x == "like") => {
                    4
                }
                _ => return None,
            },
            Tok::Sym("=" | "<>" | "!=" | "<" | "<=" | ">" | ">=") => 4,
            Tok::Sym("||") => 5,
            Tok::Sym("+" | "-") => 6,
            Tok::Sym("*" | "/" | "%") => 7,
            _ => return None,
        })
    }

    fn expr_bp(&mut self, min: u8) -> Result<P> {
        self.parens_open()?;
        let r = self.expr_bp_inner(min);
        self.parens_close();
        r
    }

    fn expr_bp_inner(&mut self, min: u8) -> Result<P> {
        let mut lhs = if self.eat_kw("not") {
            let (e, d) = self.expr_bp(3)?;
            (
                Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(e),
                },
                Self::deeper(d)?,
            )
        } else if self.eat_sym("-") {
            if let Tok::Int(s) = self.peek().clone() {
                // Fold "-<int literal>" so i64::MIN is expressible.
                self.bump();
                match format!("-{s}").parse::<i64>() {
                    Ok(v) => (Expr::Literal(Literal::Int(v)), 1),
                    Err(_) => {
                        return err(
                            Code::NumericOutOfRange,
                            format!("integer literal -{s} out of range"),
                        )
                    }
                }
            } else {
                let (e, d) = self.expr_bp(8)?;
                (
                    Expr::Unary {
                        op: UnaryOp::Neg,
                        expr: Box::new(e),
                    },
                    Self::deeper(d)?,
                )
            }
        } else if self.eat_sym("+") {
            self.expr_bp(8)?
        } else {
            self.primary()?
        };
        let mut compared = false;
        while let Some(bp) = self.infix_power() {
            if bp < min {
                break;
            }
            if bp == 4 {
                if compared {
                    return self.unexpected("end of comparison (comparisons do not chain)");
                }
                compared = true;
                lhs = self.predicate(lhs)?;
                continue;
            }
            let op = match self.bump() {
                Tok::Word(w) if w == "or" => BinaryOp::Or,
                Tok::Word(w) if w == "and" => BinaryOp::And,
                Tok::Sym("||") => BinaryOp::Concat,
                Tok::Sym("+") => BinaryOp::Add,
                Tok::Sym("-") => BinaryOp::Sub,
                Tok::Sym("*") => BinaryOp::Mul,
                Tok::Sym("/") => BinaryOp::Div,
                _ => BinaryOp::Mod,
            };
            if bp < 4 {
                compared = false;
            }
            let rhs = self.expr_bp(bp + 1)?;
            lhs = Self::binary(op, lhs, rhs)?;
        }
        Ok(lhs)
    }

    /// Comparison and predicate operators at binding power 4; operands bind at 5.
    fn predicate(&mut self, l: P) -> Result<P> {
        let cmp = match self.peek() {
            Tok::Sym("=") => Some(BinaryOp::Eq),
            Tok::Sym("<>") | Tok::Sym("!=") => Some(BinaryOp::Ne),
            Tok::Sym("<") => Some(BinaryOp::Lt),
            Tok::Sym("<=") => Some(BinaryOp::Le),
            Tok::Sym(">") => Some(BinaryOp::Gt),
            Tok::Sym(">=") => Some(BinaryOp::Ge),
            _ => None,
        };
        if let Some(op) = cmp {
            self.bump();
            let r = self.expr_bp(5)?;
            return Self::binary(op, l, r);
        }
        if self.eat_kw("is") {
            let negated = self.eat_kw("not");
            self.expect_kw("null")?;
            let d = Self::deeper(l.1)?;
            return Ok((
                Expr::IsNull {
                    expr: Box::new(l.0),
                    negated,
                },
                d,
            ));
        }
        let negated = self.eat_kw("not");
        if self.eat_kw("between") {
            let lo = self.expr_bp(5)?;
            self.expect_kw("and")?;
            let hi = self.expr_bp(5)?;
            let d = Self::deeper(l.1.max(lo.1).max(hi.1))?;
            let (expr, low, high) = (Box::new(l.0), Box::new(lo.0), Box::new(hi.0));
            return Ok((
                Expr::Between {
                    expr,
                    low,
                    high,
                    negated,
                },
                d,
            ));
        }
        if self.eat_kw("in") {
            self.expect_sym("(")?;
            if self.is_kw("select") {
                return err(Code::FeatureNotSupported, "subqueries are not supported");
            }
            let mut d = l.1;
            let list = self.comma_list(|p| {
                let e = p.expr_bp(5)?;
                d = d.max(e.1);
                Ok(e.0)
            })?;
            self.expect_sym(")")?;
            return Ok((
                Expr::InList {
                    expr: Box::new(l.0),
                    list,
                    negated,
                },
                Self::deeper(d)?,
            ));
        }
        self.expect_kw("like")?;
        let r = self.expr_bp(5)?;
        if self.is_kw("escape") {
            return err(
                Code::FeatureNotSupported,
                "LIKE ... ESCAPE is not supported",
            );
        }
        let d = Self::deeper(l.1.max(r.1))?;
        Ok((
            Expr::Like {
                expr: Box::new(l.0),
                pattern: Box::new(r.0),
                negated,
            },
            d,
        ))
    }

    fn primary(&mut self) -> Result<P> {
        let lit = |l| Ok((Expr::Literal(l), 1));
        match self.peek().clone() {
            Tok::Int(s) => {
                self.bump();
                match s.parse::<i64>() {
                    Ok(v) => lit(Literal::Int(v)),
                    Err(_) => err(
                        Code::NumericOutOfRange,
                        format!("integer literal {s} out of range"),
                    ),
                }
            }
            Tok::Float(s) => {
                self.bump();
                match s.parse::<f64>() {
                    Ok(v) if v.is_finite() => lit(Literal::Real(v)),
                    _ => err(
                        Code::NumericOutOfRange,
                        format!("numeric literal {s} out of range"),
                    ),
                }
            }
            Tok::Str(s) => {
                self.bump();
                lit(Literal::Text(s))
            }
            Tok::Param(n) => {
                self.bump();
                Ok((Expr::Param(n), 1))
            }
            Tok::Sym("(") => {
                self.bump();
                if self.is_kw("select") {
                    return err(Code::FeatureNotSupported, "subqueries are not supported");
                }
                let (e, d) = self.sub_expr_guarded()?;
                self.expect_sym(")")?;
                Ok((e, d))
            }
            Tok::Word(w) => match w.as_str() {
                "null" => {
                    self.bump();
                    lit(Literal::Null)
                }
                "true" | "false" => {
                    self.bump();
                    lit(Literal::Bool(w == "true"))
                }
                "cast" => {
                    self.bump();
                    self.expect_sym("(")?;
                    let (e, d) = self.sub_expr_guarded()?;
                    self.expect_kw("as")?;
                    let ty = self.type_name()?;
                    self.expect_sym(")")?;
                    Ok((
                        Expr::Cast {
                            expr: Box::new(e),
                            ty,
                        },
                        Self::deeper(d)?,
                    ))
                }
                "case" => self.case(),
                "exists" => err(Code::FeatureNotSupported, "subqueries are not supported"),
                _ => self.column_or_call(),
            },
            Tok::Quoted(_) => self.column_or_call(),
            _ => self.unexpected("expression"),
        }
    }

    fn sub_expr_guarded(&mut self) -> Result<P> {
        let (e, d) = self.expr_bp(0)?;
        Ok((e, Self::deeper(d)?))
    }

    fn case(&mut self) -> Result<P> {
        self.expect_kw("case")?;
        let mut d = 0;
        let operand = if self.is_kw("when") {
            None
        } else {
            let (e, ed) = self.sub_expr_guarded()?;
            d = d.max(ed);
            Some(Box::new(e))
        };
        let mut whens = Vec::new();
        while self.eat_kw("when") {
            let (c, cd) = self.sub_expr_guarded()?;
            self.expect_kw("then")?;
            let (r, rd) = self.sub_expr_guarded()?;
            d = d.max(cd).max(rd);
            whens.push((c, r));
        }
        if whens.is_empty() {
            return self.unexpected("WHEN");
        }
        let otherwise = if self.eat_kw("else") {
            let (e, ed) = self.sub_expr_guarded()?;
            d = d.max(ed);
            Some(Box::new(e))
        } else {
            None
        };
        self.expect_kw("end")?;
        Ok((
            Expr::Case {
                operand,
                whens,
                otherwise,
            },
            Self::deeper(d)?,
        ))
    }

    fn column_or_call(&mut self) -> Result<P> {
        let name = self.ident()?;
        if self.eat_sym("(") {
            let name = name.to_ascii_lowercase();
            if self.eat_sym("*") {
                self.expect_sym(")")?;
                return Ok((
                    Expr::Func {
                        name,
                        args: vec![],
                        star: true,
                        distinct: false,
                    },
                    1,
                ));
            }
            let distinct = self.eat_kw("distinct");
            let mut d = 0;
            let args = if matches!(self.peek(), Tok::Sym(")")) {
                vec![]
            } else {
                self.comma_list(|p| {
                    let (e, ed) = p.sub_expr_guarded()?;
                    d = d.max(ed);
                    Ok(e)
                })?
            };
            self.expect_sym(")")?;
            return Ok((
                Expr::Func {
                    name,
                    args,
                    star: false,
                    distinct,
                },
                Self::deeper(d)?,
            ));
        }
        if self.eat_sym(".") {
            let col = self.ident()?;
            return Ok((
                Expr::Column {
                    table: Some(name),
                    name: col,
                },
                1,
            ));
        }
        Ok((Expr::Column { table: None, name }, 1))
    }

    fn parens_open(&mut self) -> Result<()> {
        if self.open >= MAX_DEPTH {
            return err(
                Code::TooComplex,
                format!("expression nesting exceeds {MAX_DEPTH}"),
            );
        }
        self.open += 1;
        Ok(())
    }
    fn parens_close(&mut self) {
        self.open -= 1;
    }
}
