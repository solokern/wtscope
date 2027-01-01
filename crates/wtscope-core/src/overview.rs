//! One line per worktree, and where they collide.

use crate::{
    Counts, Overlaps, Repo, history,
    inspect::inspect,
    overlap::{Filter, per_worktree},
    status::Detail,
};
use std::collections::BTreeSet;

/// The state of one worktree. Whatever is `None` could not be found out, or does not apply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Uncommitted files by state.
    pub counts: Option<Counts>,
    /// Commits that the base does not have.
    pub ahead: Option<usize>,
    /// Commits of the base that are missing here.
    pub behind: Option<usize>,
    /// How many files it has changed differently than some other worktree.
    pub overlaps: usize,
}

/// The answer of [`Repo::overview`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overview {
    /// One for each of [`Repo::worktrees`], in the same order.
    pub worktrees: Vec<Summary>,
    /// All overlaps, as with [`Scope::All`](crate::Scope::All).
    pub overlaps: Overlaps,
}

impl Repo {
    /// Looks at every worktree once and sums it up. Trouble with one of them ends up in
    /// [`Overlaps::problems`].
    #[must_use]
    pub fn overview(&self) -> Overview {
        let all: Vec<usize> = (0..self.worktrees.len()).collect();
        let heads: BTreeSet<&str> = self.heads(&all);
        let (findings, behind) = inspect(
            self,
            |_| true,
            Detail::Files,
            &[],
            || {
                self.base.as_ref().map(|base| {
                    history::behind(
                        &self.git,
                        &self.common_dir,
                        &base.id,
                        &heads,
                        &self.branches(),
                    )
                })
            },
        );
        let overlaps = self.compare(&findings, &Filter::All);
        let shared = per_worktree(&overlaps.files);
        let worktrees = self.worktrees.iter().zip(&findings).enumerate();
        let worktrees = worktrees.map(|(i, (worktree, found))| {
            let status = found
                .status
                .as_ref()
                .and_then(|status| status.as_ref().ok());
            let branch = found
                .branch
                .as_ref()
                .and_then(|branch| branch.as_ref().ok());
            let head = worktree.head.as_ref().filter(|_| worktree.is_active());
            Summary {
                counts: status.map(crate::status::Status::counts),
                ahead: branch.map(|branch| branch.ahead),
                behind: head.and_then(|head| behind.as_ref()?.get(head).copied()),
                overlaps: shared.get(&i).copied().unwrap_or_default(),
            }
        });
        Overview {
            worktrees: worktrees.collect(),
            overlaps,
        }
    }
}
