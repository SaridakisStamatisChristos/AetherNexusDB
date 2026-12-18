//! `cargo run -p nexus-ledger` validates LEDGER.yaml and rewrites LEDGER.md.
//! `cargo run -p nexus-ledger -- --check` only validates and fails if LEDGER.md is stale.
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let check = std::env::args().any(|a| a == "--check");
    let text = match std::fs::read_to_string(root.join("LEDGER.yaml")) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("cannot read LEDGER.yaml: {e}");
            return ExitCode::FAILURE;
        }
    };
    let gates = match nexus_ledger::parse(&text) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("LEDGER.yaml: {e}");
            return ExitCode::FAILURE;
        }
    };
    let errs = nexus_ledger::validate(&gates, &root);
    for e in &errs {
        eprintln!("ledger: {e}");
    }
    if !errs.is_empty() {
        return ExitCode::FAILURE;
    }
    let md = nexus_ledger::render(&gates);
    let path = root.join("LEDGER.md");
    if check {
        if std::fs::read_to_string(&path)
            .ok()
            .map(|t| t.replace("\r\n", "\n"))
            .as_deref()
            != Some(md.as_str())
        {
            eprintln!("LEDGER.md is stale; run `cargo run -p nexus-ledger`");
            return ExitCode::FAILURE;
        }
    } else if let Err(e) = std::fs::write(&path, md) {
        eprintln!("cannot write LEDGER.md: {e}");
        return ExitCode::FAILURE;
    }
    for (state, n) in nexus_ledger::counts(&gates) {
        println!("{state:12} {n}");
    }
    ExitCode::SUCCESS
}
