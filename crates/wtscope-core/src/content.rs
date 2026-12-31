//! What a file holds in one worktree, so that identical changes can be told from conflicting ones.

use crate::{
    Name, Result,
    git::{Filters, Git, success},
    pool,
    status::Change,
    worktree::is_id,
};
use std::{
    ffi::OsStr,
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// Larger files count as different without a look.
const MAX_SIZE: u64 = 16 * 1024 * 1024;
/// More files than this in one worktree count as different. The arguments have to fit as well.
const MAX_FILES: usize = 1000;

/// The content of one path in one worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Version {
    /// There is no such file any more.
    Deleted,
    /// File mode and object id, as Git stores them.
    Object { mode: Vec<u8>, id: Vec<u8> },
    /// In the working tree only. Nobody has looked at it yet.
    Unread,
    /// Two versions at once, a merge conflict, or something that cannot be compared cheaply.
    Unclear,
}

impl Version {
    /// From the mode and the id that Git prints.
    pub(crate) fn object(mode: &[u8], id: &[u8]) -> Self {
        if mode == b"000000" {
            return Self::Deleted;
        }
        Self::Object {
            mode: mode.to_vec(),
            id: id.to_vec(),
        }
    }

    /// Whether both are certain to be byte for byte the same.
    pub(crate) fn is_same_as(&self, other: &Self) -> bool {
        matches!(self, Self::Deleted | Self::Object { .. }) && self == other
    }
}

/// Files in the working tree of one worktree.
pub(crate) struct Edited<'a> {
    pub(crate) worktree: &'a Path,
    pub(crate) files: Vec<&'a Name>,
}

/// Reads files, and returns one version for each in the same order. Whatever cannot be read is
/// [`Version::Unclear`], which errs on the side of reporting a conflict.
pub(crate) fn read(git: &Git, dir: &Path, edited: &[Edited<'_>]) -> Vec<Vec<Version>> {
    let modes = pool::map(edited, |edited| {
        let files = edited.files.iter().enumerate();
        let modes = files.map(|(i, file)| {
            let file = edited.worktree.join(file.as_path());
            Some((mode(&file).filter(|_| i < MAX_FILES)?, file))
        });
        modes.collect::<Vec<_>>()
    });
    let readable = |group: &Vec<Option<(&[u8], PathBuf)>>| -> Vec<PathBuf> {
        let files = group.iter().flatten();
        files.map(|(_, file)| file.clone()).collect()
    };
    let groups: Vec<Vec<PathBuf>> = modes.iter().map(readable).collect();
    // One process for all worktrees is much faster. But if one file cannot be read, there is no
    // answer for any of them, so then each worktree gets its own.
    let all = groups.concat();
    let at_once = (all.len() <= MAX_FILES).then(|| hash(git, dir, &all).ok().flatten());
    let mut ids = if let Some(ids) = at_once.flatten() {
        ids.into_iter()
    } else {
        let ids = pool::map(&groups, |group| {
            let ids = hash(git, dir, group).ok().flatten();
            ids.unwrap_or_else(|| vec![Vec::new(); group.len()])
        });
        ids.concat().into_iter()
    };
    let mut version = |file: &Option<(&[u8], PathBuf)>| {
        let id = file.as_ref().map(|(mode, _)| (*mode, ids.next()));
        match id {
            Some((mode, Some(id))) if !id.is_empty() => Version::object(mode, &id),
            _ => Version::Unclear,
        }
    };
    let versions = modes.iter();
    versions
        .map(|group| group.iter().map(&mut version).collect())
        .collect()
}

/// The mode that Git would record. `None` for links, devices, large files, and what is gone or
/// cannot be read.
fn mode(file: &Path) -> Option<&'static [u8]> {
    let meta = fs::symlink_metadata(file).ok()?;
    let is_program = meta.permissions().mode() & 0o100 != 0;
    let mode: &[u8] = if is_program { b"100755" } else { b"100644" };
    let is_small = meta.is_file() && meta.len() <= MAX_SIZE;
    (is_small && File::open(file).is_ok()).then_some(mode)
}

/// One object id per file, computed by Git without storing anything. `None` if there are fewer,
/// because then all that follow would belong to the wrong file.
fn hash(git: &Git, dir: &Path, files: &[PathBuf]) -> Result<Option<Vec<Vec<u8>>>> {
    if files.is_empty() {
        return Ok(Some(Vec::new()));
    }
    // Without filters, because they are programs. A file with converted line ends then has an id of
    // its own and counts as different.
    let mut args = ["hash-object", "--no-filters", "--"]
        .map(OsStr::new)
        .to_vec();
    args.extend(files.iter().map(|file| file.as_os_str()));
    let done = git.finish(dir, &Filters::default(), &args, Vec::new())?;
    let output = success(&args, done)?;
    let lines = output
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty());
    let ids: Vec<Vec<u8>> = lines
        .filter(|line| std::str::from_utf8(line).is_ok_and(is_id))
        .map(<[u8]>::to_vec)
        .collect();
    Ok((ids.len() == files.len()).then_some(ids))
}

/// The version that a change leaves in the working tree.
pub(crate) fn of_change(change: &Change, mode: &[u8], id: &[u8]) -> Version {
    match (change.index, change.worktree) {
        _ if change.is_untracked() => Version::Unread,
        _ if change.is_conflict() => Version::Unclear,
        (b'D', b'.') | (b'.', b'D') => Version::Deleted,
        // Staged as a whole, so the index has it.
        (_, b'.') => Version::object(mode, id),
        (b'.', _) => Version::Unread,
        // Partly staged: which of the two gets committed is anybody's guess.
        _ => Version::Unclear,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_content_can_be_the_same() {
        let a = Version::object(b"100644", b"aa");
        assert!(a.is_same_as(&Version::object(b"100644", b"aa")));
        assert!(!a.is_same_as(&Version::object(b"100755", b"aa")));
        assert!(!a.is_same_as(&Version::object(b"100644", b"bb")));
        assert!(Version::object(b"000000", b"00").is_same_as(&Version::Deleted));
        assert!(!Version::Unclear.is_same_as(&Version::Unclear));
        assert!(!Version::Unread.is_same_as(&Version::Unread));
    }
}
