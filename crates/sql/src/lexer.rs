use crate::error::{err, Code, Result};

pub const MAX_SQL_BYTES: usize = 1 << 20;
pub const MAX_TOKENS: usize = 100_000;
pub const MAX_PARAM: u32 = 65_535;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    /// Unquoted identifier or keyword, folded to lower case.
    Word(String),
    /// Double-quoted identifier, case preserved.
    Quoted(String),
    Int(String),
    Float(String),
    Str(String),
    Param(u32),
    Sym(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub pos: usize,
}

const SYMBOLS: [&str; 18] = [
    "<>", "!=", "<=", ">=", "||", "=", "<", ">", "+", "-", "*", "/", "%", "(", ")", ",", ".", ";",
];

pub fn lex(sql: &str) -> Result<Vec<Token>> {
    if sql.len() > MAX_SQL_BYTES {
        return err(
            Code::TooComplex,
            format!("statement exceeds {MAX_SQL_BYTES} bytes"),
        );
    }
    let b = sql.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        if out.len() >= MAX_TOKENS {
            return err(
                Code::TooComplex,
                format!("statement exceeds {MAX_TOKENS} tokens"),
            );
        }
        let c = b[i];
        let start = i;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"--") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i..].starts_with(b"/*") {
            match sql[i + 2..].find("*/") {
                Some(n) => i += n + 4,
                None => return err(Code::Syntax, format!("unterminated comment at {start}")),
            }
            continue;
        }
        let tok = if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            Tok::Word(sql[start..i].to_ascii_lowercase())
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let mut float = false;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i < b.len() && b[i] == b'.' {
                float = true;
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                float = true;
                i += 1;
                if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
                    i += 1;
                }
                let d = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if d == i {
                    return err(Code::Syntax, format!("malformed number at {start}"));
                }
            }
            if i < b.len() && (b[i].is_ascii_alphabetic() || b[i] == b'_') {
                return err(Code::Syntax, format!("malformed number at {start}"));
            }
            let s = sql[start..i].to_string();
            if float {
                Tok::Float(s)
            } else {
                Tok::Int(s)
            }
        } else if c == b'\'' || c == b'"' {
            let q = c;
            i += 1;
            let mut s = String::new();
            loop {
                let Some(n) = sql[i..].find(q as char) else {
                    return err(Code::Syntax, format!("unterminated quoted text at {start}"));
                };
                s.push_str(&sql[i..i + n]);
                i += n + 1;
                if i < b.len() && b[i] == q {
                    s.push(q as char);
                    i += 1;
                } else {
                    break;
                }
            }
            if q == b'\'' {
                Tok::Str(s)
            } else if s.is_empty() {
                return err(Code::Syntax, format!("zero-length identifier at {start}"));
            } else {
                Tok::Quoted(s)
            }
        } else if c == b'$' {
            i += 1;
            let d = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            match sql[d..i].parse::<u32>() {
                Ok(n) if (1..=MAX_PARAM).contains(&n) => Tok::Param(n),
                _ => {
                    return err(
                        Code::Syntax,
                        format!("invalid parameter reference at {start}"),
                    )
                }
            }
        } else if let Some(s) = SYMBOLS.iter().find(|s| b[i..].starts_with(s.as_bytes())) {
            i += s.len();
            Tok::Sym(s)
        } else {
            let ch = sql[i..].chars().next().unwrap_or('?');
            return err(
                Code::Syntax,
                format!("unexpected character {ch:?} at {start}"),
            );
        };
        out.push(Token { tok, pos: start });
    }
    out.push(Token {
        tok: Tok::Eof,
        pos: b.len(),
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        let t: Vec<_> = lex(
            "SELECT a1, \"Mixed\"\"Q\" FROM t WHERE x <> 'it''s' AND y >= .5e3 -- c\n /* d */ $2;",
        )
        .unwrap()
        .into_iter()
        .map(|t| t.tok)
        .collect();
        assert_eq!(
            t,
            vec![
                Tok::Word("select".into()),
                Tok::Word("a1".into()),
                Tok::Sym(","),
                Tok::Quoted("Mixed\"Q".into()),
                Tok::Word("from".into()),
                Tok::Word("t".into()),
                Tok::Word("where".into()),
                Tok::Word("x".into()),
                Tok::Sym("<>"),
                Tok::Str("it's".into()),
                Tok::Word("and".into()),
                Tok::Word("y".into()),
                Tok::Sym(">="),
                Tok::Float(".5e3".into()),
                Tok::Param(2),
                Tok::Sym(";"),
                Tok::Eof
            ]
        );
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "'open", "\"open", "/* open", "1e", "12abc", "$0", "$70000", "$", "\"\"", "#", "é",
        ] {
            let e = lex(bad).unwrap_err();
            assert_eq!(e.code, Code::Syntax, "{bad}");
        }
        assert_eq!(
            lex(&"x".repeat(MAX_SQL_BYTES + 1)).unwrap_err().code,
            Code::TooComplex
        );
        assert_eq!(
            lex(&"1 ".repeat(MAX_TOKENS + 1)).unwrap_err().code,
            Code::TooComplex
        );
    }
}
