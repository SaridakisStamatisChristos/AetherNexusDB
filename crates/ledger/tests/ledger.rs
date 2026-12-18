use nexus_ledger::{parse, render, validate, Gate};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn repo_ledger() -> Vec<Gate> {
    parse(&std::fs::read_to_string(root().join("LEDGER.yaml")).unwrap()).unwrap()
}

/// The committed ledger obeys every rule, every cited test exists, and LEDGER.md is current.
#[test]
fn repository_ledger_is_valid_and_rendered() {
    let gates = repo_ledger();
    let errs = validate(&gates, &root());
    assert!(errs.is_empty(), "ledger problems:\n{}", errs.join("\n"));
    // Windows checkouts may convert line endings; compare content, not newline style.
    let md = std::fs::read_to_string(root().join("LEDGER.md"))
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert!(
        md == render(&gates),
        "LEDGER.md is stale; run `cargo run -p nexus-ledger`"
    );
}

fn one(state: &str, tests: &[&str], evidence: &[&str], gaps: &[&str]) -> Vec<Gate> {
    let mut gates = repo_ledger();
    let g = &mut gates[0];
    g.state = state.into();
    g.tests = tests.iter().map(|s| s.to_string()).collect();
    g.evidence = evidence.iter().map(|s| s.to_string()).collect();
    g.gaps = gaps.iter().map(|s| s.to_string()).collect();
    gates
}

fn problems(gates: &[Gate]) -> Vec<String> {
    validate(gates, &root())
        .into_iter()
        .filter(|e| e.starts_with("A1:"))
        .collect()
}

#[test]
fn rules_reject_unsupported_claims() {
    let t = "crates/storage/src/lib.rs::roundtrip";
    let e = "evidence/2026-12-18-paged-engine.json";
    assert!(problems(&one("VERIFIED", &[t], &[e], &[])).is_empty());
    assert!(
        !problems(&one("VERIFIED", &[t], &[], &[])).is_empty(),
        "VERIFIED without evidence"
    );
    assert!(
        !problems(&one("VERIFIED", &[], &[e], &[])).is_empty(),
        "VERIFIED without tests"
    );
    assert!(
        !problems(&one("VERIFIED", &[t], &[e], &["open"])).is_empty(),
        "VERIFIED with gaps"
    );
    assert!(
        !problems(&one("IMPLEMENTED", &[], &[], &[])).is_empty(),
        "IMPLEMENTED without tests"
    );
    assert!(
        !problems(&one("IN_PROGRESS", &[t], &[], &[])).is_empty(),
        "unfinished without gaps"
    );
    assert!(
        !problems(&one("BLOCKED", &[], &[], &[])).is_empty(),
        "BLOCKED without blocker"
    );
    assert!(
        !problems(&one("NOT_STARTED", &[t], &[], &[])).is_empty(),
        "NOT_STARTED citing tests"
    );
    assert!(
        !problems(&one("DONE", &[t], &[e], &[])).is_empty(),
        "unknown state"
    );
    assert!(!problems(&one(
        "IMPLEMENTED",
        &["crates/storage/src/lib.rs::no_such_test"],
        &[],
        &[]
    ))
    .is_empty());
    assert!(!problems(&one("IMPLEMENTED", &["nope.rs::roundtrip"], &[], &[])).is_empty());
    assert!(!problems(&one("IMPLEMENTED", &["no-separator"], &[], &[])).is_empty());
    assert!(!problems(&one("IMPLEMENTED", &[t], &["evidence/missing.json"], &[])).is_empty());
    // A function that exists but is not a #[test] does not count.
    assert!(!problems(&one(
        "IMPLEMENTED",
        &["crates/storage/src/lib.rs::checksum"],
        &[],
        &[]
    ))
    .is_empty());
}

#[test]
fn structure_is_enforced() {
    let mut gates = repo_ledger();
    gates.swap(0, 1);
    assert!(validate(&gates, Path::new(&root()))
        .iter()
        .any(|e| e.contains("A1..T5")));
    let mut gates = repo_ledger();
    gates.pop();
    assert!(!validate(&gates, &root()).is_empty());
    for bad in [
        "title: \"x\"\n",
        "- id: A1\n  title: unquoted\n",
        "- id: A1\n  colour: \"red\"\n",
        "- id: A1\n    - \"orphan item\"\n",
        "- id: A1\n  tests: maybe\n",
        "- id: A1\n  title: \"bad \\q escape\"\n",
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
    let g = parse("- id: A1\n  title: \"say \\\"hi\\\"\"\n  tests:\n    - \"a::b\"\n").unwrap();
    assert_eq!(g[0].title, "say \"hi\"");
    assert_eq!(g[0].tests, vec!["a::b"]);
}
