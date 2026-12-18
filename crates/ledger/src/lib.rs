//! Gate ledger: parse `LEDGER.yaml`, enforce its rules against the repository, and render
//! `LEDGER.md`. The format is a strict subset of YAML (one gate per `- id:` block, quoted
//! strings, string lists) so no YAML dependency is needed.
use std::fmt::Write as _;
use std::path::Path;

pub const STATES: [&str; 5] = [
    "NOT_STARTED",
    "IN_PROGRESS",
    "IMPLEMENTED",
    "BLOCKED",
    "VERIFIED",
];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Gate {
    pub id: String,
    pub title: String,
    pub acceptance: String,
    pub state: String,
    pub tests: Vec<String>,
    pub evidence: Vec<String>,
    pub gaps: Vec<String>,
}

fn unquote(s: &str, line: usize) -> Result<String, String> {
    let s = s.trim();
    let inner = s
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .ok_or_else(|| format!("line {line}: expected a quoted string, found {s}"))?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(e @ ('\\' | '"')) => out.push(e),
                _ => return Err(format!("line {line}: bad escape")),
            },
            '"' => return Err(format!("line {line}: unescaped quote")),
            c => out.push(c),
        }
    }
    Ok(out)
}

pub fn parse(text: &str) -> Result<Vec<Gate>, String> {
    let mut gates: Vec<Gate> = Vec::new();
    let mut list: Option<&'static str> = None;
    for (n, raw) in text.lines().enumerate() {
        let line = n + 1;
        if raw.trim().is_empty() || raw.starts_with('#') {
            continue;
        }
        if let Some(id) = raw.strip_prefix("- id: ") {
            gates.push(Gate {
                id: id.trim().to_string(),
                ..Gate::default()
            });
            list = None;
            continue;
        }
        let g = gates
            .last_mut()
            .ok_or_else(|| format!("line {line}: content before the first gate"))?;
        if let Some(item) = raw.strip_prefix("    - ") {
            let v = unquote(item, line)?;
            match list {
                Some("tests") => g.tests.push(v),
                Some("evidence") => g.evidence.push(v),
                Some("gaps") => g.gaps.push(v),
                _ => return Err(format!("line {line}: list item outside a list")),
            }
            continue;
        }
        let Some(rest) = raw.strip_prefix("  ") else {
            return Err(format!("line {line}: unexpected indentation"));
        };
        let (key, value) = rest
            .split_once(':')
            .ok_or_else(|| format!("line {line}: expected key: value"))?;
        let value = value.trim();
        list = None;
        match key {
            "title" => g.title = unquote(value, line)?,
            "acceptance" => g.acceptance = unquote(value, line)?,
            "state" => g.state = value.to_string(),
            "tests" | "evidence" | "gaps" => {
                let k: &'static str = match key {
                    "tests" => "tests",
                    "evidence" => "evidence",
                    _ => "gaps",
                };
                match value {
                    "" => list = Some(k),
                    "[]" => {}
                    _ => return Err(format!("line {line}: {key} must be [] or a list")),
                }
            }
            _ => return Err(format!("line {line}: unknown key {key}")),
        }
    }
    Ok(gates)
}

fn expected_ids() -> Vec<String> {
    ('A'..='T')
        .flat_map(|c| (1..=5).map(move |i| format!("{c}{i}")))
        .collect()
}

/// Check the ledger against its rules and the repository at `root`. Returns every problem.
pub fn validate(gates: &[Gate], root: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    let ids: Vec<String> = gates.iter().map(|g| g.id.clone()).collect();
    if ids != expected_ids() {
        errs.push("ledger must list exactly the gates A1..T5 in order".to_string());
    }
    for g in gates {
        let at = |m: &str| format!("{}: {m}", g.id);
        if !STATES.contains(&g.state.as_str()) {
            errs.push(at(&format!("unknown state {}", g.state)));
        }
        if g.title.is_empty() || g.acceptance.is_empty() {
            errs.push(at("title and acceptance are required"));
        }
        match g.state.as_str() {
            "VERIFIED" => {
                if g.tests.is_empty() || g.evidence.is_empty() {
                    errs.push(at("VERIFIED requires tests and evidence"));
                }
                if !g.gaps.is_empty() {
                    errs.push(at("VERIFIED cannot have open gaps"));
                }
            }
            "IMPLEMENTED" => {
                if g.tests.is_empty() {
                    errs.push(at("IMPLEMENTED requires at least one test"));
                }
            }
            "NOT_STARTED" if !g.tests.is_empty() || !g.evidence.is_empty() => {
                errs.push(at("NOT_STARTED cannot cite tests or evidence"));
            }
            "BLOCKED" if g.gaps.is_empty() => {
                errs.push(at("BLOCKED must name the blocker in gaps"))
            }
            _ => {}
        }
        if g.state == "IN_PROGRESS" && g.gaps.is_empty() {
            errs.push(at("an unfinished gate must list what is missing"));
        }
        for t in &g.tests {
            let Some((file, func)) = t.split_once("::") else {
                errs.push(at(&format!("test reference {t} must be path::function")));
                continue;
            };
            match std::fs::read_to_string(root.join(file)) {
                Err(_) => errs.push(at(&format!("test file {file} does not exist"))),
                Ok(src) => {
                    let declared = src.lines().zip(src.lines().skip(1)).any(|(a, b)| {
                        a.contains("#[test]")
                            && (b.contains(&format!("fn {func}("))
                                || a.contains(&format!("fn {func}(")))
                    }) || src.contains(&format!("#[test] fn {func}("));
                    if !declared {
                        errs.push(at(&format!("{file} has no #[test] fn {func}")));
                    }
                }
            }
        }
        for e in &g.evidence {
            if !root.join(e).is_file() {
                errs.push(at(&format!("evidence {e} does not exist")));
            }
        }
    }
    errs
}

pub fn counts(gates: &[Gate]) -> Vec<(&'static str, usize)> {
    STATES
        .iter()
        .map(|s| (*s, gates.iter().filter(|g| g.state == *s).count()))
        .collect()
}

fn md_escape(s: &str) -> String {
    s.replace('|', "\\|")
}

/// Human summary. Deterministic, so CI can require it to match the YAML.
pub fn render(gates: &[Gate]) -> String {
    let mut s = String::new();
    s.push_str("# Gate ledger\n\nGenerated from `LEDGER.yaml` by `cargo run -p nexus-ledger`. Do not edit by hand.\n\n");
    s.push_str("| State | Gates |\n|---|---|\n");
    for (state, n) in counts(gates) {
        let _ = writeln!(s, "| {state} | {n} |");
    }
    let _ = writeln!(s, "| **Total** | {} |\n", gates.len());
    s.push_str("VERIFIED needs tests and evidence with no open gaps. IMPLEMENTED means code and tests exist but qualification is pending.\n\n");
    s.push_str("## By campaign\n\n| Campaign | ");
    s.push_str(&STATES.join(" | "));
    s.push_str(" |\n|---|");
    s.push_str(&"---|".repeat(STATES.len()));
    s.push('\n');
    for c in 'A'..='T' {
        let group: Vec<&Gate> = gates.iter().filter(|g| g.id.starts_with(c)).collect();
        let _ = write!(s, "| {c} |");
        for st in STATES {
            let _ = write!(s, " {} |", group.iter().filter(|g| g.state == st).count());
        }
        s.push('\n');
    }
    s.push_str(
        "\n## Gates\n\n| Gate | State | Title | Tests | Open gaps |\n|---|---|---|---|---|\n",
    );
    for g in gates {
        let gaps = if g.gaps.is_empty() {
            "-".to_string()
        } else {
            g.gaps
                .iter()
                .map(|x| md_escape(x))
                .collect::<Vec<_>>()
                .join("; ")
        };
        let _ = writeln!(
            s,
            "| {} | {} | {} | {} | {} |",
            g.id,
            g.state,
            md_escape(&g.title),
            g.tests.len(),
            gaps
        );
    }
    s
}
