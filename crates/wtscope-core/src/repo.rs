//! Finds the repository, its worktrees and the base.

use crate::{
    Base, BaseChoice, Error, Name, Result, Worktree, base,
    git::{Filters, Git},
    pool::join,
    state::has_own_settings,
    worktree::{self, canonical},
};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

/// Where to look, and what to compare with.
#[derive(Clone, Debug)]
pub struct Query {
    /// Any folder of the repository.
    pub root: PathBuf,
    /// The commit that branches are compared with.
    pub base: BaseChoice,
    /// The time limit for each single Git process.
    pub timeout: Duration,
}

impl Query {
    /// Everything as usual, for the repository at `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            base: BaseChoice::default(),
            timeout: Duration::from_secs(30),
        }
    }
}

/// A repository with all its worktrees. Nothing has been inspected yet.
#[derive(Clone, Debug)]
pub struct Repo {
    /// All worktrees, the main one first.
    pub worktrees: Vec<Worktree>,
    /// The one that [`Query::root`] is in. `None` in a bare repository.
    pub current: Option<usize>,
    /// `None` if no branch with a usual name exists.
    pub base: Option<Base>,
    pub(crate) git: Git,
    pub(crate) filters: Filters,
    pub(crate) root: PathBuf,
    /// Holds the branches and their history, for all worktrees.
    pub(crate) common_dir: PathBuf,
}

impl Repo {
    /// Lists the worktrees and resolves the base.
    ///
    /// # Errors
    ///
    /// If `root` is not in a repository, if Git cannot be run, or if an explicit base does not
    /// exist.
    pub fn discover(query: &Query) -> Result<Self> {
        let git = Git::find(query.timeout)?;
        let root = query.root.as_path();
        let (worktrees, folders, base, filters) = thread::scope(|scope| {
            let folders = scope.spawn(|| Folders::find(&git, root));
            let base = scope.spawn(|| base::resolve(&git, root, &query.base));
            let filters = scope.spawn(|| git.filters(root));
            let worktrees = worktree::list(&git, root);
            (worktrees, join(folders), join(base), join(filters))
        });
        let (mut worktrees, folders) = (worktrees?, folders?);
        if let Some(main) = worktrees.first_mut().filter(|main| !main.bare) {
            locate_main(&git, main, &folders);
        }
        worktrees
            .iter_mut()
            .filter(|w| w.is_active())
            .for_each(Worktree::read_state);
        let current = folders.top.as_deref().map(canonical);
        let current = current.and_then(|top| {
            let is_current = |w: &Worktree| canonical(w.path.as_path()) == top;
            worktrees.iter().position(is_current)
        });
        let (base, mut filters) = (base?, filters?);
        // They were read in this worktree, and what only holds here must not reach the others.
        filters.vary |= has_own_settings(&folders.own);
        Ok(Self {
            worktrees,
            current,
            base,
            git,
            filters,
            root: root.to_owned(),
            common_dir: folders.common,
        })
    }

    /// The folder that all worktrees share, which holds branches and objects.
    #[must_use]
    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    /// Worktrees inside of this one, relative to it and with a slash at the end, as `git status`
    /// prints them.
    pub(crate) fn nested_in(&self, index: usize) -> BTreeSet<Name> {
        let Some(outer) = self.worktrees.get(index) else {
            return BTreeSet::new();
        };
        let outer = canonical(outer.path.as_path());
        let others = self
            .worktrees
            .iter()
            .enumerate()
            .filter(|(i, w)| *i != index && !w.missing);
        others
            .filter_map(|(_, w)| {
                let inner = canonical(w.path.as_path());
                let inner = inner.strip_prefix(&outer).ok()?.as_os_str().as_bytes();
                (!inner.is_empty()).then(|| Name::from([inner, b"/"].concat().as_slice()))
            })
            .collect()
    }
}

/// What `git rev-parse` says about a folder.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Folders {
    /// Shared by all worktrees.
    pub(crate) common: PathBuf,
    /// The one of this worktree.
    own: PathBuf,
    /// The top of the working tree. `None` in a bare repository.
    top: Option<PathBuf>,
}

impl Folders {
    /// Fails if there is no repository.
    pub(crate) fn find(git: &Git, root: &Path) -> Result<Self> {
        let args = [
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
            "--git-dir",
            "--show-toplevel",
        ]
        .map(OsStr::new);
        let done = git.finish(root, &Filters::default(), &args, Vec::new())?;
        // Without a working tree, it prints the first two and then fails.
        if done.stdout.is_empty() {
            return Err(crate::git::success(&args, done)
                .err()
                .unwrap_or_else(|| Error::unexpected("rev-parse", b"")));
        }
        Self::parse(&done.stdout)
    }

    fn parse(output: &[u8]) -> Result<Self> {
        let path = |line: &[u8]| PathBuf::from(OsStr::from_bytes(line));
        let lines: Vec<&[u8]> = output
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .collect();
        match lines.as_slice() {
            [common, own] | [common, own, _]
                if [*common, *own].iter().all(|p| p.starts_with(b"/")) =>
            {
                Ok(Self {
                    common: path(common),
                    own: path(own),
                    top: lines.get(2).map(|line| path(line)),
                })
            }
            // A line break in a path. Which line is which cannot be told.
            _ => Err(Error::unexpected("rev-parse", output)),
        }
    }
}

/// Corrects the main worktree. Git lists the repository folder in its place if the two are apart,
/// as they are in a submodule.
fn locate_main(git: &Git, main: &mut Worktree, folders: &Folders) {
    if canonical(main.path.as_path()) == canonical(&folders.common) {
        let top = if folders.own == folders.common {
            folders.top.clone()
        } else {
            let top = git
                .run(&folders.common, &["config", "--get", "core.worktree"])
                .ok();
            let top = top.map(|mut line| {
                line.pop();
                folders.common.join(OsStr::from_bytes(&line))
            });
            top.map(|top| canonical(&top))
        };
        if let Some(top) = top {
            main.path = Name::from(top);
        }
    }
    main.missing = !main.path.as_path().try_exists().unwrap_or(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_with_a_line_break_is_not_guessed_at() {
        assert!(
            Folders::parse(b"/a/.git\n/a/.git\n/a\n")
                .unwrap()
                .top
                .is_some()
        );
        assert!(Folders::parse(b"/a.git\n/a.git\n").unwrap().top.is_none());
        for output in [&b"/a\nb/.git\n/a\nb/.git\n/a\nb\n"[..], b"/a\nb\n", b"/a\n"] {
            assert!(Folders::parse(output).is_err());
        }
    }
}
