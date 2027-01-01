//! The library behind [`wtscope`](https://github.com/solokern/wtscope).
//!
//! It looks at all Git worktrees of a repository in parallel and tells which files are changed in
//! more than one of them, and which worktrees can be removed without losing anything. It never
//! writes to the repository, never prints and never exits.
//!
//! [`Repo::discover`] finds the worktrees. From there, [`Repo::overview`], [`Repo::overlaps`] and
//! [`Repo::stale`] each answer one question. [`MergeCheck::run`] and [`Identity::inspect`] are for the
//! moment before a merge and before a push, and need no list of worktrees.
//!
//! ```no_run
//! use wtscope_core::{Query, Repo, Scope};
//!
//! let repo = Repo::discover(&Query::new("."))?;
//! let overlaps = repo.overlaps(&Scope::All)?;
//! for overlap in &overlaps.files {
//!     let owners = overlap.touches.iter().filter_map(|t| repo.worktrees.get(t.worktree));
//!     let owners: Vec<String> = owners.map(|worktree| worktree.label()).collect();
//!     println!("{}: {}", overlap.file, owners.join(", "));
//! }
//! // No overlap means nothing unless everything could be inspected.
//! assert!(overlaps.is_complete());
//! # Ok::<(), wtscope_core::Error>(())
//! ```
//!
//! Branches, paths and messages come out of the repository, so somebody else may have written
//! them. They are a [`Name`], which only turns into text without control characters.

#![forbid(unsafe_code)]

mod base;
mod command;
mod content;
mod error;
mod gh;
mod git;
mod history;
mod identity;
mod inspect;
mod merge;
mod monitor;
mod name;
mod overlap;
mod overview;
mod pool;
mod process;
mod protect;
mod remote;
mod repo;
mod scratch;
mod stale;
mod state;
mod status;
mod submodule;
mod worktree;

pub use base::{Base, BaseChoice, DEFAULT_BASES};
pub use command::{CleanupCommand, shell_quote};
pub use error::{Error, Result};
pub use gh::NoAccount;
pub use identity::{Expected, Identity, Mismatch, Override};
pub use inspect::Problem;
pub use merge::MergeCheck;
pub use name::{Name, clean};
pub use overlap::{Overlap, Overlaps, Scope, Touch};
pub use overview::{Overview, Summary};
pub use protect::DEFAULT_PROTECTED;
pub use remote::Remote;
pub use repo::{Query, Repo};
pub use stale::{Candidate, Policy, Reason, Stale};
pub use state::Operation;
pub use status::Counts;
pub use worktree::{Worktree, short};
