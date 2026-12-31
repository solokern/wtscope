//! Looks at all worktrees at once. Every command builds on this.

use crate::{
    Error, Name, Repo, Result,
    git::{Filters, Git},
    history::{self, Branch},
    pool,
    state::{self, git_dir},
    status::{self, Change, Detail, Status},
    submodule,
};
use std::{borrow::Cow, collections::BTreeSet, path::Path};

/// Why something could not be found out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The worktree that it is about, as an index into [`Repo::worktrees`]. `None` for all.
    pub worktree: Option<usize>,
    /// The reason.
    pub error: Error,
}

/// What is known about one worktree.
#[derive(Clone, Debug, Default)]
pub(crate) struct Findings {
    /// `None` if there is no working tree.
    pub(crate) status: Option<Result<Status>>,
    /// `None` without a commit or without a base.
    pub(crate) branch: Option<Result<Branch>>,
    /// Files may be listed as changed only because their filter did not run.
    pub(crate) unfiltered: bool,
}

impl Findings {
    /// Everything that went wrong here.
    pub(crate) fn errors(&self) -> impl Iterator<Item = Error> {
        let status = self
            .status
            .as_ref()
            .and_then(|status| status.as_ref().err());
        let branch = self
            .branch
            .as_ref()
            .and_then(|branch| branch.as_ref().err());
        [status, branch].into_iter().flatten().cloned()
    }
}

/// One unit of work. The slowest chain of them starts first.
enum Job {
    History,
    Extra,
    Status(usize),
}

enum Done<E> {
    History(std::collections::HashMap<String, Result<Branch>>),
    Extra(E),
    Status(usize, Result<Status>, bool),
}

/// Runs `git status` in every worktree for which `wanted` holds, compares its commits with the
/// base, and does `extra` at the same time.
pub(crate) fn inspect<E: Default + Send>(
    repo: &Repo,
    wanted: impl Fn(usize) -> bool,
    detail: Detail,
    extra: impl Fn() -> E + Sync,
) -> (Vec<Findings>, E) {
    let active = |i: &usize| {
        repo.worktrees
            .get(*i)
            .is_some_and(crate::Worktree::is_active)
    };
    let indexes: Vec<usize> = (0..repo.worktrees.len()).filter(|i| wanted(*i)).collect();
    let mut jobs = vec![Job::History, Job::Extra];
    jobs.extend(indexes.iter().copied().filter(active).map(Job::Status));
    let done = pool::map(&jobs, |job| match *job {
        Job::Extra => Done::Extra(extra()),
        Job::History => {
            let base = repo.base.as_ref();
            Done::History(base.map_or_else(Default::default, |base| {
                history::since(&repo.git, &repo.common_dir, &base.id, &repo.heads(&indexes))
            }))
        }
        Job::Status(i) => {
            let (status, unfiltered) = status_of(repo, i, detail);
            Done::Status(i, status, unfiltered)
        }
    });
    let mut findings = vec![Findings::default(); repo.worktrees.len()];
    let mut result = E::default();
    for done in done {
        match done {
            Done::Extra(extra) => result = extra,
            Done::History(branches) => {
                for i in indexes.iter().copied().filter(active) {
                    let head = repo.worktrees.get(i).and_then(|w| w.head.as_ref());
                    if let (Some(findings), Some(head)) = (findings.get_mut(i), head) {
                        findings.branch = branches.get(head).cloned();
                    }
                }
            }
            Done::Status(i, status, unfiltered) => {
                if let Some(findings) = findings.get_mut(i) {
                    findings.status = Some(status);
                    findings.unfiltered = unfiltered;
                }
            }
        }
    }
    (findings, result)
}

fn status_of(repo: &Repo, index: usize, detail: Detail) -> (Result<Status>, bool) {
    let Some(worktree) = repo.worktrees.get(index) else {
        return (Err(Error::NoWorktree), false);
    };
    let path = worktree.path.as_path();
    let nested = match detail {
        Detail::Files => repo.nested_in(index),
        // Here they matter: who removes a worktree also removes those inside.
        Detail::Ignored => BTreeSet::new(),
    };
    let look = || {
        let filters = filters_of(repo, path)?;
        let mut status = status::status(&repo.git, &filters, path, detail, &nested)?;
        let mut unfiltered = may_be_unfiltered(&filters, &status, path, &repo.common_dir);
        unfiltered |= add_submodules(&repo.git, path, &mut status)?;
        Ok((status, unfiltered))
    };
    match look() {
        Ok((status, unfiltered)) => (Ok(status), unfiltered),
        Err(error) => (Err(error), false),
    }
}

/// Looks into each submodule, and into those inside of it. Returns whether a filter did not run.
fn add_submodules(git: &Git, worktree: &Path, status: &mut Status) -> Result<bool> {
    let mut unfiltered = false;
    for name in submodule::populated(git, worktree)? {
        status.has_submodules = true;
        if status.changes.iter().any(|change| change.path == name) {
            continue;
        }
        let path = worktree.join(name.as_path());
        let filters = git.filters(&path)?;
        let mut inner = status::status(git, &filters, &path, Detail::Files, &BTreeSet::new())?;
        let attributes = git_dir(&path).unwrap_or_else(|| path.join(".git"));
        unfiltered |= may_be_unfiltered(&filters, &inner, &path, &attributes);
        unfiltered |= add_submodules(git, &path, &mut inner)?;
        if !inner.changes.is_empty() {
            status.changes.push(Change::in_submodule(name));
        }
    }
    Ok(unfiltered)
}

/// Filters are looked up once, unless this worktree may have settings of its own, from a file or
/// from an include with a condition.
fn filters_of<'a>(repo: &'a Repo, worktree: &Path) -> Result<Cow<'a, Filters>> {
    let own_settings = || git_dir(worktree).is_some_and(|dir| dir.join("config.worktree").exists());
    if repo.filters.vary || own_settings() {
        return repo.git.filters(worktree).map(Cow::Owned);
    }
    Ok(Cow::Borrowed(&repo.filters))
}

/// Whether files may be listed as changed only because their filter did not run.
fn may_be_unfiltered(filters: &Filters, status: &Status, worktree: &Path, git_dir: &Path) -> bool {
    let files = [
        worktree.join(".gitattributes"),
        git_dir.join("info/attributes"),
    ];
    let is_used = |text: Vec<u8>| text.windows(7).any(|part| part == b"filter=");
    filters.any()
        && status.changes.iter().any(Change::is_unstaged)
        && files
            .iter()
            .filter_map(|file| state::read(file, 256 * 1024))
            .any(is_used)
}

impl Repo {
    /// The distinct commits that are checked out in these worktrees.
    pub(crate) fn heads(&self, indexes: &[usize]) -> BTreeSet<&str> {
        let worktrees = indexes.iter().filter_map(|i| self.worktrees.get(*i));
        worktrees
            .filter(|w| w.is_active())
            .filter_map(|w| w.head.as_deref())
            .collect()
    }

    /// The branches that are checked out in a working tree.
    pub(crate) fn branches(&self) -> Vec<&Name> {
        let active = self.worktrees.iter().filter(|w| w.is_active());
        active.filter_map(|w| w.branch.as_ref()).collect()
    }
}
