//! Which linked worktrees can go.

use crate::{
    CleanupCommand, DEFAULT_PROTECTED, Error, Name, Problem, Repo, Result, Worktree,
    history::full_name,
    inspect::{Findings, inspect},
    protect,
    state::{self, git_dir},
    status::Detail,
};
use std::{
    collections::HashSet,
    ffi::OsStr,
    path::Component,
    time::{Duration, SystemTime},
};

/// A reason to keep a worktree, in the order in which they are given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    /// Its folder is gone. `git worktree prune` forgets it.
    Missing,
    /// Somebody locked it.
    Locked,
    /// It is the one you are in.
    Current,
    /// Git could not inspect it.
    StatusFailed,
    /// A rebase, merge, cherry-pick, revert or bisect is not finished.
    InProgress,
    /// It has uncommitted or untracked files.
    Dirty,
    /// Another worktree lies inside, and would be deleted with it.
    HasNestedWorktree,
    /// A submodule is checked out in it, so Git only removes it with `--force`.
    HasSubmodules,
    /// Its branch is the base, or one that is always kept.
    Protected,
    /// It has commits that the base does not have.
    Unmerged,
    /// It has such commits, but it was probably merged as a single one: its upstream is gone, or
    /// all its changes are in the base. Have a look, then delete it yourself.
    ReviewSquashMerged,
    /// Nobody has committed on its branch yet. An agent may have just started there.
    NoCommitsYet,
    /// It was used more recently than asked for.
    Recent,
}

impl Reason {
    /// The name in JSON.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Locked => "locked",
            Self::Current => "current",
            Self::StatusFailed => "status_failed",
            Self::InProgress => "in_progress",
            Self::Dirty => "dirty",
            Self::HasNestedWorktree => "has_nested_worktree",
            Self::HasSubmodules => "has_submodules",
            Self::Protected => "protected",
            Self::Unmerged => "unmerged",
            Self::ReviewSquashMerged => "review_squash_merged",
            Self::NoCommitsYet => "no_commits_yet",
            Self::Recent => "recent",
        }
    }
}

/// What to keep on top of what is always kept.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    /// Patterns of branches to keep, on top of [`DEFAULT_PROTECTED`]. `*` stands for any number of
    /// characters and `?` for one.
    pub protected: Vec<String>,
    /// Keep what was used within this time.
    pub min_age: Duration,
    /// Write commands for this folder, with `git -C`, instead of for the current one.
    pub command_folder: Option<Name>,
}

/// The verdict on one linked worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// An index into [`Repo::worktrees`].
    pub worktree: usize,
    /// Every reason to keep it. Empty if it is safe to remove.
    pub reasons: Vec<Reason>,
    /// Whether the base has all its commits. `None` if unknown.
    pub merged: Option<bool>,
    /// Commits that the base does not have.
    pub ahead: Option<usize>,
    /// For a branch that is not merged, whether all its changes are in the base anyway.
    pub changes_in_base: Option<bool>,
    /// Uncommitted and untracked entries.
    pub dirty: Option<usize>,
    /// Ignored files and folders, which are deleted along with the worktree. A folder is one.
    pub ignored: Vec<Name>,
    /// Its branch had an upstream, which no longer exists.
    pub upstream_gone: bool,
    /// The time since `HEAD` last moved.
    pub idle: Option<Duration>,
    /// What cleans it up, in this order. Empty unless it is safe, or if a name in it cannot be
    /// written down.
    pub commands: Vec<CleanupCommand>,
}

impl Candidate {
    /// Whether nothing would be lost, apart from ignored files.
    #[must_use]
    pub fn is_safe(&self) -> bool {
        self.reasons.is_empty()
    }
}

/// The answer of [`Repo::stale`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stale {
    /// One for each linked worktree. The main one cannot be removed and is left out.
    pub candidates: Vec<Candidate>,
    /// What could not be inspected. Those worktrees are never safe to remove.
    pub problems: Vec<Problem>,
    /// Worktrees where a filter such as Git LFS did not run, so that they may look dirty.
    pub unfiltered: Vec<usize>,
}

impl Repo {
    /// Decides for every linked worktree whether it can go. Changes nothing.
    ///
    /// # Errors
    ///
    /// Without a base, because nothing can be called merged then.
    pub fn stale(&self, policy: &Policy) -> Result<Stale> {
        if self.base.is_none() {
            let why = "no base branch found. Name one with --base";
            return Err(Error::NoBase(why.to_owned()));
        }
        let is_linked = |i: usize| self.worktrees.get(i).is_some_and(|w| !w.main);
        let (findings, gone) = inspect(self, is_linked, Detail::Ignored, &[], || {
            self.gone_upstreams()
        });
        let gone = gone.unwrap_or_default();
        let mut stale = Stale::default();
        for (i, (worktree, found)) in self.worktrees.iter().zip(&findings).enumerate() {
            if worktree.main {
                continue;
            }
            for error in found.errors() {
                stale.problems.push(Problem {
                    worktree: Some(i),
                    error,
                });
            }
            stale.unfiltered.extend(found.unfiltered.then_some(i));
            let is_gone = worktree.branch.as_ref().is_some_and(|b| gone.contains(b));
            stale
                .candidates
                .push(self.judge(i, worktree, found, is_gone, policy));
        }
        Ok(stale)
    }

    fn judge(
        &self,
        index: usize,
        worktree: &Worktree,
        found: &Findings,
        upstream_gone: bool,
        policy: &Policy,
    ) -> Candidate {
        let status = found
            .status
            .as_ref()
            .and_then(|status| status.as_ref().ok());
        let branch = found
            .branch
            .as_ref()
            .and_then(|branch| branch.as_ref().ok());
        let state = git_dir(worktree.path.as_path()).filter(|_| !worktree.missing);
        let moved = state.as_deref().and_then(state::last_move);
        let ahead = branch.map(|branch| branch.ahead);
        let mut candidate = Candidate {
            worktree: index,
            reasons: Vec::new(),
            merged: ahead.map(|ahead| ahead == 0),
            ahead,
            changes_in_base: branch.filter(|b| b.ahead > 0).and_then(|b| b.landed),
            dirty: status.map(|status| status.changes.len()),
            ignored: status.map_or_else(Vec::new, |status| status.ignored.clone()),
            upstream_gone,
            // A clock that went backwards says nothing about the age.
            idle: moved.and_then(|time| SystemTime::now().duration_since(time).ok()),
            commands: Vec::new(),
        };
        let merged = candidate.merged == Some(true);
        let squashed = upstream_gone || candidate.changes_in_base == Some(true);
        let has_commit = worktree.head.is_some();
        let inspected = worktree.missing || (status.is_some() && (branch.is_some() || !has_commit));
        let reasons = [
            (worktree.missing, Reason::Missing),
            (worktree.locked.is_some(), Reason::Locked),
            (self.current == Some(index), Reason::Current),
            (!inspected, Reason::StatusFailed),
            (worktree.operation.is_some(), Reason::InProgress),
            (candidate.dirty.is_some_and(|n| n > 0), Reason::Dirty),
            (
                !worktree.missing && !self.nested_in(index).is_empty(),
                Reason::HasNestedWorktree,
            ),
            (
                // Git looks at the folder, even if the submodule itself is gone.
                status.is_some_and(|status| status.has_submodules)
                    || state.is_some_and(|dir| dir.join("modules").is_dir()),
                Reason::HasSubmodules,
            ),
            (self.is_protected(worktree, policy), Reason::Protected),
            (
                candidate.merged == Some(false) && !squashed,
                Reason::Unmerged,
            ),
            (
                candidate.merged == Some(false) && squashed,
                Reason::ReviewSquashMerged,
            ),
            (
                inspected && (!has_commit || merged && self.is_unused(worktree)),
                Reason::NoCommitsYet,
            ),
            (
                // Without a known age, it may have been used a minute ago.
                !worktree.missing && candidate.idle.unwrap_or_default() < policy.min_age,
                Reason::Recent,
            ),
        ];
        candidate.reasons = reasons
            .into_iter()
            .filter_map(|(holds, r)| holds.then_some(r))
            .collect();
        if candidate.is_safe() {
            candidate.commands = cleanup(worktree, policy);
        }
        candidate
    }

    fn is_protected(&self, worktree: &Worktree, policy: &Policy) -> bool {
        let Some(branch) = worktree.branch.as_ref().map(Name::as_bytes) else {
            return false;
        };
        let added = policy.protected.iter().map(String::as_str);
        let mut patterns = DEFAULT_PROTECTED.into_iter().chain(added);
        self.base
            .as_ref()
            .is_some_and(|base| base.branches().contains(&branch))
            || patterns.any(|pattern| protect::matches(pattern.as_bytes(), branch))
    }

    /// Whether nobody has committed on the branch of this worktree yet.
    fn is_unused(&self, worktree: &Worktree) -> bool {
        let Some(branch) = &worktree.branch else {
            return false;
        };
        let is_name = |part: Component<'_>| matches!(part, Component::Normal(_));
        if !branch.as_path().components().all(is_name) {
            return false;
        }
        let file = self
            .common_dir
            .join("logs/refs/heads")
            .join(branch.as_path());
        if file.exists() {
            // A history that is too long to read is one of use.
            let log = state::read(&file, 64 * 1024);
            return log.is_some_and(|log| state::is_unused(&log, branch));
        }
        // No history, or in the newer format of Git, which only Git can read.
        let name = full_name(branch);
        let args = [
            "log",
            "--walk-reflogs",
            "--no-show-signature",
            "--format=x%x09%gs",
        ];
        let args = args.map(OsStr::new);
        let args = [&args[..], &[name.as_os_str(), OsStr::new("--")]].concat();
        let log = self.git.run_with(&self.common_dir, &args, Vec::new());
        // The newest entry comes first. If nobody can tell, the worktree stays.
        log.map_or(true, |log| {
            let mut lines: Vec<&[u8]> = log.split(|b| *b == b'\n').collect();
            lines.reverse();
            state::is_unused(&lines.join(&b'\n'), branch)
        })
    }

    /// Branches in worktrees whose upstream is configured and does not exist.
    fn gone_upstreams(&self) -> Option<HashSet<Name>> {
        let refs: Vec<Name> = self.branches().into_iter().map(full_name).collect();
        if refs.is_empty() {
            return None;
        }
        let format = "--format=%(refname)%00%(upstream:track,nobracket)";
        let mut args = vec![OsStr::new("for-each-ref"), OsStr::new(format)];
        args.extend(refs.iter().map(Name::as_os_str));
        let output = self
            .git
            .run_with(&self.common_dir, &args, Vec::new())
            .ok()?;
        let lines = output.split(|b| *b == b'\n');
        let gone =
            lines.filter_map(|line| line.strip_suffix(b"\0gone")?.strip_prefix(b"refs/heads/"));
        Some(gone.map(Name::from).collect())
    }
}

/// Both commands or none: half of a cleanup would be a surprise.
fn cleanup(worktree: &Worktree, policy: &Policy) -> Vec<CleanupCommand> {
    let folder = policy.command_folder.as_ref();
    let mut commands = vec![CleanupCommand::remove_worktree(folder, &worktree.path)];
    let branch = worktree.branch.as_ref();
    commands.extend(branch.map(|branch| CleanupCommand::delete_branch(folder, branch)));
    commands
        .into_iter()
        .collect::<Option<_>>()
        .unwrap_or_default()
}
