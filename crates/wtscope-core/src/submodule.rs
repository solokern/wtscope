//! Submodules that are checked out in a worktree.
//!
//! `git status` would look into them by itself, but with the filter drivers of their own
//! configuration, which are programs. So it is told not to, and each one is asked separately.

use crate::{
    Error, Name, Result,
    git::{Filters, Git, success},
    worktree::canonical,
};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Component, Path},
};

/// Where the submodules are, relative to the worktree. Only those that `.gitmodules` lists.
pub(crate) fn populated(git: &Git, worktree: &Path) -> Result<BTreeSet<Name>> {
    let list = worktree.join(".gitmodules");
    // Git does not follow a link here either.
    if !list.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Ok(BTreeSet::new());
    }
    let pattern = r"^submodule\..*\.path$";
    let args = ["config", "-z", "--file"].map(OsStr::new);
    let args = [
        &args[..],
        &[
            list.as_os_str(),
            OsStr::new("--get-regexp"),
            OsStr::new(pattern),
        ],
    ];
    let args = args.concat();
    let done = git.finish(worktree, &Filters::default(), &args, Vec::new())?;
    if done.code == Some(1) && done.stdout.is_empty() {
        return Ok(BTreeSet::new());
    }
    let top = canonical(worktree);
    let paths = parse(&success(&args, done)?)?;
    Ok(paths
        .into_iter()
        .filter(|path| is_populated(&top, path.as_path()))
        .collect())
}

/// Records of a key, a line break and a value.
fn parse(output: &[u8]) -> Result<BTreeSet<Name>> {
    let records = output
        .split(|b| *b == 0)
        .filter(|record| !record.is_empty());
    records
        .map(|record| {
            let mut parts = record.splitn(2, |b| *b == b'\n');
            let path = parts
                .nth(1)
                .ok_or_else(|| Error::unexpected("config", record))?;
            Ok(Name::from(path.strip_suffix(b"/").unwrap_or(path)))
        })
        .collect()
}

/// Whether there is a repository at `path`. Anybody can write anything into `.gitmodules`, so a
/// path must not lead out of the worktree, not even through a link.
fn is_populated(top: &Path, path: &Path) -> bool {
    let mut parts = path.components().peekable();
    let folder = top.join(path);
    parts.peek().is_some()
        && parts.all(|part| matches!(part, Component::Normal(_)))
        && folder.join(".git").exists()
        && canonical(&folder) == folder
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn a_path_that_leads_elsewhere_is_ignored() {
        let top = canonical(&std::env::temp_dir())
            .join(format!("wtscope-submodule-{}", std::process::id()));
        fs::create_dir_all(top.join("in/lib/.git")).unwrap();
        fs::create_dir_all(top.join("out/.git")).unwrap();
        symlink("../out", top.join("in/link")).unwrap();
        let inside = top.join("in");
        assert!(is_populated(&inside, Path::new("lib")));
        let out = top.join("out");
        for path in ["", ".", "../out", "link", "none", out.to_str().unwrap()] {
            assert!(!is_populated(&inside, Path::new(path)), "{path}");
        }
        fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn reads_the_paths() {
        let paths = parse(b"submodule.a b.path\nlib/\0submodule.c.path\nx\ny\0").unwrap();
        assert_eq!(paths, BTreeSet::from(["lib".into(), "x\ny".into()]));
        assert!(parse(b"submodule.a.path\0").is_err());
        assert!(parse(b"").unwrap().is_empty());
    }
}
