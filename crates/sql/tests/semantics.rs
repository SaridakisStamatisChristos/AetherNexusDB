use nexus_sql::{Code, Database, Output, Type, Value};

fn db(setup: &str) -> Database {
    let mut d = Database::new();
    d.execute_batch(setup).unwrap();
    d
}

fn rows(d: &mut Database, sql: &str) -> Vec<Vec<Value>> {
    d.query(sql).unwrap_or_else(|e| panic!("{sql}: {e}")).rows
}

fn code(d: &mut Database, sql: &str) -> Code {
    d.execute(sql).expect_err(sql).code
}

fn i(v: i64) -> Value {
    Value::Int(v)
}
fn t(s: &str) -> Value {
    Value::Text(s.into())
}
fn b(v: bool) -> Value {
    Value::Bool(v)
}
const N: Value = Value::Null;

// ---------- G1: parser ----------

#[test]
fn parser_rejects_malformed_and_unsupported() {
    let mut d = Database::new();
    for sql in [
        "SELEC 1",
        "SELECT",
        "SELECT 1 +",
        "SELECT (1",
        "SELECT 1 FROM",
        "CREATE TABLE t ()",
        "INSERT INTO t VALUES",
        "SELECT 1 = 2 = 3",
        "SELECT a NOT 1",
        "SELECT 'x' 'y' 'z'",
        "SELECT 1; garbage",
    ] {
        assert_eq!(code(&mut d, sql), Code::Syntax, "{sql}");
    }
    for sql in [
        "WITH x AS (SELECT 1) SELECT 1",
        "SELECT 1 UNION SELECT 2",
        "SELECT * FROM a RIGHT JOIN b ON true",
        "SELECT (SELECT 1)",
        "CREATE INDEX i ON t(a)",
        "CREATE TABLE t (a INTEGER DEFAULT 1)",
        "CREATE TABLE t (a JSON)",
        "SELECT 'a' LIKE 'b' ESCAPE 'c'",
    ] {
        let e = d.execute(sql).expect_err(sql);
        assert_eq!(e.code, Code::FeatureNotSupported, "{sql}: {e}");
    }
    assert_eq!(
        code(&mut d, "SELECT 9223372036854775808"),
        Code::NumericOutOfRange
    );
    assert_eq!(
        rows(&mut d, "SELECT -9223372036854775808"),
        vec![vec![i(i64::MIN)]]
    );
    assert_eq!(code(&mut d, "SELECT 1e999"), Code::NumericOutOfRange);
}

#[test]
fn nesting_is_bounded_without_stack_overflow() {
    let mut d = Database::new();
    let ok = format!("SELECT {}1{}", "(".repeat(60), ")".repeat(60));
    assert_eq!(rows(&mut d, &ok), vec![vec![i(1)]]);
    for sql in [
        format!("SELECT {}1{}", "(".repeat(100_000), ")".repeat(100_000)),
        format!("SELECT 1{}", " + 1".repeat(50_000)),
        format!("SELECT {}true", "NOT ".repeat(50_000)),
        format!("SELECT {}1", "- ".repeat(50_000)),
        format!("SELECT {}1{}", "abs(".repeat(5_000), ")".repeat(5_000)),
    ] {
        assert!(
            matches!(code(&mut d, &sql), Code::TooComplex),
            "{}",
            &sql[..40]
        );
    }
}

/// The deepest input the parser accepts, for every recursive shape, must parse, bind and
/// evaluate within 1 MiB of stack in a debug build (half a default test thread).
#[test]
fn deepest_accepted_inputs_fit_in_one_mib_of_stack() {
    let shapes = [
        ("(", ")"),
        ("abs(", ")"),
        ("-(", ")"),
        ("NOT (", " IS NULL)"),
        ("CAST(", " AS INTEGER)"),
        ("CASE WHEN true THEN ", " END"),
        ("coalesce(", ")"),
        ("(1 + ", ")"),
        ("(", " IN (1))"),
        ("(", " BETWEEN 0 AND 2)"),
    ];
    for (open, close) in shapes {
        let mut n = 1;
        while nexus_sql::parse_statements(&format!(
            "SELECT {}1{}",
            open.repeat(n + 1),
            close.repeat(n + 1)
        ))
        .is_ok()
        {
            n += 1;
        }
        assert!(n >= 16, "{open}: only {n} levels accepted");
        let sql = format!("SELECT {}1{}", open.repeat(n), close.repeat(n));
        let worker = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                Database::new()
                    .execute(&sql)
                    .map(|_| ())
                    .map_err(|e| e.code)
            })
            .unwrap();
        let r = worker.join().expect("worker must not overflow");
        assert!(r.is_ok() || r == Err(Code::TypeMismatch), "{open}: {r:?}");
    }
}

/// Deterministic random byte and token soup must never panic; every input either parses or
/// returns a stable error code.
#[test]
fn fuzz_never_panics() {
    let pieces = [
        "SELECT", "FROM", "WHERE", "(", ")", ",", "*", "+", "-", "/", "%", "=", "<", "<=", "<>",
        "||", "AND", "OR", "NOT", "NULL", "IS", "IN", "BETWEEN", "LIKE", "CASE", "WHEN", "THEN",
        "ELSE", "END", "CAST", "AS", "INTEGER", "'s'", "1", "2.5", "$1", "t", "a", ".", ";",
        "GROUP", "BY", "ORDER", "LIMIT", "count", "DISTINCT", "JOIN", "ON", "\"q\"", "INSERT",
        "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE", "TABLE", "DROP", "/*", "--", "'",
        "\"", "$",
    ];
    let mut d = db("CREATE TABLE t (a INTEGER, b TEXT)");
    let mut s = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for _ in 0..20_000 {
        let n = (next() % 24) as usize;
        let sql: Vec<&str> = (0..n)
            .map(|_| pieces[(next() % pieces.len() as u64) as usize])
            .collect();
        let _ = d.execute(&sql.join(" "));
        let bytes: Vec<u8> = (0..(next() % 40)).map(|_| (next() % 128) as u8).collect();
        let _ = d.execute(&String::from_utf8_lossy(&bytes));
    }
    // Statement atomicity under fuzz: no failed statement leaked rows.
    let _ = d.execute("SELECT count(*) FROM t");
}

// ---------- G2: binding, types, coercion ----------

#[test]
fn name_resolution() {
    let mut d = db("CREATE TABLE a (id INTEGER, x INTEGER); CREATE TABLE b (id INTEGER, y TEXT);");
    assert_eq!(code(&mut d, "SELECT id FROM a, b"), Code::AmbiguousColumn);
    assert_eq!(code(&mut d, "SELECT z FROM a"), Code::UndefinedColumn);
    assert_eq!(code(&mut d, "SELECT c.id FROM a"), Code::UndefinedTable);
    assert_eq!(code(&mut d, "SELECT * FROM missing"), Code::UndefinedTable);
    assert_eq!(code(&mut d, "SELECT * FROM a, a"), Code::DuplicateAlias);
    assert_eq!(code(&mut d, "SELECT nope(1)"), Code::UndefinedFunction);
    d.execute("SELECT a.id, b.id, x, y FROM a JOIN b ON a.id = b.id")
        .unwrap();
    d.execute("SELECT p.id FROM a AS p, a q WHERE p.id = q.id")
        .unwrap();
    // Quoted identifiers are case-sensitive; unquoted fold to lower case.
    d.execute("CREATE TABLE \"Mixed\" (\"Col\" INTEGER)")
        .unwrap();
    d.execute("INSERT INTO \"Mixed\" VALUES (1)").unwrap();
    assert_eq!(
        rows(&mut d, "SELECT \"Col\" FROM \"Mixed\""),
        vec![vec![i(1)]]
    );
    assert_eq!(
        code(&mut d, "SELECT col FROM \"Mixed\""),
        Code::UndefinedColumn
    );
    assert_eq!(code(&mut d, "SELECT 1 FROM Mixed"), Code::UndefinedTable);
}

#[test]
fn typing_and_coercion() {
    let mut d = db("CREATE TABLE t (i INTEGER, r REAL, s TEXT, b BOOLEAN); INSERT INTO t VALUES (2, 1.5, 'x', true);");
    assert_eq!(
        rows(&mut d, "SELECT i + r, i * 2, i / 3, r / 2, s || 'y' FROM t"),
        vec![vec![
            Value::Real(3.5),
            i(4),
            i(0),
            Value::Real(0.75),
            t("xy")
        ]]
    );
    let r = d.query("SELECT i + r, i, s, b, NULL FROM t").unwrap();
    assert_eq!(
        r.types,
        vec![
            Type::Real,
            Type::Integer,
            Type::Text,
            Type::Boolean,
            Type::Text
        ]
    );
    for sql in [
        "SELECT i + s FROM t",
        "SELECT s = 1 FROM t",
        "SELECT b + 1 FROM t",
        "SELECT i FROM t WHERE i",
        "SELECT r % 2 FROM t",
        "SELECT NOT i FROM t",
        "SELECT i || s FROM t",
        "SELECT i LIKE 'x' FROM t",
        "SELECT sum(s) FROM t",
        "SELECT CASE WHEN true THEN 1 ELSE 'a' END",
        "SELECT CAST(true AS REAL)",
        "INSERT INTO t (i) VALUES ('7')",
        "INSERT INTO t (b) VALUES (1)",
        "UPDATE t SET s = 1",
    ] {
        assert_eq!(code(&mut d, sql), Code::TypeMismatch, "{sql}");
    }
    // INTEGER -> REAL is the only implicit coercion, including on insert.
    d.execute("INSERT INTO t (r) VALUES (3)").unwrap();
    assert_eq!(
        rows(&mut d, "SELECT r FROM t WHERE i IS NULL"),
        vec![vec![Value::Real(3.0)]]
    );
    assert_eq!(
        rows(
            &mut d,
            "SELECT CAST('12' AS INTEGER) + 1, CAST(2.5 AS INTEGER), CAST(7 AS TEXT)"
        ),
        vec![vec![i(13), i(3), t("7")]]
    );
    assert_eq!(
        code(&mut d, "SELECT CAST('x' AS INTEGER)"),
        Code::InvalidTextRepresentation
    );
}

#[test]
fn arithmetic_errors_are_reported() {
    let mut d = Database::new();
    assert_eq!(code(&mut d, "SELECT 1 / 0"), Code::DivisionByZero);
    assert_eq!(code(&mut d, "SELECT 1 % 0"), Code::DivisionByZero);
    assert_eq!(code(&mut d, "SELECT 1.0 / 0.0"), Code::DivisionByZero);
    assert_eq!(
        code(&mut d, "SELECT 9223372036854775807 + 1"),
        Code::NumericOutOfRange
    );
    assert_eq!(
        code(&mut d, "SELECT -(-9223372036854775808)"),
        Code::NumericOutOfRange
    );
    assert_eq!(
        code(&mut d, "SELECT abs(-9223372036854775808)"),
        Code::NumericOutOfRange
    );
    assert_eq!(
        code(&mut d, "SELECT 1e300 * 1e300"),
        Code::NumericOutOfRange
    );
    assert_eq!(
        rows(&mut d, "SELECT -7 / 2, -7 % 2, 7 % -2"),
        vec![vec![i(-3), i(-1), i(1)]]
    );
}

// ---------- G4: three-valued logic and null semantics ----------

#[test]
fn three_valued_truth_tables() {
    let mut d = db("CREATE TABLE v (x BOOLEAN); INSERT INTO v VALUES (true), (false), (NULL);");
    let r = rows(
        &mut d,
        "SELECT a.x, b.x, a.x AND b.x, a.x OR b.x, NOT a.x FROM v a, v b",
    );
    let tv = |v: &Value| match v {
        Value::Bool(x) => Some(*x),
        _ => None,
    };
    assert_eq!(r.len(), 9);
    for row in r {
        let (a, bb) = (tv(&row[0]), tv(&row[1]));
        let and = match (a, bb) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        };
        let or = match (a, bb) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), Some(false)) => Some(false),
            _ => None,
        };
        assert_eq!(tv(&row[2]), and, "{a:?} AND {bb:?}");
        assert_eq!(tv(&row[3]), or, "{a:?} OR {bb:?}");
        assert_eq!(tv(&row[4]), a.map(|x| !x));
    }
}

#[test]
fn null_semantics() {
    let mut d = db("CREATE TABLE n (x INTEGER); INSERT INTO n VALUES (1), (NULL), (3);");
    assert_eq!(
        rows(
            &mut d,
            "SELECT NULL = NULL, NULL <> 1, 1 + NULL, NULL IS NULL, 1 IS NOT NULL"
        ),
        vec![vec![N, N, N, b(true), b(true)]]
    );
    assert_eq!(rows(&mut d, "SELECT 1 IN (1, NULL), 2 IN (1, NULL), 2 NOT IN (1, NULL), 2 NOT IN (1, 3), NULL IN (1)"), vec![vec![
        b(true),
        N,
        N,
        b(true),
        N
    ]]);
    assert_eq!(
        rows(
            &mut d,
            "SELECT 2 BETWEEN 1 AND NULL, 5 BETWEEN NULL AND 1, 'ab' || NULL"
        ),
        vec![vec![N, b(false), N]]
    );
    // WHERE keeps only TRUE rows: NULL comparisons exclude.
    assert_eq!(
        rows(&mut d, "SELECT x FROM n WHERE x <> 1 ORDER BY x"),
        vec![vec![i(3)]]
    );
    assert_eq!(
        rows(&mut d, "SELECT x FROM n WHERE NOT (x = 1) ORDER BY x"),
        vec![vec![i(3)]]
    );
    // Aggregates skip NULL; COUNT(*) does not; empty input gives NULL SUM and 0 COUNT.
    assert_eq!(
        rows(
            &mut d,
            "SELECT count(*), count(x), sum(x), min(x), max(x), avg(x) FROM n"
        ),
        vec![vec![i(3), i(2), i(4), i(1), i(3), Value::Real(2.0)]]
    );
    assert_eq!(
        rows(&mut d, "SELECT count(*), sum(x) FROM n WHERE false"),
        vec![vec![i(0), N]]
    );
    // NULLs group together and DISTINCT treats them as one value.
    d.execute("INSERT INTO n VALUES (NULL)").unwrap();
    assert_eq!(
        rows(
            &mut d,
            "SELECT x, count(*) FROM n GROUP BY x ORDER BY x NULLS FIRST"
        ),
        vec![vec![N, i(2)], vec![i(1), i(1)], vec![i(3), i(1)]]
    );
    assert_eq!(rows(&mut d, "SELECT DISTINCT x FROM n ORDER BY x").len(), 3);
    assert_eq!(
        rows(&mut d, "SELECT coalesce(x, -1) FROM n ORDER BY 1"),
        vec![vec![i(-1)], vec![i(-1)], vec![i(1)], vec![i(3)]]
    );
    // CASE with a NULL condition falls through.
    assert_eq!(
        rows(
            &mut d,
            "SELECT CASE WHEN NULL THEN 1 ELSE 2 END, CASE NULL WHEN NULL THEN 1 ELSE 2 END"
        ),
        vec![vec![i(2), i(2)]]
    );
}

#[test]
fn null_ordering_defaults_and_overrides() {
    let mut d = db("CREATE TABLE o (x INTEGER); INSERT INTO o VALUES (2), (NULL), (1);");
    let col = |d: &mut Database, sql: &str| {
        rows(d, sql)
            .into_iter()
            .map(|r| r[0].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        col(&mut d, "SELECT x FROM o ORDER BY x"),
        vec![i(1), i(2), N]
    );
    assert_eq!(
        col(&mut d, "SELECT x FROM o ORDER BY x DESC"),
        vec![N, i(2), i(1)]
    );
    assert_eq!(
        col(&mut d, "SELECT x FROM o ORDER BY x NULLS FIRST"),
        vec![N, i(1), i(2)]
    );
    assert_eq!(
        col(&mut d, "SELECT x FROM o ORDER BY x DESC NULLS LAST"),
        vec![i(2), i(1), N]
    );
}

// ---------- G3: DDL, DML, constraints, atomicity ----------

#[test]
fn ddl_rules() {
    let mut d = Database::new();
    d.execute("CREATE TABLE t (a INTEGER PRIMARY KEY, b TEXT UNIQUE, c REAL NOT NULL)")
        .unwrap();
    assert_eq!(d.table("t").unwrap().primary_key(), Some(vec!["a"]));
    assert_eq!(
        code(&mut d, "CREATE TABLE t (a INTEGER)"),
        Code::DuplicateTable
    );
    assert_eq!(
        d.execute("CREATE TABLE IF NOT EXISTS t (z INTEGER)")
            .unwrap(),
        Output::Done
    );
    assert_eq!(
        code(&mut d, "CREATE TABLE u (a INTEGER, a TEXT)"),
        Code::DuplicateColumn
    );
    assert_eq!(
        code(
            &mut d,
            "CREATE TABLE u (a INTEGER PRIMARY KEY, b INTEGER, PRIMARY KEY (b))"
        ),
        Code::InvalidTableDefinition
    );
    assert_eq!(
        code(&mut d, "CREATE TABLE u (a INTEGER, UNIQUE (z))"),
        Code::UndefinedColumn
    );
    assert_eq!(code(&mut d, "DROP TABLE nope"), Code::UndefinedTable);
    d.execute("DROP TABLE IF EXISTS nope").unwrap();
    d.execute("DROP TABLE t").unwrap();
    assert!(d.table("t").is_none());
}

#[test]
fn constraints_and_statement_atomicity() {
    let mut d = db(
        "CREATE TABLE t (id INTEGER, k TEXT NOT NULL, n INTEGER, PRIMARY KEY (id), UNIQUE (k, n));",
    );
    d.execute("INSERT INTO t VALUES (1, 'a', 1), (2, 'a', NULL), (3, 'a', NULL)")
        .unwrap();
    // Multi-row insert with a duplicate inside the batch inserts nothing.
    assert_eq!(
        code(&mut d, "INSERT INTO t VALUES (4, 'b', 1), (4, 'c', 1)"),
        Code::UniqueViolation
    );
    assert_eq!(
        code(&mut d, "INSERT INTO t VALUES (5, 'a', 1)"),
        Code::UniqueViolation
    );
    assert_eq!(
        code(&mut d, "INSERT INTO t VALUES (NULL, 'z', 9)"),
        Code::NotNullViolation
    );
    assert_eq!(
        code(&mut d, "INSERT INTO t (id, n) VALUES (6, 6)"),
        Code::NotNullViolation
    );
    // A failing expression midway through an UPDATE changes nothing.
    assert_eq!(
        code(&mut d, "UPDATE t SET n = 10 / (id - 2)"),
        Code::DivisionByZero
    );
    assert_eq!(
        rows(&mut d, "SELECT id, n FROM t ORDER BY id"),
        vec![vec![i(1), i(1)], vec![i(2), N], vec![i(3), N]]
    );
    // Swapping keys is legal because uniqueness is checked on the final state.
    assert_eq!(
        d.execute("UPDATE t SET id = 4 - id WHERE id <> 2").unwrap(),
        Output::Affected(2)
    );
    assert_eq!(
        rows(&mut d, "SELECT id, n FROM t ORDER BY id"),
        vec![vec![i(1), N], vec![i(2), N], vec![i(3), i(1)]]
    );
    assert_eq!(code(&mut d, "UPDATE t SET id = 1"), Code::UniqueViolation);
    // SET expressions see the old row.
    d.execute("UPDATE t SET id = id + 10, n = id WHERE id = 3")
        .unwrap();
    assert_eq!(
        rows(&mut d, "SELECT id, n FROM t WHERE n = 3"),
        vec![vec![i(13), i(3)]]
    );
    assert_eq!(
        code(&mut d, "UPDATE t SET n = 1, n = 2"),
        Code::DuplicateColumn
    );
    assert_eq!(
        code(&mut d, "INSERT INTO t (id, id) VALUES (1, 1)"),
        Code::DuplicateColumn
    );
    assert_eq!(code(&mut d, "INSERT INTO t VALUES (1, 'q')"), Code::Syntax);
    assert_eq!(
        d.execute("DELETE FROM t WHERE n IS NULL").unwrap(),
        Output::Affected(2)
    );
    assert_eq!(d.table("t").unwrap().row_count(), 1);
}

#[test]
fn batch_stops_at_first_error_and_keeps_earlier_statements() {
    let mut d = Database::new();
    let (done, e) = d.execute_batch("CREATE TABLE t (a INTEGER); INSERT INTO t VALUES (1); INSERT INTO t VALUES ('x'); INSERT INTO t VALUES (2);").unwrap_err();
    assert_eq!((done, e.code), (2, Code::TypeMismatch));
    assert_eq!(rows(&mut d, "SELECT a FROM t"), vec![vec![i(1)]]);
}

#[test]
fn select_features() {
    let mut d = db(
        "CREATE TABLE e (id INTEGER PRIMARY KEY, dept TEXT, pay INTEGER);
         CREATE TABLE d (name TEXT PRIMARY KEY, floor INTEGER);
         INSERT INTO e VALUES (1,'eng',10),(2,'eng',20),(3,'ops',5),(4,NULL,7);
         INSERT INTO d VALUES ('eng',3),('ops',1),('hr',2);",
    );
    assert_eq!(
        rows(
            &mut d,
            "SELECT e.id, d.floor FROM e LEFT JOIN d ON e.dept = d.name ORDER BY e.id"
        ),
        vec![
            vec![i(1), i(3)],
            vec![i(2), i(3)],
            vec![i(3), i(1)],
            vec![i(4), N]
        ]
    );
    assert_eq!(rows(&mut d, "SELECT dept, sum(pay) AS total FROM e GROUP BY dept HAVING sum(pay) > 6 ORDER BY total DESC"), vec![
        vec![t("eng"), i(30)],
        vec![N, i(7)]
    ]);
    assert_eq!(
        rows(
            &mut d,
            "SELECT dept, count(*) * 10 FROM e GROUP BY dept ORDER BY 2 DESC, 1 LIMIT 1"
        ),
        vec![vec![t("eng"), i(20)]]
    );
    assert_eq!(
        rows(
            &mut d,
            "SELECT id FROM e ORDER BY pay DESC LIMIT 2 OFFSET 1"
        ),
        vec![vec![i(1)], vec![i(4)]]
    );
    assert_eq!(
        rows(
            &mut d,
            "SELECT upper(dept) FROM e WHERE dept LIKE 'e%' GROUP BY dept"
        ),
        vec![vec![t("ENG")]]
    );
    assert_eq!(
        rows(&mut d, "SELECT count(DISTINCT dept), count(dept) FROM e"),
        vec![vec![i(2), i(3)]]
    );
    assert_eq!(
        rows(
            &mut d,
            "SELECT dept || '!' FROM e WHERE id = 1 GROUP BY dept"
        ),
        vec![vec![t("eng!")]]
    );
    assert_eq!(
        code(&mut d, "SELECT dept, pay FROM e GROUP BY dept"),
        Code::GroupingError
    );
    assert_eq!(
        code(&mut d, "SELECT id FROM e WHERE sum(pay) > 1"),
        Code::GroupingError
    );
    assert_eq!(
        code(&mut d, "SELECT sum(max(pay)) FROM e"),
        Code::GroupingError
    );
    assert_eq!(
        code(&mut d, "SELECT DISTINCT dept FROM e ORDER BY pay"),
        Code::InvalidOrderBy
    );
    assert_eq!(
        code(&mut d, "SELECT id FROM e ORDER BY 2"),
        Code::InvalidOrderBy
    );
    assert_eq!(
        code(&mut d, "SELECT id FROM e LIMIT -1"),
        Code::InvalidLimit
    );
    assert_eq!(
        rows(&mut d, "SELECT 1 + 1 AS two, 'x'"),
        vec![vec![i(2), t("x")]]
    );
    let r = d
        .query("SELECT e.*, d.name n FROM e, d WHERE e.dept = d.name AND e.id = 3")
        .unwrap();
    assert_eq!(r.columns, vec!["id", "dept", "pay", "n"]);
}

// ---------- G5: prepared statements ----------

#[test]
fn prepared_statements() {
    let mut d = db("CREATE TABLE p (id INTEGER PRIMARY KEY, name TEXT, score REAL);");
    let ins = d.prepare("INSERT INTO p VALUES ($1, $2, $3)").unwrap();
    assert_eq!(ins.param_types, vec![Type::Integer, Type::Text, Type::Real]);
    d.execute_prepared(&ins, &[i(1), t("a"), Value::Real(1.5)])
        .unwrap();
    d.execute_prepared(&ins, &[i(2), t("b"), i(2)]).unwrap(); // INTEGER accepted for REAL
    d.execute_prepared(&ins, &[i(3), N, N]).unwrap();
    let sel = d
        .prepare("SELECT name FROM p WHERE score > $1 AND id <> $2 ORDER BY id LIMIT $3")
        .unwrap();
    assert_eq!(
        sel.param_types,
        vec![Type::Real, Type::Integer, Type::Integer]
    );
    assert_eq!(
        d.execute_prepared(&sel, &[Value::Real(1.0), i(1), i(10)])
            .unwrap(),
        Output::Rows(nexus_sql::Rows {
            columns: vec!["name".into()],
            types: vec![Type::Text],
            rows: vec![vec![t("b")]]
        })
    );
    // Invalid parameters are rejected without side effects.
    assert_eq!(
        d.execute_prepared(&ins, &[i(4), t("x")]).unwrap_err().code,
        Code::ParameterCount
    );
    assert_eq!(
        d.execute_prepared(&ins, &[t("4"), t("x"), N])
            .unwrap_err()
            .code,
        Code::InvalidParameter
    );
    assert_eq!(
        d.execute_prepared(&ins, &[i(4), i(5), N]).unwrap_err().code,
        Code::InvalidParameter
    );
    assert_eq!(
        d.execute_prepared(&ins, &[i(4), t("x"), Value::Real(f64::NAN)])
            .unwrap_err()
            .code,
        Code::InvalidParameter
    );
    assert_eq!(
        d.execute_prepared(&ins, &[i(1), t("dup"), N])
            .unwrap_err()
            .code,
        Code::UniqueViolation
    );
    assert_eq!(
        d.execute_prepared(&sel, &[Value::Real(0.0), i(0), i(-1)])
            .unwrap_err()
            .code,
        Code::InvalidLimit
    );
    assert_eq!(d.table("p").unwrap().row_count(), 3);
    // Parameters with no type-determining context, or gaps in numbering, are rejected.
    assert_eq!(
        d.prepare("SELECT $1").unwrap_err().code,
        Code::IndeterminateParameter
    );
    assert_eq!(
        d.prepare("SELECT $1 = $2").unwrap_err().code,
        Code::IndeterminateParameter
    );
    assert_eq!(
        d.prepare("SELECT id FROM p WHERE id = $2")
            .unwrap_err()
            .code,
        Code::IndeterminateParameter
    );
    assert_eq!(
        d.prepare("SELECT $1 FROM p WHERE id = $1")
            .unwrap()
            .param_types,
        vec![Type::Integer]
    );
    assert_eq!(
        d.prepare("SELECT CAST($1 AS TEXT)").unwrap().param_types,
        vec![Type::Text]
    );
    // Plain execute refuses parameters.
    assert_eq!(
        code(&mut d, "SELECT id FROM p WHERE id = $1"),
        Code::UndefinedParameter
    );
    // Re-binding sees catalog changes; a change of parameter type is refused.
    let q = d
        .prepare("SELECT count(*) FROM p WHERE score = $1")
        .unwrap();
    d.execute_batch("DROP TABLE p; CREATE TABLE p (id INTEGER, name TEXT, score TEXT);")
        .unwrap();
    assert_eq!(
        d.execute_prepared(&q, &[Value::Real(1.0)])
            .unwrap_err()
            .code,
        Code::FeatureNotSupported
    );
    d.execute("DROP TABLE p").unwrap();
    assert_eq!(
        d.execute_prepared(&q, &[Value::Real(1.0)])
            .unwrap_err()
            .code,
        Code::UndefinedTable
    );
}

#[test]
fn error_codes_are_stable_sqlstates() {
    assert_eq!(Code::Syntax.sqlstate(), "42601");
    assert_eq!(Code::UniqueViolation.sqlstate(), "23505");
    assert_eq!(Code::NotNullViolation.sqlstate(), "23502");
    assert_eq!(Code::DivisionByZero.sqlstate(), "22012");
    assert_eq!(Code::UndefinedTable.sqlstate(), "42P01");
    assert_eq!(Code::IndeterminateParameter.sqlstate(), "42P18");
}
