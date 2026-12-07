//! One error type for the whole crate. `kind` mirrors the Python exception class name, so messages that
//! Python built from `type(e).__name__` (the MCP server's "Torsyn error in ...") read the same.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: &'static str,
    pub msg: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: &'static str, msg: impl Into<String>) -> Self {
        Error {
            kind,
            msg: msg.into(),
        }
    }

    pub fn value(msg: impl Into<String>) -> Self {
        Self::new("ValueError", msg)
    }

    pub fn type_error(msg: impl Into<String>) -> Self {
        Self::new("TypeError", msg)
    }

    /// Python's KeyError prints the repr of the missing key.
    pub fn key(key: &str) -> Self {
        Self::new("KeyError", crate::pyjson::repr_str(key))
    }

    pub fn runtime(msg: impl Into<String>) -> Self {
        Self::new("RuntimeError", msg)
    }

    /// "Kind: message", as `f"{type(e).__name__}: {e}"`.
    pub fn qualified(&self) -> String {
        format!("{}: {}", self.kind, self.msg)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind as K;
        let kind = match e.kind() {
            K::NotFound => "FileNotFoundError",
            K::PermissionDenied => "PermissionError",
            K::AlreadyExists => "FileExistsError",
            K::InvalidData => "UnicodeDecodeError",
            _ => "OSError",
        };
        Error::new(kind, e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::new("JSONDecodeError", e.to_string())
    }
}
