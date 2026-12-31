//! Names of slots and pools.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

const MAX_LENGTH: usize = 64;

/// The name of a slot or a pool, which is also part of a file name.
///
/// There are no capital letters, because `Build` and `build` are the same file on most Macs and
/// two files on Linux.
///
/// ```
/// use runslot_core::Name;
///
/// assert!("ios-build.2".parse::<Name>().is_ok());
/// assert!("../build".parse::<Name>().is_err());
/// ```
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Name(String);

impl Name {
    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// For names that this crate keeps to itself. No user can write one of these.
    #[cfg(target_os = "macos")]
    pub(crate) fn reserved(name: &str) -> Self {
        Self(format!("@{name}"))
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<Name> for String {
    fn from(name: Name) -> Self {
        name.0
    }
}

impl TryFrom<String> for Name {
    type Error = InvalidName;

    fn try_from(name: String) -> Result<Self, InvalidName> {
        name.parse()
    }
}

impl FromStr for Name {
    type Err = InvalidName;

    fn from_str(name: &str) -> Result<Self, InvalidName> {
        let is_plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        let starts_well = name.bytes().next().is_some_and(is_plain);
        let goes_on_well = name.bytes().all(|b| is_plain(b) || b"._-".contains(&b));
        if starts_well && goes_on_well && name.len() <= MAX_LENGTH {
            Ok(Self(name.to_owned()))
        } else {
            Err(InvalidName)
        }
    }
}

/// The text cannot be the name of a slot or a pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidName;

impl fmt::Display for InvalidName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a name has 1 to {MAX_LENGTH} lower-case letters, digits, dots, dashes and underscores, \
             and starts with a letter or a digit"
        )
    }
}

impl std::error::Error for InvalidName {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_harmless_file_names() {
        for good in ["build", "0", "ios-build.2", "a_b", &"x".repeat(64)] {
            assert!(good.parse::<Name>().is_ok(), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            ".x",
            "-x",
            "a/b",
            "../a",
            "Build",
            "a b",
            "a\n",
            "é",
            "@sim",
            &"x".repeat(65),
        ] {
            assert_eq!(bad.parse::<Name>(), Err(InvalidName), "{bad}");
        }
    }
}
