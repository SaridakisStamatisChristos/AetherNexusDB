use std::fmt;

/// Stable error codes. `sqlstate()` values follow PostgreSQL's SQLSTATE assignments so client
/// tooling can branch on them; the codes never change meaning once released.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Code {
    Syntax,
    TooComplex,
    UndefinedTable,
    DuplicateTable,
    UndefinedColumn,
    UndefinedFunction,
    AmbiguousColumn,
    DuplicateColumn,
    DuplicateAlias,
    InvalidTableDefinition,
    TypeMismatch,
    DivisionByZero,
    NumericOutOfRange,
    InvalidTextRepresentation,
    NotNullViolation,
    UniqueViolation,
    GroupingError,
    InvalidOrderBy,
    UndefinedParameter,
    IndeterminateParameter,
    InvalidParameter,
    ParameterCount,
    InvalidLimit,
    FeatureNotSupported,
}

impl Code {
    pub fn sqlstate(self) -> &'static str {
        match self {
            Code::Syntax => "42601",
            Code::TooComplex => "54001",
            Code::UndefinedTable => "42P01",
            Code::DuplicateTable => "42P07",
            Code::UndefinedColumn => "42703",
            Code::UndefinedFunction => "42883",
            Code::AmbiguousColumn => "42702",
            Code::DuplicateColumn => "42701",
            Code::DuplicateAlias => "42712",
            Code::InvalidTableDefinition => "42P16",
            Code::TypeMismatch => "42804",
            Code::DivisionByZero => "22012",
            Code::NumericOutOfRange => "22003",
            Code::InvalidTextRepresentation => "22P02",
            Code::NotNullViolation => "23502",
            Code::UniqueViolation => "23505",
            Code::GroupingError => "42803",
            Code::InvalidOrderBy => "42P10",
            Code::UndefinedParameter => "42P02",
            Code::IndeterminateParameter => "42P18",
            Code::InvalidParameter => "22023",
            Code::ParameterCount => "08P01",
            Code::InvalidLimit => "2201W",
            Code::FeatureNotSupported => "0A000",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlError {
    pub code: Code,
    pub message: String,
}

impl SqlError {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for SqlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({:?}): {}",
            self.code.sqlstate(),
            self.code,
            self.message
        )
    }
}

impl std::error::Error for SqlError {}

pub type Result<T> = std::result::Result<T, SqlError>;

pub(crate) fn err<T>(code: Code, message: impl Into<String>) -> Result<T> {
    Err(SqlError::new(code, message))
}
