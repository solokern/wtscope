//! What Git leaves in the folder of a worktree: unfinished operations, and when `HEAD` last moved.

use crate::Name;
use std::{
    ffi::OsStr,
    fmt,
    fs::{self, File},
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Something that was started in a worktree and still has to be finished or aborted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    /// `git rebase`
    Rebase,
    /// `git am`
    Am,
    /// `git merge`
    Merge,
    /// `git cherry-pick`
    CherryPick,
    /// `git revert`
    Revert,
    /// `git bisect`
    Bisect,
}

impl Operation {
    /// The Git command without `git`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rebase => "rebase",
            Self::Am => "am",
            Self::Merge => "merge",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
            Self::Bisect => "bisect",
        }
    }
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The folder where Git keeps the state of one worktree.
pub(crate) fn git_dir(worktree: &Path) -> Option<PathBuf> {
    let link = worktree.join(".git");
    if link.is_dir() {
        return Some(link);
    }
    let text = read(&link, 64 * 1024)?;
    let target = text.strip_prefix(b"gitdir: ")?.trim_ascii_end();
    // Relative with `worktree.useRelativePaths`.
    Some(worktree.join(OsStr::from_bytes(target)))
}

/// Whether there may be settings that only this worktree has, in the file for `git config --worktree`.
pub(crate) fn has_own_settings(git_dir: &Path) -> bool {
    git_dir.join("config.worktree").exists()
}

/// A small regular file, or `None` for anything else.
pub(crate) fn read(path: &Path, limit: u64) -> Option<Vec<u8>> {
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

/// The operation in progress, and the branch that a rebase has taken off `HEAD`.
pub(crate) fn operation(git_dir: &Path) -> Option<(Operation, Option<Name>)> {
    let exists = |name: &str| git_dir.join(name).symlink_metadata().is_ok();
    for folder in ["rebase-merge", "rebase-apply"] {
        if exists(folder) {
            let is_am = exists("rebase-apply/applying");
            let kind = if is_am {
                Operation::Am
            } else {
                Operation::Rebase
            };
            let branch = read(&git_dir.join(folder).join("head-name"), 64 * 1024);
            let branch = branch
                .as_deref()
                .and_then(|b| b.trim_ascii_end().strip_prefix(b"refs/heads/"));
            return Some((kind, branch.map(Name::from)));
        }
    }
    let files = [
        ("MERGE_HEAD", Operation::Merge),
        ("CHERRY_PICK_HEAD", Operation::CherryPick),
        ("REVERT_HEAD", Operation::Revert),
        ("BISECT_LOG", Operation::Bisect),
    ];
    if let Some((_, kind)) = files.into_iter().find(|(name, _)| exists(name)) {
        return Some((kind, None));
    }
    // Between two commits of a longer cherry-pick or revert, only its plan is there.
    let plan = read(&git_dir.join("sequencer/todo"), 1024 * 1024)?;
    let is_revert = plan.starts_with(b"revert");
    let kind = if is_revert {
        Operation::Revert
    } else {
        Operation::CherryPick
    };
    Some((kind, None))
}

/// When `HEAD` of this worktree last moved: a commit, a checkout, a reset.
///
/// The index is left out, because every `git status` in an editor may touch it. In the newer format
/// for branches, `HEAD` never changes, and each move rewrites the list of tables.
pub(crate) fn last_move(git_dir: &Path) -> Option<SystemTime> {
    ["logs/HEAD", "HEAD", "reftable/tables.list"]
        .iter()
        .filter_map(|name| fs::metadata(git_dir.join(name)).ok()?.modified().ok())
        .max()
}

/// Whether the history of a branch says that nobody has committed anything on it.
///
/// Such a branch looks merged, but an agent may have only just started there. A branch that was
/// checked out from the remote one of the same name is not new.
pub(crate) fn is_unused(reflog: &[u8], branch: &Name) -> bool {
    let mut entries = reflog
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| line.splitn(2, |b| *b == b'\t').nth(1).unwrap_or_default());
    let Some(source) = entries
        .next()
        .and_then(|e| e.strip_prefix(b"branch: Created from "))
    else {
        return false;
    };
    let same_name = [b"/", branch.as_bytes()].concat();
    let is_passive = |entry: &[u8]| {
        [&b"branch: "[..], b"Branch: renamed ", b"reset: moving to "]
            .iter()
            .any(|start| entry.starts_with(start))
            || entry.ends_with(b": Fast-forward")
    };
    !source.trim_ascii_end().ends_with(&same_name) && entries.all(is_passive)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_is_unused_until_somebody_commits() {
        let created = "0 1 t <t> 1 +0000\tbranch: Created from main\n";
        let is_unused = |more: &str| is_unused(format!("{created}{more}").as_bytes(), &"a".into());
        assert!(is_unused(""));
        assert!(is_unused("1 2 t <t> 1 +0000\tmerge main: Fast-forward\n"));
        assert!(is_unused(
            "1 2 t <t> 1 +0000\treset: moving to origin/main\n"
        ));
        for entry in [
            "commit: x",
            "cherry-pick: x",
            "rebase (finish): x",
            "commit (merge): x",
        ] {
            assert!(
                !is_unused(&format!("1 2 t <t> 1 +0000\t{entry}\n")),
                "{entry}"
            );
        }
    }

    #[test]
    fn a_checked_out_remote_branch_is_not_new() {
        let log = |from: &str| format!("0 1 t <t> 1 +0000\tbranch: Created from {from}\n");
        let is_unused = |from: &str| is_unused(log(from).as_bytes(), &"fix/a".into());
        assert!(!is_unused("origin/fix/a"));
        assert!(!is_unused("refs/remotes/origin/fix/a"));
        assert!(is_unused("origin/main"));
        assert!(!super::is_unused(b"", &"a".into()));
        assert!(!super::is_unused(
            b"0 1 t <t> 1 +0000\tfetch: storing head\n",
            &"a".into()
        ));
    }
}
