//! Files that are changed in more than one worktree.

use crate::{
    Error, Name, Problem, Repo, Result,
    content::{self, Edited, Version},
    inspect::{Findings, inspect},
    status::{Change, Detail},
    worktree::canonical,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Component, Path, PathBuf},
};

/// More paths than this take Git longer to compare with each file than to look at the files.
const MAX_PATHS: usize = 200;

/// Which overlaps are of interest.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// Between any two worktrees.
    #[default]
    All,
    /// Between the current worktree and any other.
    Current,
    /// Files or folders that the current worktree is about to change. A change in one other
    /// worktree is enough. Relative paths start at [`Query::root`](crate::Query::root).
    Paths(Vec<PathBuf>),
}

/// How a worktree has changed one file. More than one can hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is independent of the others"
)]
pub struct Touch {
    /// An index into [`Repo::worktrees`].
    pub worktree: usize,
    /// Changed in a commit that the base does not have.
    pub committed: bool,
    /// The next commit would change it.
    pub staged: bool,
    /// Edited and not staged.
    pub unstaged: bool,
    /// New, and not tracked by Git.
    pub untracked: bool,
    /// In the middle of a merge conflict.
    pub conflicted: bool,
    /// The change is that it is gone.
    pub deleted: bool,
}

impl Touch {
    /// The names of all that holds.
    #[must_use]
    pub fn states(&self) -> Vec<&'static str> {
        let all = [
            (self.committed, "committed"),
            (self.staged, "staged"),
            (self.unstaged, "unstaged"),
            (self.untracked, "untracked"),
            (self.conflicted, "conflicted"),
            (self.deleted, "deleted"),
        ];
        all.into_iter()
            .filter_map(|(holds, name)| holds.then_some(name))
            .collect()
    }
}

/// One file with different changes in different worktrees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    /// Relative to the top of each worktree.
    pub file: Name,
    /// Who changed it. With [`Scope::Current`] and [`Scope::Paths`], worktrees with the same
    /// content as the current one are left out.
    pub touches: Vec<Touch>,
}

/// The answer of [`Repo::overlaps`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overlaps {
    /// Those of the current worktree first, then by path.
    pub files: Vec<Overlap>,
    /// Files that several worktrees changed in exactly the same way, as stacked branches do.
    pub identical: usize,
    /// What could not be inspected. Unless this is empty, there may be more overlaps.
    pub problems: Vec<Problem>,
    /// Worktrees where a filter such as Git LFS did not run, so that files may be listed that are
    /// not really changed.
    pub unfiltered: Vec<usize>,
}

impl Overlaps {
    /// Whether every worktree was inspected. If not, "no overlap" means "none that was seen".
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.problems.is_empty()
    }
}

#[derive(Clone, Debug)]
struct Found {
    touch: Touch,
    version: Version,
}

type Files = BTreeMap<Name, BTreeMap<usize, Found>>;

impl Repo {
    /// Compares all worktrees, with their commits since the base and their uncommitted changes.
    ///
    /// # Errors
    ///
    /// If the scope needs a current worktree and there is none, or if one of its paths is
    /// elsewhere. Trouble with a single worktree is not an error but a [`Problem`].
    pub fn overlaps(&self, scope: &Scope) -> Result<Overlaps> {
        let filter = self.filter(scope)?;
        let paths = filter.paths_for_git();
        let (findings, ()) = inspect(self, |_| true, Detail::Files, paths, || ());
        Ok(self.compare(&findings, &filter))
    }

    fn filter(&self, scope: &Scope) -> Result<Filter> {
        let current = self.current.ok_or(Error::NoWorktree);
        Ok(match scope {
            Scope::All => Filter::All,
            Scope::Current => Filter::Current(current?),
            Scope::Paths(paths) => {
                let current = current?;
                let top = self.worktrees.get(current).ok_or(Error::NoWorktree)?;
                let top = canonical(top.path.as_path());
                let paths = paths.iter().map(|path| within(&top, &self.root, path));
                Filter::Paths(current, paths.collect::<Result<_>>()?)
            }
        })
    }

    pub(crate) fn compare(&self, findings: &[Findings], filter: &Filter) -> Overlaps {
        let mut result = Overlaps {
            problems: self.problems(findings),
            unfiltered: indexes(findings, |f| f.unfiltered),
            ..Overlaps::default()
        };
        let mut files = collect(findings);
        files.retain(|file, by| filter.may_overlap(file, by));
        self.read_edits(&mut files);
        for (file, mut by) in files {
            if let Filter::Current(current) | Filter::Paths(current, _) = filter
                && let Some(own) = by.get(current).map(|found| found.version.clone())
            {
                by.retain(|i, found| i == current || !own.is_same_as(&found.version));
                if by.len() < 2 {
                    result.identical += 1;
                    continue;
                }
            } else if by.len() > 1 && all_same(&by) && matches!(filter, Filter::All) {
                result.identical += 1;
                continue;
            }
            let touches = by.into_values().map(|found| found.touch).collect();
            result.files.push(Overlap { file, touches });
        }
        if let Some(current) = self.current {
            let is_own = |o: &Overlap| o.touches.iter().any(|t| t.worktree == current);
            result.files.sort_by_key(|overlap| !is_own(overlap));
        }
        result
    }

    /// Everything that keeps the comparison from being complete.
    fn problems(&self, findings: &[Findings]) -> Vec<Problem> {
        let mut problems = Vec::new();
        if self.base.is_none() {
            problems.push(Problem {
                worktree: None,
                error: Error::NoBase("no base branch found, so commits were not compared".into()),
            });
        }
        for (i, found) in findings.iter().enumerate() {
            problems.extend(found.errors().map(|error| Problem {
                worktree: Some(i),
                error,
            }));
        }
        problems
    }

    /// Finds out the content of edited files, but only of those that could be an overlap.
    fn read_edits(&self, files: &mut Files) {
        let mut unread: BTreeMap<usize, Vec<&Name>> = BTreeMap::new();
        for (file, by) in &*files {
            for (i, _) in by
                .iter()
                .filter(|(_, found)| found.version == Version::Unread)
            {
                unread.entry(*i).or_default().push(file);
            }
        }
        let edited: Vec<Edited<'_>> = unread
            .iter()
            .filter_map(|(i, files)| {
                Some(Edited {
                    worktree: self.worktrees.get(*i)?.path.as_path(),
                    files: files.clone(),
                })
            })
            .collect();
        let versions = content::read(&self.git, &self.common_dir, &edited);
        let read: Vec<(Name, usize, Version)> = unread
            .into_iter()
            .zip(versions)
            .flat_map(|((i, names), versions)| {
                let names = names.into_iter().cloned();
                names
                    .zip(versions)
                    .map(move |(name, version)| (name, i, version))
            })
            .collect();
        for (name, i, version) in read {
            if let Some(found) = files.get_mut(&name).and_then(|by| by.get_mut(&i)) {
                found.version = version;
            }
        }
    }
}

/// A [`Scope`] with everything looked up.
pub(crate) enum Filter {
    All,
    Current(usize),
    Paths(usize, Vec<Name>),
}

impl Filter {
    /// The paths that Git has to look at, or none if that is the whole worktree. Each of its answers
    /// still has to pass [`Self::may_overlap`].
    fn paths_for_git(&self) -> &[Name] {
        match self {
            Self::Paths(_, paths)
                if paths.len() <= MAX_PATHS && paths.iter().all(is_same_for_git) =>
            {
                paths
            }
            _ => &[],
        }
    }

    fn may_overlap(&self, file: &Name, by: &BTreeMap<usize, Found>) -> bool {
        match self {
            Self::All => by.len() > 1,
            Self::Current(current) => by.len() > 1 && by.contains_key(current),
            Self::Paths(current, paths) => {
                by.keys().any(|i| i != current) && paths.iter().any(|path| is_in(file, path))
            }
        }
    }
}

/// Whether Git finds the same files for this path as [`is_in`]. It does not know an empty one, and one
/// with a zero byte cannot be an argument. And on macOS, it composes accents in its arguments, so it
/// would miss a name in which they are apart.
fn is_same_for_git(path: &Name) -> bool {
    let bytes = path.as_bytes();
    let is_argument = !bytes.is_empty() && !bytes.contains(&0);
    is_argument && (bytes.is_ascii() || !cfg!(target_os = "macos"))
}

/// Whether `file` is `path` or lies below it. An empty path is the whole worktree.
pub(crate) fn is_in(file: &Name, path: &Name) -> bool {
    let rest = file.as_bytes().strip_prefix(path.as_bytes());
    path.as_bytes().is_empty() || rest.is_some_and(|rest| matches!(rest.first(), None | Some(b'/')))
}

fn indexes(findings: &[Findings], holds: impl Fn(&Findings) -> bool) -> Vec<usize> {
    findings
        .iter()
        .enumerate()
        .filter(|(_, f)| holds(f))
        .map(|(i, _)| i)
        .collect()
}

fn all_same(by: &BTreeMap<usize, Found>) -> bool {
    let mut versions = by.values().map(|found| &found.version);
    let first = versions.next();
    first.is_some_and(|first| versions.all(|version| first.is_same_as(version)))
}

/// Every changed file, and who changed it. What is uncommitted comes on top of the commits.
fn collect(findings: &[Findings]) -> Files {
    let mut files = Files::new();
    for (i, found) in findings.iter().enumerate() {
        let committed = found
            .branch
            .iter()
            .flatten()
            .flat_map(|branch| &branch.files);
        for (file, version) in committed {
            let touch = Touch {
                worktree: i,
                committed: true,
                ..Touch::default()
            };
            let version = version.clone();
            files
                .entry(file.clone())
                .or_default()
                .insert(i, Found { touch, version });
        }
        for change in found
            .status
            .iter()
            .flatten()
            .flat_map(|status| &status.changes)
        {
            let by = files.entry(change.path.clone()).or_default();
            let found = by.entry(i).or_insert_with(|| Found {
                touch: Touch {
                    worktree: i,
                    ..Touch::default()
                },
                version: Version::Unclear,
            });
            add(found, change);
        }
    }
    for found in files.values_mut().flat_map(BTreeMap::values_mut) {
        found.touch.deleted = found.version == Version::Deleted;
    }
    files
}

fn add(found: &mut Found, change: &Change) {
    let touch = &mut found.touch;
    touch.staged |= change.is_staged();
    touch.unstaged |= change.is_unstaged();
    touch.untracked |= change.is_untracked();
    touch.conflicted |= change.is_conflict();
    // A file that is no longer tracked but still there has two records. The later one is about the
    // file itself.
    found.version = change.version.clone();
}

/// A path that somebody typed, relative to the top of the worktree.
fn within(top: &Path, root: &Path, path: &Path) -> Result<Name> {
    let outside = || Error::Outside(Name::from(path));
    let mut full = PathBuf::new();
    for part in canonical(root).join(path).components() {
        match part {
            Component::ParentDir => {
                // Resolved here, because `link/..` is not where the link is.
                full = canonical(&full);
                full.pop();
            }
            Component::CurDir => {}
            part => full.push(part),
        }
    }
    // The folder may be reached through a link, such as /tmp on macOS. The file itself may be a
    // link that is tracked, and it may not exist yet.
    let existing = full.ancestors().skip(1).find(|p| p.exists());
    let resolved = match existing {
        Some(folder) if !full.starts_with(top) => {
            let rest = full.strip_prefix(folder).map_err(|_| outside())?;
            canonical(folder).join(rest)
        }
        _ => full,
    };
    let relative = resolved.strip_prefix(top).map_err(|_| outside())?;
    Ok(Name::from(relative))
}

/// How many overlaps each worktree takes part in.
pub(crate) fn per_worktree(overlaps: &[Overlap]) -> HashMap<usize, usize> {
    let mut counts = HashMap::new();
    for touch in overlaps.iter().flat_map(|overlap| &overlap.touches) {
        *counts.entry(touch.worktree).or_default() += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_holds_its_files_and_not_its_neighbours() {
        for (file, path, want) in [
            ("src/a.rs", "src", true),
            ("src/a.rs", "src/a.rs", true),
            ("src/a.rs", "", true),
            ("srcs/a.rs", "src", false),
            ("src", "src/a.rs", false),
        ] {
            assert_eq!(is_in(&file.into(), &path.into()), want, "{file} {path}");
        }
    }

    #[test]
    fn git_gets_the_paths_only_if_it_reads_them_in_the_same_way() {
        let paths = |paths: &[&str]| {
            let paths = paths.iter().map(|&path| path.into()).collect();
            Filter::Paths(0, paths).paths_for_git().len()
        };
        assert_eq!(paths(&["src", ":(icase)x", "-x", "a*"]), 4);
        // The whole worktree, and a name that Git would rewrite on macOS.
        assert_eq!(paths(&["src", ""]), 0);
        let is_rewritten = cfg!(target_os = "macos");
        assert_eq!(paths(&["cafe\u{301}"]), usize::from(!is_rewritten));
        // No argument of a program can hold a zero byte.
        assert_eq!(paths(&["src", "a\0b"]), 0);
        assert_eq!(paths(&["x"; MAX_PATHS + 1]), 0);
        assert_eq!(Filter::All.paths_for_git(), []);
        assert_eq!(Filter::Current(0).paths_for_git(), []);
    }

    #[test]
    fn typed_paths_become_relative_to_the_worktree() {
        let (top, root) = (Path::new("/no/repo"), Path::new("/no/repo/src"));
        let within = |path: &str| within(top, root, Path::new(path)).map(|name| name.to_string());
        assert_eq!(within("a.rs").unwrap(), "src/a.rs");
        assert_eq!(within("./x/../../b.rs").unwrap(), "b.rs");
        assert_eq!(within("..").unwrap(), "");
        assert_eq!(within("/no/repo/c").unwrap(), "c");
        assert!(within("../../other/a").is_err());
        assert!(within("/etc/passwd").is_err());
    }
}
