//! Reads `git status --porcelain=v2 -z`.

use crate::{
    Error, Name, Result,
    content::{self, Version},
    git::{Filters, Git, success},
};
use std::{collections::BTreeSet, ffi::OsStr, path::Path};

/// Which files to list besides the changed ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Detail {
    /// Every untracked file by itself, because each may collide with one elsewhere.
    Files,
    /// Untracked folders as one entry, and what is ignored.
    Ignored,
}

/// One path that differs from the last commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) path: Name,
    /// State of the index against `HEAD`: `.` for unchanged, otherwise one of `MTADRCU?`.
    pub(crate) index: u8,
    /// State of the working tree against the index.
    pub(crate) worktree: u8,
    pub(crate) version: Version,
}

impl Change {
    /// A submodule with uncommitted files.
    pub(crate) fn in_submodule(path: Name) -> Self {
        Self {
            path,
            index: b'.',
            worktree: b'M',
            version: Version::Unclear,
        }
    }

    pub(crate) fn is_untracked(&self) -> bool {
        self.index == b'?'
    }

    pub(crate) fn is_conflict(&self) -> bool {
        matches!(
            (self.index, self.worktree),
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D')
        )
    }

    pub(crate) fn is_staged(&self) -> bool {
        !self.is_untracked() && !self.is_conflict() && self.index != b'.'
    }

    pub(crate) fn is_unstaged(&self) -> bool {
        !self.is_untracked() && !self.is_conflict() && self.worktree != b'.'
    }
}

/// What `git status` found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Status {
    pub(crate) changes: Vec<Change>,
    /// Ignored files and folders. A folder is one entry.
    pub(crate) ignored: Vec<Name>,
    /// Whether a submodule is checked out here. Without a look into them, this is `false`.
    pub(crate) has_submodules: bool,
}

/// How many files are in which state. A file that is partly staged counts twice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Changes that the next commit would have.
    pub staged: usize,
    /// Changes of tracked files that are not staged.
    pub unstaged: usize,
    /// New files that Git does not track and does not ignore.
    pub untracked: usize,
    /// Files with an unresolved merge conflict.
    pub conflicted: usize,
}

impl Status {
    pub(crate) fn counts(&self) -> Counts {
        let count = |state: fn(&Change) -> bool| self.changes.iter().filter(|c| state(c)).count();
        Counts {
            staged: count(Change::is_staged),
            unstaged: count(Change::is_unstaged),
            untracked: count(Change::is_untracked),
            conflicted: count(Change::is_conflict),
        }
    }
}

/// Runs `git status` in one worktree, but not in its submodules. `nested` has the worktrees inside of it, with a slash at the
/// end. They are not its untracked files.
pub(crate) fn status(
    git: &Git,
    filters: &Filters,
    worktree: &Path,
    detail: Detail,
    nested: &BTreeSet<Name>,
) -> Result<Status> {
    let mut args = vec![
        "status",
        "--porcelain=v2",
        "-z",
        "--no-renames",
        // Shows other commits in them, but does not look for uncommitted files, because that
        // would run programs. See `submodule`.
        "--ignore-submodules=dirty",
    ];
    args.extend(match detail {
        Detail::Files => &["--untracked-files=all"][..],
        Detail::Ignored => &["--untracked-files=normal", "--ignored=matching"],
    });
    let args: Vec<&OsStr> = args.into_iter().map(OsStr::new).collect();
    let mut status = parse(&success(
        &args,
        git.finish(worktree, filters, &args, Vec::new())?,
    )?)?;
    status
        .changes
        .retain(|change| !(change.is_untracked() && nested.contains(&change.path)));
    Ok(status)
}

fn parse(output: &[u8]) -> Result<Status> {
    let mut status = Status::default();
    let mut records = output
        .split(|b| *b == 0)
        .filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        let wrong = || Error::unexpected("status", record);
        // How many fields there are. The path is the last one and may have spaces.
        let count = match record.first() {
            Some(b'1') => 9,
            Some(b'2') => 10,
            Some(b'u') => 11,
            Some(b'?' | b'!') => 2,
            Some(b'#') => continue,
            _ => return Err(wrong()),
        };
        let fields: Vec<&[u8]> = record.splitn(count, |b| *b == b' ').collect();
        let (Some(kind), Some(path), true) = (fields.first(), fields.last(), fields.len() == count)
        else {
            return Err(wrong());
        };
        let path = Name::from(*path);
        match *kind {
            b"!" => status.ignored.push(path),
            b"?" => status.changes.push(Change {
                path,
                index: b'?',
                worktree: b'?',
                version: Version::Unread,
            }),
            kind => {
                let field = |n: usize| fields.get(n).copied().unwrap_or_default();
                let &[index, worktree] = field(1) else {
                    return Err(wrong());
                };
                let mut change = Change {
                    path,
                    index,
                    worktree,
                    version: Version::Unclear,
                };
                // A submodule is a repository of its own, and its content is not compared.
                if kind == b"1" && field(2).first() == Some(&b'N') {
                    change.version = content::of_change(&change, field(4), field(7));
                }
                // Renames are switched off. Should one appear anyway, both paths are touched.
                if kind == b"2" {
                    let old = records.next().ok_or_else(wrong)?;
                    status.changes.push(Change {
                        path: Name::from(old),
                        ..change.clone()
                    });
                }
                status.changes.push(change);
            }
        }
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_kind_of_record() {
        let output = b"# branch.head x\0\
            1 M. N... 100644 100644 100644 a1 b1 dir/a b.rs\0\
            1 .M N... 100644 100644 100644 a1 a1 c.rs\0\
            1 MM N... 100644 100644 100644 a1 b1 d.rs\0\
            1 D. N... 100644 000000 000000 a1 00 e.rs\0\
            1 .D N... 100644 100644 000000 a1 a1 f.rs\0\
            1 M. S..U 160000 160000 160000 a1 b1 sub\0\
            2 R. N... 100644 100644 100644 a b R100 new.rs\0old.rs\0\
            u UU N... 100644 100644 100644 100644 a b c both.rs\0\
            ? new file\nline\0! target/\0";
        let status = parse(output).unwrap();
        let got: Vec<_> = status
            .changes
            .iter()
            .map(|c| (c.index, c.worktree, c.path.as_bytes(), c.version.clone()))
            .collect();
        let want: [(u8, u8, &[u8], Version); 10] = [
            (b'M', b'.', b"dir/a b.rs", Version::object(b"100644", b"b1")),
            (b'.', b'M', b"c.rs", Version::Unread),
            (b'M', b'M', b"d.rs", Version::Unclear),
            (b'D', b'.', b"e.rs", Version::Deleted),
            (b'.', b'D', b"f.rs", Version::Deleted),
            (b'M', b'.', b"sub", Version::Unclear),
            (b'R', b'.', b"old.rs", Version::Unclear),
            (b'R', b'.', b"new.rs", Version::Unclear),
            (b'U', b'U', b"both.rs", Version::Unclear),
            (b'?', b'?', b"new file\nline", Version::Unread),
        ];
        assert_eq!(got, want);
        assert_eq!(status.ignored, [Name::from("target/")]);
        let counts = Counts {
            staged: 6,
            unstaged: 3,
            untracked: 1,
            conflicted: 1,
        };
        assert_eq!(status.counts(), counts);
    }

    #[test]
    fn a_record_that_makes_no_sense_is_an_error_and_not_a_clean_worktree() {
        for output in [
            &b"9 what\0"[..],
            b"1 M. N... short\0",
            b"1 M N... 1 2 3 a b c\0",
        ] {
            assert!(parse(output).is_err());
        }
        assert_eq!(parse(b"").unwrap(), Status::default());
    }
}
