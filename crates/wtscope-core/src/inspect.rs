//! Looks at all worktrees at once. Every command builds on this.

use crate::{
    Error, Name, Repo, Result,
    git::Filters,
    history::{self, Branch},
    monitor,
    overlap::is_in,
    pool::{self, Gate},
    state::{self, git_dir},
    status::{self, Change, Detail, Look, Status, Way},
    submodule,
};
use std::{borrow::Cow, collections::BTreeSet, path::Path, sync::OnceLock};

/// How many worktrees to look through at the same time if they are large. APFS serves no more than
/// about four threads at once, and more of them slow each other down. Elsewhere, there is no limit
/// but the one of [`pool`].
const LARGE_AT_ONCE: usize = if cfg!(target_os = "macos") {
    4
} else {
    usize::MAX
};
/// From this size of its index on, a worktree is large. That is about 8,000 files. Below, taking
/// turns costs more than it saves.
const LARGE: u64 = 768 * 1024;
/// Below this size of its index, about 3,000 files, starting Git takes more time than all files.
const SMALL: u64 = 256 * 1024;
/// A monitor first waits for the file system to report everything, which takes about as long as to
/// look through this much of an index, for all worktrees together.
const WORTH_A_MONITOR: u64 = 1024 * 1024;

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
/// base, and does `extra` at the same time. With `paths`, only changes in there are of interest.
pub(crate) fn inspect<E: Default + Send>(
    repo: &Repo,
    wanted: impl Fn(usize) -> bool,
    detail: Detail,
    paths: &[Name],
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
    let crew = Crew {
        repo,
        detail,
        paths,
        size: (jobs.len() as u64).saturating_sub(2),
        gate: Gate::new(LARGE_AT_ONCE),
        has_monitor: OnceLock::new(),
    };
    let done = pool::map(&jobs, |job| match *job {
        Job::Extra => Done::Extra(extra()),
        Job::History => {
            let base = repo.base.as_ref();
            Done::History(base.map_or_else(Default::default, |base| {
                let heads = repo.heads(&indexes);
                history::since(&repo.git, &repo.common_dir, &base.id, &heads, paths)
            }))
        }
        Job::Status(i) => {
            let (status, unfiltered) = crew.status_of(i);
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

/// What the looks at all worktrees have in common.
struct Crew<'a> {
    repo: &'a Repo,
    detail: Detail,
    paths: &'a [Name],
    /// How many worktrees there are to look at.
    size: u64,
    /// Everybody who looks at all files of a large worktree goes through here.
    gate: Gate,
    /// Whether Git has a monitor of its own. Nobody asks before it matters.
    has_monitor: OnceLock<bool>,
}

impl Crew<'_> {
    fn status_of(&self, index: usize) -> (Result<Status>, bool) {
        let repo = self.repo;
        let Some(worktree) = repo.worktrees.get(index) else {
            return (Err(Error::NoWorktree), false);
        };
        let path = worktree.path.as_path();
        let nested = match self.detail {
            Detail::Files => repo.nested_in(index),
            // Here they matter: who removes a worktree also removes those inside.
            Detail::Ignored => BTreeSet::new(),
        };
        let look = Look {
            detail: self.detail,
            paths: self.paths,
            nested: &nested,
        };
        let look = || {
            let filters = filters_of(repo, path)?;
            let mut status = self.look(path, &filters, look)?;
            let mut unfiltered = may_be_unfiltered(&filters, &status, path, &repo.common_dir);
            unfiltered |= self.add_submodules(path, self.paths, &mut status)?;
            Ok((status, unfiltered))
        };
        match look() {
            Ok((status, unfiltered)) => (Ok(status), unfiltered),
            Err(error) => (Err(error), false),
        }
    }

    /// Runs `git status` in the way that disturbs the others least.
    fn look(&self, worktree: &Path, filters: &Filters, look: Look<'_>) -> Result<Status> {
        let status = |way| status::status(&self.repo.git, filters, worktree, look, way);
        let git_dir = git_dir(worktree);
        let index = git_dir.as_ref().map(|dir| dir.join("index"));
        let index = index.and_then(|index| index.metadata().ok());
        let size = index.map_or(0, |index| index.len());
        // For a few files, waiting for the monitor takes longer than the files.
        if look.paths.is_empty()
            && filters.monitored
            && size >= SMALL
            && size.saturating_mul(self.size) >= WORTH_A_MONITOR
            && git_dir.is_some_and(|dir| monitor::is_running(&dir))
            && self.has_monitor(worktree)
        {
            return status(Way::Monitor);
        }
        if size < LARGE || LARGE_AT_ONCE == usize::MAX || self.size < 2 {
            return status(Way::Alone);
        }
        let is_folder = |path: &Name| worktree.join(path.as_path()).is_dir();
        let is_long = look.paths.is_empty() || look.paths.iter().any(is_folder);
        let _place = is_long.then(|| self.gate.enter());
        status(Way::Beside)
    }

    fn has_monitor(&self, dir: &Path) -> bool {
        let ask = || self.repo.git.has_monitor(dir);
        *self.has_monitor.get_or_init(ask)
    }

    /// Looks into each submodule that has to do with `paths`, and into those inside of it. Returns
    /// whether a filter did not run.
    fn add_submodules(&self, worktree: &Path, paths: &[Name], status: &mut Status) -> Result<bool> {
        let mut unfiltered = false;
        let git = &self.repo.git;
        for name in submodule::populated(git, worktree)? {
            status.has_submodules = true;
            let is_near = |path: &Name| is_in(&name, path) || is_in(path, &name);
            let is_of_interest = paths.is_empty() || paths.iter().any(is_near);
            if !is_of_interest || status.changes.iter().any(|change| change.path == name) {
                continue;
            }
            let path = worktree.join(name.as_path());
            let filters = git.filters(&path)?;
            let look = Look {
                detail: Detail::Files,
                paths: &[],
                nested: &BTreeSet::new(),
            };
            let mut inner = self.look(&path, &filters, look)?;
            let attributes = git_dir(&path).unwrap_or_else(|| path.join(".git"));
            unfiltered |= may_be_unfiltered(&filters, &inner, &path, &attributes);
            unfiltered |= self.add_submodules(&path, &[], &mut inner)?;
            if !inner.changes.is_empty() {
                status.changes.push(Change::in_submodule(name));
            }
        }
        Ok(unfiltered)
    }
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
