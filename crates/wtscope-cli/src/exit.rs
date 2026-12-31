//! Exit codes, and errors on their way to the user.

use wtscope_core::Error;

/// The gate found files that are changed in more than one worktree.
pub(crate) const OVERLAP: u8 = 1;
/// `merge-check` found a conflict.
pub(crate) const CONFLICT: u8 = 1;
/// `identity` found somebody else than it should be.
pub(crate) const MISMATCH: u8 = 1;
/// The gate could not look everywhere, so there is no "no".
pub(crate) const INCOMPLETE: u8 = 2;

/// Why wtscope has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The command line makes no sense.
    Usage,
    /// There is no repository, Git failed, or the base is missing.
    Git,
    /// A configuration file is broken, or asks for more than it may.
    Config,
}

impl Kind {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Usage | Self::Git => 2,
            Self::Config => 3,
        }
    }

    /// The name used in JSON.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Git => "git",
            Self::Config => "config",
        }
    }
}

/// An error with the message for the user.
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

    pub(crate) fn config(message: impl Into<String>) -> Self {
        Self {
            kind: Kind::Config,
            message: message.into(),
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self {
            kind: match error {
                Error::Outside(_) => Kind::Usage,
                _ => Kind::Git,
            },
            message: error.to_string(),
        }
    }
}
