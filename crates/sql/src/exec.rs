//! Catalog, statement planning and the row-at-a-time reference executor.
//!
//! Every statement is atomic: all new rows are computed and all constraints checked before
//! the table is touched, so an error leaves the database exactly as it was.
use crate::ast::{self, Expr, JoinKind, SelectItem, Statement, TableConstraint};
use crate::bind::{contains_agg, output_name, BExpr, Binder, GroupCtx, Scope, ScopeCol, T};
use crate::error::{err, Code, Result, SqlError};
use crate::eval::{eval, truth, AggState};
use crate::parser::parse_statements;
use crate::value::{row_cmp, Type, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub ty: Type,
    pub not_null: bool,
}

#[derive(Clone, Debug)]
struct Unique {
    cols: Vec<usize>,
    primary: bool,
}

#[derive(Clone, Debug)]
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    uniques: Vec<Unique>,
    rows: BTreeMap<u64, Vec<Value>>,
    next: u64,
}

impl Table {
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }
    pub fn primary_key(&self) -> Option<Vec<&str>> {
        self.uniques.iter().find(|u| u.primary).map(|u| {
            u.cols
                .iter()
                .map(|&c| self.columns[c].name.as_str())
                .collect()
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rows {
    pub columns: Vec<String>,
    pub types: Vec<Type>,
    pub rows: Vec<Vec<Value>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Rows(Rows),
    Affected(u64),
    Done,
}

/// A statement whose text has been parsed and whose parameter types are fixed. It is re-bound
/// on every execution, so catalog changes are seen; a change that would alter its parameter
/// types is rejected.
#[derive(Clone, Debug)]
pub struct Prepared {
    stmt: Statement,
    pub param_types: Vec<Type>,
}

#[derive(Default)]
pub struct Database {
    tables: BTreeMap<String, Table>,
}

#[derive(Clone, Copy)]
enum OrderKey {
    Output(usize),
    Expr(usize),
}

struct BoundSelect {
    tables: Vec<(String, JoinKind, Option<BExpr>)>,
    filter: Option<BExpr>,
    group: Option<(Vec<BExpr>, Vec<crate::bind::AggCall>)>,
    having: Option<BExpr>,
    project: Vec<BExpr>,
    columns: Vec<(String, T)>,
    order_exprs: Vec<BExpr>,
    order: Vec<(OrderKey, bool, bool)>,
    distinct: bool,
    limit: Option<BExpr>,
    offset: Option<BExpr>,
}

enum Plan {
    Create(Table, bool),
    Drop(String, bool),
    Insert {
        table: String,
        rows: Vec<Vec<BExpr>>,
    },
    Update {
        table: String,
        sets: Vec<(usize, BExpr)>,
        filter: Option<BExpr>,
    },
    Delete {
        table: String,
        filter: Option<BExpr>,
    },
    Select(Box<BoundSelect>),
}

fn single(sql: &str) -> Result<Statement> {
    let mut v = parse_statements(sql)?;
    match v.len() {
        1 => Ok(v.pop().unwrap()),
        0 => err(Code::Syntax, "empty statement"),
        _ => err(
            Code::Syntax,
            "expected a single statement; use execute_batch for several",
        ),
    }
}

fn key_of(row: &[Value], cols: &[usize]) -> Option<Vec<Value>> {
    let k: Vec<Value> = cols.iter().map(|&c| row[c].clone()).collect();
    // NULLs are distinct from each other for uniqueness.
    if k.iter().any(Value::is_null) {
        None
    } else {
        Some(k)
    }
}

struct RowKey(Vec<Value>);
impl PartialEq for RowKey {
    fn eq(&self, o: &Self) -> bool {
        row_cmp(&self.0, &o.0) == Ordering::Equal
    }
}
impl Eq for RowKey {}
impl PartialOrd for RowKey {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for RowKey {
    fn cmp(&self, o: &Self) -> Ordering {
        row_cmp(&self.0, &o.0)
    }
}

fn check_rows<'a>(table: &Table, rows: impl Iterator<Item = &'a Vec<Value>>) -> Result<()> {
    let mut seen: Vec<BTreeSet<RowKey>> = table.uniques.iter().map(|_| BTreeSet::new()).collect();
    for row in rows {
        for (i, c) in table.columns.iter().enumerate() {
            if c.not_null && row[i].is_null() {
                return err(
                    Code::NotNullViolation,
                    format!("null value in column \"{}\" of relation \"{}\" violates not-null constraint", c.name, table.name),
                );
            }
        }
        for (u, set) in table.uniques.iter().zip(seen.iter_mut()) {
            if let Some(k) = key_of(row, &u.cols) {
                if !set.insert(RowKey(k)) {
                    let names: Vec<_> = u
                        .cols
                        .iter()
                        .map(|&c| table.columns[c].name.as_str())
                        .collect();
                    return err(
                        Code::UniqueViolation,
                        format!(
                            "duplicate key value violates unique constraint on {}({})",
                            table.name,
                            names.join(", ")
                        ),
                    );
                }
            }
        }
    }
    Ok(())
}

impl Database {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.get(name)
    }

    pub fn table_names(&self) -> Vec<String> {
        self.tables.keys().cloned().collect()
    }

    pub fn execute(&mut self, sql: &str) -> Result<Output> {
        let stmt = single(sql)?;
        let mut b = Binder::new(false);
        let plan = self.plan(&stmt, &mut b)?;
        b.finish()?;
        self.run(plan, &[])
    }

    /// Execute statements in order; each is atomic. Stops at the first error and reports how
    /// many statements completed before it.
    pub fn execute_batch(
        &mut self,
        sql: &str,
    ) -> std::result::Result<Vec<Output>, (usize, SqlError)> {
        let stmts = parse_statements(sql).map_err(|e| (0, e))?;
        let mut out = Vec::new();
        for s in &stmts {
            let mut b = Binder::new(false);
            let r = self.plan(s, &mut b).and_then(|p| {
                b.finish()?;
                self.run(p, &[])
            });
            match r {
                Ok(o) => out.push(o),
                Err(e) => return Err((out.len(), e)),
            }
        }
        Ok(out)
    }

    pub fn query(&mut self, sql: &str) -> Result<Rows> {
        match self.execute(sql)? {
            Output::Rows(r) => Ok(r),
            _ => err(Code::FeatureNotSupported, "statement does not return rows"),
        }
    }

    pub fn prepare(&self, sql: &str) -> Result<Prepared> {
        let stmt = single(sql)?;
        let mut b = Binder::new(true);
        self.plan(&stmt, &mut b)?;
        let param_types = b.finish()?;
        Ok(Prepared { stmt, param_types })
    }

    pub fn execute_prepared(&mut self, p: &Prepared, params: &[Value]) -> Result<Output> {
        if params.len() != p.param_types.len() {
            return err(
                Code::ParameterCount,
                format!(
                    "statement takes {} parameter(s), {} supplied",
                    p.param_types.len(),
                    params.len()
                ),
            );
        }
        let mut b = Binder::new(true);
        let plan = self.plan(&p.stmt, &mut b)?;
        if b.finish()? != p.param_types {
            return err(
                Code::FeatureNotSupported,
                "catalog change altered the prepared statement's parameter types",
            );
        }
        let mut values = Vec::with_capacity(params.len());
        for (i, (v, ty)) in params.iter().zip(&p.param_types).enumerate() {
            values.push(match (v, ty) {
                (Value::Null, _) => Value::Null,
                (Value::Int(x), Type::Real) => Value::Real(*x as f64),
                (Value::Real(r), _) if !r.is_finite() => {
                    return err(
                        Code::InvalidParameter,
                        format!("parameter ${}: non-finite REAL", i + 1),
                    )
                }
                (v, ty) if v.ty() == Some(*ty) => v.clone(),
                (v, ty) => {
                    return err(
                        Code::InvalidParameter,
                        format!(
                            "parameter ${}: expected {ty}, got {}",
                            i + 1,
                            v.ty().map_or("NULL".into(), |t| t.to_string())
                        ),
                    )
                }
            });
        }
        self.run(plan, &values)
    }

    fn get(&self, name: &str) -> Result<&Table> {
        self.tables.get(name).ok_or_else(|| {
            SqlError::new(
                Code::UndefinedTable,
                format!("relation \"{name}\" does not exist"),
            )
        })
    }

    fn table_scope(t: &Table, alias: &str) -> Vec<ScopeCol> {
        t.columns
            .iter()
            .map(|c| ScopeCol {
                table: alias.to_string(),
                name: c.name.clone(),
                ty: c.ty,
            })
            .collect()
    }

    fn plan(&self, stmt: &Statement, b: &mut Binder) -> Result<Plan> {
        match stmt {
            Statement::CreateTable {
                name,
                if_not_exists,
                columns,
                constraints,
            } => Ok(Plan::Create(
                self.plan_create(name, columns, constraints)?,
                *if_not_exists,
            )),
            Statement::DropTable { name, if_exists } => Ok(Plan::Drop(name.clone(), *if_exists)),
            Statement::Insert {
                table,
                columns,
                rows,
            } => {
                let t = self.get(table)?;
                let targets: Vec<usize> = match columns {
                    None => (0..t.columns.len()).collect(),
                    Some(cs) => {
                        let mut v = Vec::new();
                        for c in cs {
                            let Some(i) = t.columns.iter().position(|x| &x.name == c) else {
                                return err(
                                    Code::UndefinedColumn,
                                    format!(
                                        "column \"{c}\" of relation \"{table}\" does not exist"
                                    ),
                                );
                            };
                            if v.contains(&i) {
                                return err(
                                    Code::DuplicateColumn,
                                    format!("column \"{c}\" specified more than once"),
                                );
                            }
                            v.push(i);
                        }
                        v
                    }
                };
                let empty = Scope::default();
                let mut out = Vec::new();
                for row in rows {
                    if row.len() != targets.len() {
                        return err(
                            Code::Syntax,
                            format!(
                                "INSERT has {} expressions but {} target columns",
                                row.len(),
                                targets.len()
                            ),
                        );
                    }
                    let mut full = vec![BExpr::Const(Value::Null); t.columns.len()];
                    for (e, &i) in row.iter().zip(&targets) {
                        if contains_agg(e) {
                            return err(
                                Code::GroupingError,
                                "aggregate functions are not allowed in VALUES",
                            );
                        }
                        let col = &t.columns[i];
                        full[i] = b.bind_as(
                            e,
                            &empty,
                            None,
                            col.ty,
                            &format!("column \"{}\"", col.name),
                        )?;
                    }
                    out.push(full);
                }
                Ok(Plan::Insert {
                    table: table.clone(),
                    rows: out,
                })
            }
            Statement::Update {
                table,
                sets,
                filter,
            } => {
                let t = self.get(table)?;
                let scope = Scope {
                    cols: Self::table_scope(t, table),
                };
                let mut bound = Vec::new();
                for (c, e) in sets {
                    let Some(i) = t.columns.iter().position(|x| &x.name == c) else {
                        return err(
                            Code::UndefinedColumn,
                            format!("column \"{c}\" of relation \"{table}\" does not exist"),
                        );
                    };
                    if bound.iter().any(|(j, _)| *j == i) {
                        return err(
                            Code::DuplicateColumn,
                            format!("multiple assignments to column \"{c}\""),
                        );
                    }
                    bound.push((
                        i,
                        b.bind_as(e, &scope, None, t.columns[i].ty, &format!("column \"{c}\""))?,
                    ));
                }
                let filter = match filter {
                    Some(f) => Some(b.bind_as(f, &scope, None, Type::Boolean, "WHERE")?),
                    None => None,
                };
                Ok(Plan::Update {
                    table: table.clone(),
                    sets: bound,
                    filter,
                })
            }
            Statement::Delete { table, filter } => {
                let t = self.get(table)?;
                let scope = Scope {
                    cols: Self::table_scope(t, table),
                };
                let filter = match filter {
                    Some(f) => Some(b.bind_as(f, &scope, None, Type::Boolean, "WHERE")?),
                    None => None,
                };
                Ok(Plan::Delete {
                    table: table.clone(),
                    filter,
                })
            }
            Statement::Select(s) => Ok(Plan::Select(Box::new(self.plan_select(s, b)?))),
        }
    }

    fn plan_create(
        &self,
        name: &str,
        defs: &[ast::ColumnDef],
        constraints: &[TableConstraint],
    ) -> Result<Table> {
        let mut columns: Vec<Column> = Vec::new();
        let mut uniques: Vec<Unique> = Vec::new();
        for (i, d) in defs.iter().enumerate() {
            if columns.iter().any(|c| c.name == d.name) {
                return err(
                    Code::DuplicateColumn,
                    format!("column \"{}\" specified more than once", d.name),
                );
            }
            columns.push(Column {
                name: d.name.clone(),
                ty: d.ty,
                not_null: d.not_null,
            });
            if d.primary_key {
                uniques.push(Unique {
                    cols: vec![i],
                    primary: true,
                });
            } else if d.unique {
                uniques.push(Unique {
                    cols: vec![i],
                    primary: false,
                });
            }
        }
        if columns.is_empty() {
            return err(
                Code::InvalidTableDefinition,
                "a table needs at least one column",
            );
        }
        for c in constraints {
            let (names, primary) = match c {
                TableConstraint::PrimaryKey(n) => (n, true),
                TableConstraint::Unique(n) => (n, false),
            };
            let mut cols = Vec::new();
            for n in names {
                let Some(i) = columns.iter().position(|c| &c.name == n) else {
                    return err(
                        Code::UndefinedColumn,
                        format!("column \"{n}\" named in key does not exist"),
                    );
                };
                if cols.contains(&i) {
                    return err(
                        Code::DuplicateColumn,
                        format!("column \"{n}\" appears twice in key"),
                    );
                }
                cols.push(i);
            }
            uniques.push(Unique { cols, primary });
        }
        if uniques.iter().filter(|u| u.primary).count() > 1 {
            return err(
                Code::InvalidTableDefinition,
                format!("multiple primary keys for table \"{name}\" are not allowed"),
            );
        }
        for u in uniques.iter().filter(|u| u.primary) {
            for &c in &u.cols {
                columns[c].not_null = true;
            }
        }
        Ok(Table {
            name: name.to_string(),
            columns,
            uniques,
            rows: BTreeMap::new(),
            next: 0,
        })
    }

    fn plan_select(&self, s: &ast::Select, b: &mut Binder) -> Result<BoundSelect> {
        let mut scope = Scope::default();
        let mut tables = Vec::new();
        let mut aliases: Vec<String> = Vec::new();
        if let Some(from) = &s.from {
            let refs = std::iter::once((JoinKind::Cross, &from.base, None))
                .chain(from.joins.iter().map(|j| (j.kind, &j.table, j.on.as_ref())));
            for (kind, r, on) in refs {
                let t = self.get(&r.name)?;
                let alias = r.alias.clone().unwrap_or_else(|| r.name.clone());
                if aliases.contains(&alias) {
                    return err(
                        Code::DuplicateAlias,
                        format!("table name \"{alias}\" specified more than once"),
                    );
                }
                aliases.push(alias.clone());
                scope.cols.extend(Self::table_scope(t, &alias));
                let on = match on {
                    Some(e) => Some(b.bind_as(e, &scope, None, Type::Boolean, "JOIN ON")?),
                    None => None,
                };
                tables.push((r.name.clone(), kind, on));
            }
        }
        let filter = match &s.filter {
            Some(f) => Some(b.bind_as(f, &scope, None, Type::Boolean, "WHERE")?),
            None => None,
        };
        // Expand wildcards into column references.
        let mut items: Vec<(Expr, Option<String>)> = Vec::new();
        for it in &s.items {
            match it {
                SelectItem::Wildcard | SelectItem::QualifiedWildcard(_) => {
                    let want = if let SelectItem::QualifiedWildcard(t) = it {
                        if !aliases.contains(t) {
                            return err(
                                Code::UndefinedTable,
                                format!("missing FROM-clause entry for table \"{t}\""),
                            );
                        }
                        Some(t.clone())
                    } else {
                        if s.from.is_none() {
                            return err(
                                Code::Syntax,
                                "SELECT * with no tables specified is not valid",
                            );
                        }
                        None
                    };
                    for c in scope
                        .cols
                        .iter()
                        .filter(|c| want.as_ref().is_none_or(|t| &c.table == t))
                    {
                        items.push((
                            Expr::Column {
                                table: Some(c.table.clone()),
                                name: c.name.clone(),
                            },
                            None,
                        ));
                    }
                }
                SelectItem::Expr { expr, alias } => items.push((expr.clone(), alias.clone())),
            }
        }
        let grouped = !s.group_by.is_empty()
            || s.having.is_some()
            || items.iter().any(|(e, _)| contains_agg(e))
            || s.order_by.iter().any(|o| contains_agg(&o.expr));
        let mut group = if grouped {
            let mut keys = Vec::new();
            let mut key_types = Vec::new();
            for g in &s.group_by {
                if contains_agg(g) {
                    return err(
                        Code::GroupingError,
                        "aggregate functions are not allowed in GROUP BY",
                    );
                }
                let (k, t) = b.bind(g, &scope, None)?;
                keys.push(k);
                key_types.push(t);
            }
            Some(GroupCtx {
                keys,
                key_types,
                aggs: Vec::new(),
            })
        } else {
            None
        };
        let mut project = Vec::new();
        let mut columns = Vec::new();
        for (e, alias) in &items {
            let (p, t) = b.bind(e, &scope, group.as_mut())?;
            project.push(p);
            columns.push((alias.clone().unwrap_or_else(|| output_name(e)), t));
        }
        let having = match &s.having {
            Some(h) => Some(b.bind_as(h, &scope, group.as_mut(), Type::Boolean, "HAVING")?),
            None => None,
        };
        let mut order = Vec::new();
        let mut order_exprs = Vec::new();
        for o in &s.order_by {
            let key = match &o.expr {
                Expr::Literal(ast::Literal::Int(n)) => {
                    if *n < 1 || *n as usize > project.len() {
                        return err(
                            Code::InvalidOrderBy,
                            format!("ORDER BY position {n} is not in select list"),
                        );
                    }
                    OrderKey::Output(*n as usize - 1)
                }
                Expr::Column { table: None, name } if columns.iter().any(|(c, _)| c == name) => {
                    let hits: Vec<usize> = columns
                        .iter()
                        .enumerate()
                        .filter(|(_, (c, _))| c == name)
                        .map(|(i, _)| i)
                        .collect();
                    if hits.len() > 1 {
                        return err(
                            Code::AmbiguousColumn,
                            format!("ORDER BY \"{name}\" is ambiguous"),
                        );
                    }
                    OrderKey::Output(hits[0])
                }
                e => {
                    let (x, _) = b.bind(e, &scope, group.as_mut())?;
                    if let Some(i) = project.iter().position(|p| *p == x) {
                        OrderKey::Output(i)
                    } else if s.distinct {
                        return err(
                            Code::InvalidOrderBy,
                            "for SELECT DISTINCT, ORDER BY expressions must appear in select list",
                        );
                    } else {
                        order_exprs.push(x);
                        OrderKey::Expr(order_exprs.len() - 1)
                    }
                }
            };
            order.push((key, o.desc, o.nulls_first.unwrap_or(o.desc)));
        }
        let empty = Scope::default();
        let mut bound_limit = |e: &Option<Expr>, what: &str| -> Result<Option<BExpr>> {
            match e {
                Some(e) => Ok(Some(b.bind_as(e, &empty, None, Type::Integer, what)?)),
                None => Ok(None),
            }
        };
        let limit = bound_limit(&s.limit, "LIMIT")?;
        let offset = bound_limit(&s.offset, "OFFSET")?;
        let columns = columns
            .into_iter()
            .map(|(n, t)| match t {
                T::Param(p) => (n, b.params[p].map_or(t, T::Known)),
                other => (n, other),
            })
            .collect();
        Ok(BoundSelect {
            tables,
            filter,
            group: group.map(|g| (g.keys, g.aggs)),
            having,
            project,
            columns,
            order_exprs,
            order,
            distinct: s.distinct,
            limit,
            offset,
        })
    }

    fn matching(&self, table: &str, filter: &Option<BExpr>, params: &[Value]) -> Result<Vec<u64>> {
        let t = self.get(table)?;
        let mut ids = Vec::new();
        for (id, row) in &t.rows {
            let keep = match filter {
                Some(f) => truth(&eval(f, row, params)?) == Some(true),
                None => true,
            };
            if keep {
                ids.push(*id);
            }
        }
        Ok(ids)
    }

    fn run(&mut self, plan: Plan, params: &[Value]) -> Result<Output> {
        match plan {
            Plan::Create(t, if_not_exists) => {
                if self.tables.contains_key(&t.name) {
                    if if_not_exists {
                        return Ok(Output::Done);
                    }
                    return err(
                        Code::DuplicateTable,
                        format!("relation \"{}\" already exists", t.name),
                    );
                }
                self.tables.insert(t.name.clone(), t);
                Ok(Output::Done)
            }
            Plan::Drop(name, if_exists) => {
                if self.tables.remove(&name).is_none() && !if_exists {
                    return err(
                        Code::UndefinedTable,
                        format!("table \"{name}\" does not exist"),
                    );
                }
                Ok(Output::Done)
            }
            Plan::Insert { table, rows } => {
                let mut new = Vec::with_capacity(rows.len());
                for r in &rows {
                    new.push(
                        r.iter()
                            .map(|e| eval(e, &[], params))
                            .collect::<Result<Vec<_>>>()?,
                    );
                }
                let t = self.get(&table)?;
                check_rows(t, t.rows.values().chain(new.iter()))?;
                let t = self.tables.get_mut(&table).unwrap();
                let n = new.len() as u64;
                for row in new {
                    t.rows.insert(t.next, row);
                    t.next += 1;
                }
                Ok(Output::Affected(n))
            }
            Plan::Update {
                table,
                sets,
                filter,
            } => {
                let ids = self.matching(&table, &filter, params)?;
                let t = self.get(&table)?;
                let mut changed = BTreeMap::new();
                for id in &ids {
                    let old = &t.rows[id];
                    let mut row = old.clone();
                    for (i, e) in &sets {
                        row[*i] = eval(e, old, params)?;
                    }
                    changed.insert(*id, row);
                }
                check_rows(t, t.rows.iter().map(|(id, r)| changed.get(id).unwrap_or(r)))?;
                let t = self.tables.get_mut(&table).unwrap();
                let n = changed.len() as u64;
                for (id, row) in changed {
                    t.rows.insert(id, row);
                }
                Ok(Output::Affected(n))
            }
            Plan::Delete { table, filter } => {
                let ids = self.matching(&table, &filter, params)?;
                let t = self.tables.get_mut(&table).unwrap();
                for id in &ids {
                    t.rows.remove(id);
                }
                Ok(Output::Affected(ids.len() as u64))
            }
            Plan::Select(s) => Ok(Output::Rows(self.run_select(&s, params)?)),
        }
    }

    fn run_select(&self, s: &BoundSelect, params: &[Value]) -> Result<Rows> {
        // FROM: nested-loop joins over the concatenated row.
        let mut rows: Vec<Vec<Value>> = vec![vec![]];
        for (name, kind, on) in &s.tables {
            let t = self.get(name)?;
            let mut next = Vec::new();
            for left in &rows {
                let mut matched = false;
                for right in t.rows.values() {
                    let mut r = left.clone();
                    r.extend(right.iter().cloned());
                    let keep = match on {
                        Some(c) => truth(&eval(c, &r, params)?) == Some(true),
                        None => true,
                    };
                    if keep {
                        matched = true;
                        next.push(r);
                    }
                }
                if *kind == JoinKind::Left && !matched {
                    let mut r = left.clone();
                    r.extend(std::iter::repeat_n(Value::Null, t.columns.len()));
                    next.push(r);
                }
            }
            rows = next;
        }
        if let Some(f) = &s.filter {
            let mut kept = Vec::new();
            for r in rows {
                if truth(&eval(f, &r, params)?) == Some(true) {
                    kept.push(r);
                }
            }
            rows = kept;
        }
        if let Some((keys, aggs)) = &s.group {
            let mut groups: BTreeMap<RowKey, Vec<AggState>> = BTreeMap::new();
            for r in &rows {
                let k = keys
                    .iter()
                    .map(|k| eval(k, r, params))
                    .collect::<Result<Vec<_>>>()?;
                let states = groups
                    .entry(RowKey(k))
                    .or_insert_with(|| aggs.iter().map(AggState::new).collect());
                for (st, call) in states.iter_mut().zip(aggs) {
                    st.update(call, r, params)?;
                }
            }
            if groups.is_empty() && keys.is_empty() {
                groups.insert(RowKey(vec![]), aggs.iter().map(AggState::new).collect());
            }
            let mut out = Vec::new();
            for (k, states) in groups {
                let mut row = k.0;
                for (st, call) in states.into_iter().zip(aggs) {
                    row.push(st.finish(call)?);
                }
                if let Some(h) = &s.having {
                    if truth(&eval(h, &row, params)?) != Some(true) {
                        continue;
                    }
                }
                out.push(row);
            }
            rows = out;
        }
        // Project, computing sort keys against the same input row.
        let mut produced: Vec<(Vec<Value>, Vec<Value>)> = Vec::with_capacity(rows.len());
        for r in &rows {
            let out = s
                .project
                .iter()
                .map(|e| eval(e, r, params))
                .collect::<Result<Vec<_>>>()?;
            let extra = s
                .order_exprs
                .iter()
                .map(|e| eval(e, r, params))
                .collect::<Result<Vec<_>>>()?;
            produced.push((out, extra));
        }
        if s.distinct {
            let mut seen = BTreeSet::new();
            produced.retain(|(out, _)| seen.insert(RowKey(out.clone())));
        }
        if !s.order.is_empty() {
            produced.sort_by(|(oa, ea), (ob, eb)| {
                for &(key, desc, nulls_first) in &s.order {
                    let (x, y) = match key {
                        OrderKey::Output(i) => (&oa[i], &ob[i]),
                        OrderKey::Expr(i) => (&ea[i], &eb[i]),
                    };
                    let o = match (x.is_null(), y.is_null()) {
                        (true, true) => Ordering::Equal,
                        (true, false) => {
                            if nulls_first {
                                Ordering::Less
                            } else {
                                Ordering::Greater
                            }
                        }
                        (false, true) => {
                            if nulls_first {
                                Ordering::Greater
                            } else {
                                Ordering::Less
                            }
                        }
                        _ => {
                            let o = x.total_cmp(y);
                            if desc {
                                o.reverse()
                            } else {
                                o
                            }
                        }
                    };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                Ordering::Equal
            });
        }
        let bound = |e: &Option<BExpr>, what: &str| -> Result<Option<usize>> {
            match e {
                None => Ok(None),
                Some(e) => match eval(e, &[], params)? {
                    Value::Null => Ok(None),
                    Value::Int(n) if n >= 0 => Ok(Some(usize::try_from(n).unwrap_or(usize::MAX))),
                    v => err(
                        Code::InvalidLimit,
                        format!("{what} must not be negative, got {v}"),
                    ),
                },
            }
        };
        let offset = bound(&s.offset, "OFFSET")?.unwrap_or(0);
        let limit = bound(&s.limit, "LIMIT")?;
        let rows: Vec<Vec<Value>> = produced
            .into_iter()
            .skip(offset)
            .take(limit.unwrap_or(usize::MAX))
            .map(|(o, _)| o)
            .collect();
        let mut types = Vec::new();
        for (_, t) in &s.columns {
            types.push(match t {
                T::Known(t) => *t,
                T::Null => Type::Text,
                T::Param(_) => {
                    return err(
                        Code::IndeterminateParameter,
                        "could not determine data type of a parameter",
                    )
                }
            });
        }
        Ok(Rows {
            columns: s.columns.iter().map(|(n, _)| n.clone()).collect(),
            types,
            rows,
        })
    }
}
