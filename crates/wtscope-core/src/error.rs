//! The one error type of this crate.

use crate::Name;
use std::{fmt, io, time::Duration};

/// Why there is no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// `PATH` has no `git`.
    NoGit,
    /// Git ran and said no.
    Git {
        /// The Git command, such as `status`.
        command: String,
        /// The line of its error output that explains it.
        message: Name,
    },
    /// Git did not finish in time and was stopped.
    Timeout {
        /// The Git command, such as `status`.
        command: String,
        /// The time limit.
        limit: Duration,
    },
    /// Git printed more than this crate is willing to keep in memory, and was stopped.
    TooMuchOutput {
        /// The Git command, such as `status`.
        command: String,
        /// The limit in bytes.
        limit: usize,
    },
    /// Git printed something that this crate does not understand. Guessing would hide changes.
    Unexpected {
        /// The Git command, such as `status`.
        command: String,
        /// The part that made no sense.
        output: Name,
    },
    /// The operating system said no.
    Io {
        /// What was being attempted, such as `start git`.
        context: String,
        /// The reason the operating system gave.
        reason: String,
    },
    /// The Git in `PATH` cannot do what was asked.
    OldGit {
        /// Its version, such as `2.34`.
        found: String,
        /// The first version that can.
        needed: &'static str,
    },
    /// Two commits have no common ancestor, so Git refuses to merge them.
    Unrelated {
        /// The commit to merge into.
        base: Name,
        /// The commit to merge.
        head: Name,
    },
    /// No commit to compare with: neither the given revision nor any of the usual branches exists.
    NoBase(String),
    /// The command needs a working tree, and this folder is not in one.
    NoWorktree,
    /// A path that is not in the current worktree.
    Outside(Name),
}

/// A `Result` with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Wraps an I/O error: `.map_err(Error::io("start git"))`.
    pub(crate) fn io(context: impl Into<String>) -> impl FnOnce(io::Error) -> Self {
        let context = context.into();
        move |error| Self::Io {
            context,
            reason: error.to_string(),
        }
    }

    pub(crate) fn unexpected(command: &str, output: &[u8]) -> Self {
        Self::Unexpected {
            command: command.to_owned(),
            output: Name::from(output.get(..80).unwrap_or(output)),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoGit => f.write_str("cannot find git in PATH"),
            Self::Git { command, message } => write!(f, "git {command}: {message}"),
            Self::Timeout { command, limit } => {
                write!(f, "git {command}: stopped after {} s", limit.as_secs_f64())
            }
            Self::TooMuchOutput { command, limit } => {
                write!(f, "git {command}: more than {limit} bytes of output")
            }
            Self::Unexpected { command, output } => {
                write!(f, "git {command}: unexpected output {output:?}")
            }
            Self::Io { context, reason } => write!(f, "cannot {context}: {reason}"),
            Self::OldGit { found, needed } => write!(
                f,
                "this needs Git {needed} or newer, and the git in PATH is {found}. Update it, or put a newer one first in PATH"
            ),
            Self::Unrelated { base, head } => write!(
                f,
                "{base} and {head} have no common commit. In a shallow clone, run git fetch --unshallow first"
            ),
            Self::NoBase(why) => f.write_str(why),
            Self::NoWorktree => f.write_str("this folder is not in a working tree"),
            Self::Outside(path) => write!(f, "{path} is not in the current worktree"),
        }
    }
}

impl std::error::Error for Error {}
