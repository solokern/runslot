//! Exit codes of runslot itself. The code of a command that ran is passed on unchanged.

#![forbid(unsafe_code)]

use runslot_core::{Error, InvalidName};

/// Something is in the way, and trying again later may work. `EX_TEMPFAIL` in `sysexits.h`.
pub(crate) const BUSY: u8 = 75;
/// The time limit was reached, as in GNU `timeout`.
pub(crate) const TIMED_OUT: u8 = 124;

/// Why runslot could not do its job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The command line makes no sense.
    Usage,
    /// A safety rule or a configuration file stands in the way.
    Refused,
    /// What was asked for is not there.
    NotFound,
    /// Not on this operating system.
    #[cfg_attr(target_os = "macos", allow(dead_code, reason = "macOS has everything"))]
    Unsupported,
    /// The operating system did not cooperate.
    Failed,
}

impl Kind {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Usage => 2,
            Self::Refused => 3,
            Self::NotFound | Self::Unsupported | Self::Failed => 1,
        }
    }

    /// The name used in JSON.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Refused => "refused",
            Self::NotFound => "not_found",
            Self::Unsupported => "unsupported",
            Self::Failed => "failed",
        }
    }
}

/// An error on its way to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) kind: Kind,
    pub(crate) message: String,
}

pub(crate) type Result<T> = std::result::Result<T, Failure>;

impl Failure {
    pub(crate) fn usage(message: impl Into<String>) -> Self {
        Self {
            kind: Kind::Usage,
            message: message.into(),
        }
    }

    pub(crate) fn refused(message: impl Into<String>) -> Self {
        Self {
            kind: Kind::Refused,
            message: message.into(),
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let kind = match error {
            Error::Refused(_) => Kind::Refused,
            Error::NotFound(_) => Kind::NotFound,
            _ => Kind::Failed,
        };
        let message = error.to_string();
        Self { kind, message }
    }
}

impl From<InvalidName> for Failure {
    fn from(error: InvalidName) -> Self {
        Self::usage(error.to_string())
    }
}
