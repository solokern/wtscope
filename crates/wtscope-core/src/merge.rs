//! Whether Git can merge one commit into another, without a checkout and without a trace.

use crate::{
    Base, Error, Name, Result, base,
    git::{Filters, Git, success},
    pool::join,
    repo::Folders,
    scratch::Scratch,
    worktree::is_id,
};
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::Path,
    thread,
    time::Duration,
};

/// Knows `git merge-tree --write-tree`.
const MERGES: (u32, u32) = (2, 38);
/// Can read `.gitattributes` out of a commit.
const READS_ATTRIBUTES: (u32, u32) = (2, 41);

/// Settings that change the result of a merge. None of them can name a program.
const SETTINGS: &str =
    r"^(merge\.(renames|renamelimit|directoryrenames)|diff\.(renames|renamelimit|algorithm))$";

/// What would happen if one commit was merged into another now. Only commits count, not what is
/// uncommitted in a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeCheck {
    /// The commit to merge into.
    pub base: Base,
    /// The commit to merge.
    pub head: Base,
    /// The id of the best common ancestor.
    pub merge_base: String,
    /// Git can do it alone. Do not derive this from `conflicts`: two sides that move a folder to
    /// different places are a conflict that is not about any single file.
    pub clean: bool,
    /// The files that somebody has to look at.
    pub conflicts: Vec<Name>,
    /// False if the rules in `.gitattributes`, such as `merge=union`, could not be applied. That
    /// takes Git 2.41.
    pub attributes: bool,
}

impl MergeCheck {
    /// Merges `head` into `base` in a temporary folder, which is deleted afterwards. The
    /// repository at `root` gets no new object, and no merge driver or filter runs.
    ///
    /// # Errors
    ///
    /// If one of the two is not a commit, if they have no common ancestor, or if Git cannot be run
    /// or is older than 2.38.
    pub fn run(root: &Path, base: &str, head: &str, timeout: Duration) -> Result<Self> {
        let git = Git::find(timeout)?;
        let (version, folders, base, head, settings) = thread::scope(|scope| {
            let version = scope.spawn(|| version(&git, root));
            let folders = scope.spawn(|| Folders::find(&git, root));
            let base = scope.spawn(|| base::exactly(&git, root, base));
            let head = scope.spawn(|| base::exactly(&git, root, head));
            let settings = settings(&git, root);
            (
                join(version),
                join(folders),
                join(base),
                join(head),
                settings,
            )
        });
        // An old Git fails at the others too, and this is the error that helps.
        if let Ok(found @ (major, minor)) = version
            && found < MERGES
        {
            return Err(Error::OldGit {
                found: format!("{major}.{minor}"),
                needed: "2.38",
            });
        }
        let (folders, version) = (folders?, version?);
        let (base, head, settings) = (base?, head?, settings?);
        let merge_base = merge_base(&git, root, &base, &head)?;
        let mut check = Self {
            clean: true,
            conflicts: Vec::new(),
            attributes: true,
            merge_base,
            base,
            head,
        };
        // Nothing to merge, or nothing to merge it with. Besides being faster, this keeps Git from
        // finding the result among the objects of the repository and renewing its time stamp.
        if [&check.base.id, &check.head.id].contains(&&check.merge_base) {
            return Ok(check);
        }
        let scratch = Scratch::new(&folders.common, check.base.id.len() == 64)?;
        let args = [
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &check.base.id,
            &check.head.id,
        ]
        .map(OsStr::new);
        let done = git.finish_apart(&scratch, &settings, &check.base.id, &args)?;
        check.attributes = version >= READS_ATTRIBUTES;
        check.clean = done.code == Some(0);
        let output = match done.code {
            Some(0 | 1) if !done.stdout.is_empty() => done.stdout,
            _ => success(&args, done)?,
        };
        check.conflicts = conflicts(&output, [&check.base.id, &check.head.id])?;
        Ok(check)
    }
}

/// Major and minor version of Git.
fn version(git: &Git, root: &Path) -> Result<(u32, u32)> {
    let output = git.run(root, &["version"])?;
    parse_version(&output).ok_or_else(|| Error::unexpected("version", &output))
}

/// `git version 2.39.5 (Apple Git-154)`
fn parse_version(output: &[u8]) -> Option<(u32, u32)> {
    let text = std::str::from_utf8(output).ok()?;
    let number = text.strip_prefix("git version ")?;
    let mut parts = number.split(['.', '-', ' ', '\n']);
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// [`SETTINGS`] of the user and the repository, as arguments.
fn settings(git: &Git, root: &Path) -> Result<Vec<OsString>> {
    let args = ["config", "-z", "--get-regexp", SETTINGS].map(OsStr::new);
    let done = git.finish(root, &Filters::default(), &args, Vec::new())?;
    if done.code == Some(1) && done.stdout.is_empty() {
        return Ok(Vec::new());
    }
    let output = success(&args, done)?;
    let entries = output.split(|b| *b == 0).filter(|entry| !entry.is_empty());
    let setting = |entry: &[u8]| {
        // A key without a value has no line break, and `-c` knows that form as well.
        let mut entry = entry.to_vec();
        if let Some(end) = entry.iter_mut().find(|b| **b == b'\n') {
            *end = b'=';
        }
        ["-c".into(), OsStr::from_bytes(&entry).to_owned()]
    };
    Ok(entries.flat_map(setting).collect())
}

fn merge_base(git: &Git, root: &Path, base: &Base, head: &Base) -> Result<String> {
    let args = ["merge-base", &base.id, &head.id].map(OsStr::new);
    let done = git.finish(root, &Filters::default(), &args, Vec::new())?;
    if done.code == Some(1) && done.stdout.is_empty() {
        return Err(Error::Unrelated {
            base: base.name.clone(),
            head: head.name.clone(),
        });
    }
    let output = success(&args, done)?;
    let id = String::from_utf8_lossy(&output).trim().to_owned();
    if is_id(&id) {
        Ok(id)
    } else {
        Err(Error::unexpected("merge-base", &output))
    }
}

/// The id of the merged tree comes first, then each file with a conflict.
fn conflicts(output: &[u8], ids: [&str; 2]) -> Result<Vec<Name>> {
    let mut fields = output.split(|b| *b == 0).filter(|field| !field.is_empty());
    let tree = fields
        .next()
        .and_then(|tree| std::str::from_utf8(tree).ok());
    if !tree.is_some_and(is_id) {
        return Err(Error::unexpected("merge-tree", output));
    }
    // Where one side has a file and the other a folder, Git moves the file to `name~commit`.
    let original = |file: &[u8]| {
        let moved = ids.iter().find_map(|id| {
            let file = file.strip_suffix(id.as_bytes())?;
            file.strip_suffix(b"~")
        });
        Name::from(moved.unwrap_or(file))
    };
    let mut files: Vec<Name> = fields.map(original).collect();
    files.sort_unstable();
    files.dedup();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_with_all_kinds_of_endings() {
        for (text, want) in [
            ("git version 2.38.0\n", Some((2, 38))),
            ("git version 2.39.5 (Apple Git-154)\n", Some((2, 39))),
            ("git version 2.50.GIT\n", Some((2, 50))),
            ("git version 3.0-rc1\n", Some((3, 0))),
            ("git version 2.9.1.windows.1\n", Some((2, 9))),
            ("git version unknown\n", None),
            ("hub version 2.38\n", None),
            ("", None),
        ] {
            assert_eq!(parse_version(text.as_bytes()), want, "{text}");
        }
        assert!((2, 9) < MERGES && (3, 0) > MERGES);
    }

    #[test]
    fn a_file_that_git_moved_out_of_the_way_keeps_its_name() {
        let (one, two) = ("1a".repeat(20), "2b".repeat(20));
        let files = |rest: &str| {
            let output = format!("{one}\0{rest}\0");
            let files = conflicts(output.as_bytes(), [&one, &two]).unwrap();
            let files: Vec<_> = files.iter().map(ToString::to_string).collect();
            files.join(" ")
        };
        assert_eq!(files(""), "");
        assert_eq!(files(&format!("z\0lib~{one}\0lib~{two}")), "lib z");
        assert_eq!(files("a~b\0c\nd"), "a~b c\u{fffd}d");
        for output in ["", "\0a", "error: a\0"] {
            assert!(conflicts(output.as_bytes(), [&one, &two]).is_err());
        }
    }
}
