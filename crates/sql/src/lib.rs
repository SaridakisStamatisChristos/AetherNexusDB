//! AetherNexusDB SQL front end: bounded lexer and parser, typed binder, and a row-at-a-time
//! reference executor over in-memory tables. See `docs/sql-dialect.md` for the supported
//! dialect. Tables here are NOT durable yet; storage integration is a later campaign step.
pub mod ast;
mod bind;
mod error;
mod eval;
mod exec;
mod lexer;
mod parser;
mod value;

pub use error::{Code, Result, SqlError};
pub use exec::{Column, Database, Output, Prepared, Rows, Table};
pub use lexer::{MAX_PARAM, MAX_SQL_BYTES, MAX_TOKENS};
pub use parser::{parse_statements, MAX_DEPTH};
pub use value::{Type, Value};
