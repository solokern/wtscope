//! The worktrees that Git has on record.

use crate::{
    Error, Name, Operation, Result,
    git::Git,
    state::{self, git_dir},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// One entry of `git worktree list`.
#[derive(Clone, Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is independent of the others"
)]
pub struct Worktree {
    /// Its folder, as Git has it on record.
    pub path: Name,
    /// The commit that is checked out. `None` on a branch without commits.
    pub head: Option<String>,
    /// The branch without `refs/heads/`. During a rebase, the branch that is being rebased.
    pub branch: Option<Name>,
    /// `HEAD` points at a commit and not at a branch.
    pub detached: bool,
    /// The main worktree, which cannot be removed.
    pub main: bool,
    /// A repository without a working tree.
    pub bare: bool,
    /// Why it is locked, if it is. The reason is often empty.
    pub locked: Option<Name>,
    /// Its folder is gone, or no longer a worktree.
    pub missing: bool,
    /// What is unfinished in it.
    pub operation: Option<Operation>,
}

impl Worktree {
    /// Whether there is a working tree to look at.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.bare && !self.missing
    }

    /// The branch, or the commit and the folder if there is none.
    #[must_use]
    pub fn label(&self) -> String {
        if let Some(branch) = &self.branch {
            return branch.to_string();
        }
        let folder = self.path.as_path().file_name().map(Path::new);
        let folder = folder.map_or_else(|| self.path.clone(), Name::from);
        match &self.head {
            Some(head) => format!("{}@{folder}", short(head)),
            None => folder.to_string(),
        }
    }
}

/// The first eight characters of a commit id.
#[must_use]
pub fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

impl Worktree {
    /// Adds what Git leaves in the folder of the worktree and does not list.
    pub(crate) fn read_state(&mut self) {
        if let Some((operation, branch)) =
            git_dir(self.path.as_path()).and_then(|dir| state::operation(&dir))
        {
            self.operation = Some(operation);
            self.branch = self.branch.take().or(branch);
        }
    }
}

/// All worktrees, the main one first, as Git lists them.
pub(crate) fn list(git: &Git, dir: &Path) -> Result<Vec<Worktree>> {
    let mut separator = 0;
    let output = match git.run(dir, &["worktree", "list", "--porcelain", "-z"]) {
        // Git before 2.36 has no -z.
        Err(Error::Git { message, .. }) if message.as_bytes().starts_with(b"unknown switch") => {
            separator = b'\n';
            let output = git.run(dir, &["worktree", "list", "--porcelain"])?;
            check_lines(&output)?;
            output
        }
        other => other?,
    };
    let mut worktrees = parse(&output, separator)?;
    for worktree in &mut worktrees {
        // Without its `.git`, Git would look for a repository further up and describe that one. If
        // looking fails, the worktree counts as present, and its inspection fails visibly.
        let link = worktree.path.as_path().join(".git");
        worktree.missing = !worktree.bare && !worktree.main && !link.try_exists().unwrap_or(true);
    }
    Ok(worktrees)
}

/// Without `-z`, a path with a line break looks like a path and another line. Its worktree would
/// be taken for a missing one, so everything that Git does not write by itself is an error.
fn check_lines(output: &[u8]) -> Result<()> {
    let mut keys: Vec<&[u8]> = Vec::new();
    for line in output.split(|b| *b == b'\n') {
        if let Some(key) = line.split(|b| *b == b' ').next().filter(|k| !k.is_empty()) {
            keys.push(key);
            continue;
        }
        let rest = match keys.as_slice() {
            [] => continue,
            [b"worktree", b"HEAD", b"branch" | b"detached", rest @ ..]
            | [b"worktree", b"bare" | b"HEAD", rest @ ..] => rest,
            _ => &[&b"?"[..]],
        };
        if !matches!(
            rest,
            [] | [b"locked" | b"prunable"] | [b"locked", b"prunable"]
        ) {
            return Err(Error::Unexpected {
                command: "worktree".to_owned(),
                output: "a line break in a path, which needs Git 2.36 or newer".into(),
            });
        }
        keys.clear();
    }
    Ok(())
}

fn parse(output: &[u8], separator: u8) -> Result<Vec<Worktree>> {
    let mut worktrees: Vec<Worktree> = Vec::new();
    for line in output
        .split(|b| *b == separator)
        .filter(|line| !line.is_empty())
    {
        let space = line.iter().position(|b| *b == b' ').unwrap_or(line.len());
        let (key, value) = line.split_at(space);
        let value = value.strip_prefix(b" ").unwrap_or(value);
        if key == b"worktree" {
            worktrees.push(Worktree {
                path: Name::from(value),
                main: worktrees.is_empty(),
                ..Worktree::default()
            });
            continue;
        }
        let Some(worktree) = worktrees.last_mut() else {
            return Err(Error::unexpected("worktree", line));
        };
        match key {
            b"HEAD" => worktree.head = commit_id(value)?,
            b"branch" => {
                let short = value.strip_prefix(b"refs/heads/").unwrap_or(value);
                worktree.branch = Some(Name::from(short));
            }
            b"detached" => worktree.detached = true,
            b"bare" => worktree.bare = true,
            b"locked" => worktree.locked = Some(Name::from(value)),
            // `prunable`, and whatever later versions add.
            _ => {}
        }
    }
    Ok(worktrees)
}

/// A checked commit id, or `None` for the zeros that stand for "no commit yet".
fn commit_id(value: &[u8]) -> Result<Option<String>> {
    let id = std::str::from_utf8(value).ok().filter(|id| is_id(id));
    let id = id.ok_or_else(|| Error::unexpected("worktree", value))?;
    Ok(id.bytes().any(|b| b != b'0').then(|| id.to_owned()))
}

/// Whether this is a full object id, in SHA-1 or SHA-256.
pub(crate) fn is_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The folder with links resolved, or as it is if that fails.
pub(crate) fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_kind_of_entry() {
        let id = "12ab".repeat(10);
        let zeros = "0".repeat(40);
        let text = format!(
            "worktree /r a\nx\0HEAD {id}\0branch refs/heads/x/y\0\0\
             worktree /b\0HEAD {id}\0detached\0locked busy now\0\0\
             worktree /c\0HEAD {zeros}\0branch refs/heads/new\0locked\0prunable gone\0future x\0\0\
             worktree /d\0bare\0\0"
        );
        let found = parse(text.as_bytes(), 0).unwrap();
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].path.as_bytes(), b"/r a\nx");
        assert_eq!(found[0].label(), "x/y");
        assert!(found[0].main && !found[1].main && found[0].locked.is_none());
        assert_eq!(found[1].locked, Some(Name::from("busy now")));
        assert_eq!(found[1].label(), "12ab12ab@b");
        assert!(found[1].detached);
        assert_eq!((&found[2].head, found[2].locked.is_some()), (&None, true));
        assert!(found[3].bare && !found[3].is_active());
        assert_eq!(found[3].label(), "d");
    }

    #[test]
    fn a_line_break_in_a_path_is_noticed_without_z() {
        let id = "12ab".repeat(10);
        let entry = |path: &str| format!("worktree {path}\nHEAD {id}\nbranch refs/heads/x\n\n");
        let more = "worktree /b\nbare\n\nworktree /c\nHEAD 0\ndetached\nlocked why\nprunable x\n\n";
        assert!(check_lines(format!("{}{more}", entry("/a b")).as_bytes()).is_ok());
        for path in ["/a\nb", "/a\n\nb", "/a\nbare", "/a\nlocked", "/a\nHEAD x"] {
            assert!(check_lines(entry(path).as_bytes()).is_err(), "{path:?}");
        }
    }

    #[test]
    fn output_that_makes_no_sense_is_an_error() {
        assert!(parse(b"HEAD x\0", 0).is_err());
        assert!(parse(b"worktree /a\0HEAD --all\0", 0).is_err());
        assert!(parse(b"", 0).unwrap().is_empty());
    }
}
