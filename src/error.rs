//! Errors shared by every module.

use std::fmt;

/// Everything that makes a command exit with status 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Missing or invalid hotspot settings (`.env`, environment or flags).
    Config(String),
    /// The operating system cannot manage the hotspot.
    Hotspot(String),
    /// The Wi-Fi adapter is restarting: the same call works moments later.
    Busy(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Config(message) | Error::Hotspot(message) | Error::Busy(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Quote `value` the way Python's `repr` does, as messages always have.
pub fn quote(value: &str) -> String {
    let delimiter = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push(delimiter);
    for c in value.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            c if c == delimiter => {
                quoted.push('\\');
                quoted.push(c);
            }
            c => quoted.push(c),
        }
    }
    quoted.push(delimiter);
    quoted
}

#[cfg(test)]
mod tests {
    use super::quote;

    #[test]
    fn quote_matches_python_repr() {
        assert_eq!(quote("eth9"), "'eth9'");
        assert_eq!(quote("Alice's iPhone"), "\"Alice's iPhone\"");
        assert_eq!(quote("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(quote("C:\\x\n"), "'C:\\\\x\\n'");
    }
}
