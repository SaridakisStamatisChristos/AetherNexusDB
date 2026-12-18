//! Differential testing against SQLite (bundled, test-only) on the subset where both engines
//! define the same semantics: no division by zero, no integer overflow, ASCII lower-case text
//! (SQLite's LIKE is case-insensitive), explicit NULLS FIRST/LAST, and BOOLEAN compared as 0/1.
//! Every query and statement is checked; any disagreement or error fails with seed and SQL.
use nexus_sql::{Database, Output, Value};
use rusqlite::types::ValueRef;
use std::cmp::Ordering;

/// Seeds that once found a bug are kept here permanently.
const REGRESSION_SEEDS: &[u64] = &[];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len() as u64) as usize]
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

const TEXTS: &[&str] = &["''", "'a'", "'ab'", "'b'", "'ba'", "'abc'", "'c'"];
const PATTERNS: &[&str] = &["'a%'", "'%b'", "'_'", "'%'", "'a_c'", "'%a%'", "'b_'", "''"];

struct Gen {
    r: Rng,
    ints: Vec<&'static str>,
    texts: Vec<&'static str>,
    reals: Vec<&'static str>,
}

impl Gen {
    fn int(&mut self, d: u32) -> String {
        let leaf = d == 0 || self.r.chance(35);
        if leaf {
            return if self.r.chance(60) {
                self.r.pick(&self.ints.clone()).to_string()
            } else {
                format!("{}", self.r.below(11) as i64 - 5)
            };
        }
        match self.r.below(9) {
            0 => format!("({} + {})", self.int(d - 1), self.int(d - 1)),
            1 => format!("({} - {})", self.int(d - 1), self.int(d - 1)),
            2 => format!("({} * {})", self.int(d - 1), self.int(d - 1)),
            3 => format!(
                "({} / {})",
                self.int(d - 1),
                self.r.pick(&["1", "2", "3", "-2", "7"])
            ),
            4 => format!(
                "({} % {})",
                self.int(d - 1),
                self.r.pick(&["2", "3", "-3", "5"])
            ),
            5 => format!("abs({})", self.int(d - 1)),
            6 => format!("coalesce({}, {})", self.int(d - 1), self.int(d - 1)),
            7 => format!(
                "CASE WHEN {} THEN {} ELSE {} END",
                self.boolean(d - 1),
                self.int(d - 1),
                self.int(d - 1)
            ),
            _ => format!("(- {})", self.int(d - 1)),
        }
    }

    fn text(&mut self, d: u32) -> String {
        if d == 0 || self.r.chance(50) {
            return if self.r.chance(60) {
                self.r.pick(&self.texts.clone()).to_string()
            } else {
                self.r.pick(TEXTS).to_string()
            };
        }
        match self.r.below(3) {
            0 => format!("({} || {})", self.text(d - 1), self.text(d - 1)),
            1 => format!("lower({})", self.text(d - 1)),
            _ => format!("coalesce({}, {})", self.text(d - 1), self.text(d - 1)),
        }
    }

    fn real(&mut self, d: u32) -> String {
        if d == 0 || self.r.chance(50) {
            return if self.r.chance(60) && !self.reals.is_empty() {
                self.r.pick(&self.reals.clone()).to_string()
            } else {
                format!("{}", (self.r.below(17) as f64 - 8.0) * 0.25)
            };
        }
        match self.r.below(3) {
            0 => format!("({} + {})", self.real(d - 1), self.int(d - 1)),
            1 => format!(
                "({} * {})",
                self.real(d - 1),
                self.r.pick(&["2", "0.5", "-1"])
            ),
            _ => format!("({} - {})", self.real(d - 1), self.real(d - 1)),
        }
    }

    fn boolean(&mut self, d: u32) -> String {
        let ops = ["=", "<>", "<", "<=", ">", ">="];
        if d == 0 {
            return format!("({} {} {})", self.int(0), self.r.pick(&ops), self.int(0));
        }
        match self.r.below(12) {
            0 | 1 => format!(
                "({} {} {})",
                self.int(d - 1),
                self.r.pick(&ops),
                self.int(d - 1)
            ),
            2 => format!(
                "({} {} {})",
                self.text(d - 1),
                self.r.pick(&ops),
                self.text(d - 1)
            ),
            3 if !self.reals.is_empty() => format!(
                "({} {} {})",
                self.real(d - 1),
                self.r.pick(&ops),
                self.int(d - 1)
            ),
            4 => format!(
                "({} IS {}NULL)",
                self.int(d - 1),
                if self.r.chance(50) { "NOT " } else { "" }
            ),
            5 => format!("(NOT {})", self.boolean(d - 1)),
            6 => format!("({} AND {})", self.boolean(d - 1), self.boolean(d - 1)),
            7 => format!("({} OR {})", self.boolean(d - 1), self.boolean(d - 1)),
            8 => {
                let n = 1 + self.r.below(3);
                let items: Vec<String> = (0..n)
                    .map(|_| {
                        if self.r.chance(15) {
                            "NULL".to_string()
                        } else {
                            self.int(0)
                        }
                    })
                    .collect();
                let not = if self.r.chance(40) { "NOT " } else { "" };
                format!("({} {not}IN ({}))", self.int(d - 1), items.join(", "))
            }
            9 => {
                let not = if self.r.chance(40) { "NOT " } else { "" };
                format!(
                    "({} {not}BETWEEN {} AND {})",
                    self.int(d - 1),
                    self.int(0),
                    self.int(0)
                )
            }
            10 => {
                let not = if self.r.chance(40) { "NOT " } else { "" };
                format!("({} {not}LIKE {})", self.text(d - 1), self.r.pick(PATTERNS))
            }
            _ => self.r.pick(&["true", "false", "(NULL = 1)"]).to_string(),
        }
    }
}

/// Engine-neutral cell: BOOLEAN becomes 0/1; numbers compare numerically with tolerance.
#[derive(Debug, Clone)]
enum Cell {
    Null,
    Num(f64),
    Text(String),
}

fn cell_cmp(a: &Cell, b: &Cell) -> Ordering {
    match (a, b) {
        (Cell::Null, Cell::Null) => Ordering::Equal,
        (Cell::Null, _) => Ordering::Less,
        (_, Cell::Null) => Ordering::Greater,
        (Cell::Num(x), Cell::Num(y)) => {
            if (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0) {
                Ordering::Equal
            } else {
                x.partial_cmp(y).unwrap()
            }
        }
        (Cell::Num(_), Cell::Text(_)) => Ordering::Less,
        (Cell::Text(_), Cell::Num(_)) => Ordering::Greater,
        (Cell::Text(x), Cell::Text(y)) => x.cmp(y),
    }
}

fn row_cmp(a: &[Cell], b: &[Cell]) -> Ordering {
    a.iter()
        .zip(b)
        .map(|(x, y)| cell_cmp(x, y))
        .find(|o| *o != Ordering::Equal)
        .unwrap_or(a.len().cmp(&b.len()))
}

fn from_nexus(v: &Value) -> Cell {
    match v {
        Value::Null => Cell::Null,
        Value::Bool(b) => Cell::Num(*b as i64 as f64),
        Value::Int(i) => Cell::Num(*i as f64),
        Value::Real(r) => Cell::Num(*r),
        Value::Text(s) => Cell::Text(s.clone()),
    }
}

fn from_sqlite(v: ValueRef<'_>) -> Cell {
    match v {
        ValueRef::Null => Cell::Null,
        ValueRef::Integer(i) => Cell::Num(i as f64),
        ValueRef::Real(r) => Cell::Num(r),
        ValueRef::Text(t) => Cell::Text(String::from_utf8(t.to_vec()).unwrap()),
        ValueRef::Blob(_) => panic!("unexpected blob"),
    }
}

struct Pair {
    nexus: Database,
    lite: rusqlite::Connection,
    seed: u64,
    checks: usize,
}

impl Pair {
    fn exec(&mut self, sql: &str) {
        self.nexus
            .execute(sql)
            .unwrap_or_else(|e| panic!("seed {} nexus failed: {sql}\n{e}", self.seed));
        self.lite
            .execute(sql, [])
            .unwrap_or_else(|e| panic!("seed {} sqlite failed: {sql}\n{e}", self.seed));
    }

    fn compare(&mut self, sql: &str, ordered: bool) {
        self.checks += 1;
        let mine = match self.nexus.execute(sql) {
            Ok(Output::Rows(r)) => r
                .rows
                .iter()
                .map(|r| r.iter().map(from_nexus).collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            other => panic!("seed {} nexus: {sql}\n{other:?}", self.seed),
        };
        let mut stmt = self
            .lite
            .prepare(sql)
            .unwrap_or_else(|e| panic!("seed {} sqlite prepare: {sql}\n{e}", self.seed));
        let n = stmt.column_count();
        let mut theirs = Vec::new();
        let mut q = stmt.query([]).unwrap();
        while let Some(row) = q.next().unwrap() {
            theirs.push(
                (0..n)
                    .map(|i| from_sqlite(row.get_ref(i).unwrap()))
                    .collect::<Vec<_>>(),
            );
        }
        let (mut a, mut b) = (mine, theirs);
        if !ordered {
            a.sort_by(|x, y| row_cmp(x, y));
            b.sort_by(|x, y| row_cmp(x, y));
        }
        let same = a.len() == b.len()
            && a.iter()
                .zip(&b)
                .all(|(x, y)| row_cmp(x, y) == Ordering::Equal);
        assert!(
            same,
            "seed {} disagreement on:\n{sql}\nnexus  ({} rows): {a:?}\nsqlite ({} rows): {b:?}",
            self.seed,
            a.len(),
            b.len()
        );
    }
}

fn literal_row(r: &mut Rng, kinds: &[&str]) -> String {
    let vals: Vec<String> = kinds
        .iter()
        .map(|k| {
            if r.chance(20) {
                return "NULL".into();
            }
            match *k {
                "i" => format!("{}", r.below(41) as i64 - 20),
                "t" => r.pick(TEXTS).to_string(),
                _ => format!("{}", (r.below(33) as f64 - 16.0) * 0.25),
            }
        })
        .collect();
    format!("({})", vals.join(", "))
}

fn run_seed(seed: u64, rounds: usize) -> usize {
    let mut p = Pair {
        nexus: Database::new(),
        lite: rusqlite::Connection::open_in_memory().unwrap(),
        seed,
        checks: 0,
    };
    let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    p.exec("CREATE TABLE t1 (a INTEGER, b INTEGER, s TEXT, r REAL)");
    p.exec("CREATE TABLE t2 (a INTEGER, c INTEGER, s TEXT)");
    for _ in 0..(5 + r.below(20)) {
        let row = literal_row(&mut r, &["i", "i", "t", "r"]);
        p.exec(&format!("INSERT INTO t1 VALUES {row}"));
    }
    for _ in 0..(3 + r.below(10)) {
        let row = literal_row(&mut r, &["i", "i", "t"]);
        p.exec(&format!("INSERT INTO t2 VALUES {row}"));
    }
    let single = || Gen {
        r: Rng(0),
        ints: vec!["a", "b"],
        texts: vec!["s"],
        reals: vec!["r"],
    };
    let joined = || Gen {
        r: Rng(0),
        ints: vec!["t1.a", "t1.b", "t2.c", "t2.a"],
        texts: vec!["t1.s", "t2.s"],
        reals: vec!["t1.r"],
    };
    for _ in 0..rounds {
        let mut g = if r.chance(70) { single() } else { joined() };
        g.r = Rng(r.next() | 1);
        let is_join = g.ints.len() > 2;
        let from = if is_join {
            if g.r.chance(50) {
                "t1 JOIN t2 ON t1.a = t2.a"
            } else {
                "t1 LEFT JOIN t2 ON t1.a = t2.a"
            }
        } else {
            "t1"
        };
        let where_ = format!("WHERE {}", g.boolean(2));
        match r.below(7) {
            0 | 1 => {
                let sql = format!(
                    "SELECT {}, {}, {}, {} FROM {from} {where_}",
                    g.int(3),
                    g.text(2),
                    g.boolean(2),
                    g.real(2)
                );
                p.compare(&sql, false);
            }
            2 => {
                // Wrapped so SQLite never reads a bare integer as a GROUP BY position.
                let key = format!("({} + 0)", g.int(1));
                let having = if g.r.chance(40) {
                    format!(" HAVING count(*) > {}", g.r.below(3))
                } else {
                    String::new()
                };
                let col = g.ints[0];
                let txt = g.texts[0];
                let sql = format!(
                    "SELECT {key}, count(*), count({col}), sum({col}), min({txt}), max({col}), count(DISTINCT {col}), avg({col}) FROM {from} {where_} GROUP BY {key}{having}"
                );
                p.compare(&sql, false);
            }
            3 => {
                let (x, y) = (g.int(2), g.text(1));
                let dir = |g: &mut Gen| {
                    format!(
                        "{} NULLS {}",
                        g.r.pick(&["ASC", "DESC"]),
                        g.r.pick(&["FIRST", "LAST"])
                    )
                };
                let (d1, d2) = (dir(&mut g), dir(&mut g));
                let limit = g.r.below(8);
                let offset = g.r.below(4);
                let sql = format!("SELECT {x}, {y} FROM {from} {where_} ORDER BY 1 {d1}, 2 {d2} LIMIT {limit} OFFSET {offset}");
                p.compare(&sql, true);
            }
            4 => {
                let sql = format!(
                    "SELECT DISTINCT {}, {} FROM {from} {where_}",
                    g.int(1),
                    g.text(1)
                );
                p.compare(&sql, false);
            }
            5 => {
                // DML, then compare whole tables.
                let mut g1 = single();
                g1.r = Rng(r.next() | 1);
                let stmt = match r.below(3) {
                    0 => format!(
                        "UPDATE t1 SET b = {}, a = {}, s = {} WHERE {}",
                        g1.int(2),
                        g1.int(2),
                        g1.text(1),
                        g1.boolean(2)
                    ),
                    1 => format!("DELETE FROM t1 WHERE {}", g1.boolean(2)),
                    _ => format!(
                        "INSERT INTO t1 VALUES {}",
                        literal_row(&mut r, &["i", "i", "t", "r"])
                    ),
                };
                p.exec(&stmt);
                p.compare("SELECT a, b, s, r FROM t1", false);
            }
            _ => {
                let sql = format!(
                    "SELECT count(*), sum({}), min({}), max({}) FROM {from} {where_}",
                    g.int(2),
                    g.text(1),
                    g.real(1)
                );
                p.compare(&sql, false);
            }
        }
    }
    p.checks
}

#[test]
fn differential_against_sqlite() {
    let mut checks = 0;
    for &seed in REGRESSION_SEEDS {
        checks += run_seed(seed, 300);
    }
    for seed in 1..=40 {
        checks += run_seed(seed, 300);
    }
    assert!(checks >= 12_000, "only {checks} comparisons ran");
    println!("differential comparisons: {checks}");
}
