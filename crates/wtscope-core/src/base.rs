//! The commit that branches are compared with.

use crate::{Error, Name, Result, git::Git, worktree::is_id};
use std::{ffi::OsStr, path::Path};

/// Tried in this order if nobody says which base to use. What the remote calls its default branch
/// comes first.
pub const DEFAULT_BASES: [&str; 7] = [
    "origin/HEAD",
    "origin/develop",
    "develop",
    "origin/main",
    "main",
    "origin/master",
    "master",
];

/// Which base to use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseChoice {
    /// Any revision that Git understands. If it does not exist, there is no answer.
    Exactly(String),
    /// The first of these branches that exists, local or remote.
    FirstOf(Vec<String>),
}

impl Default for BaseChoice {
    fn default() -> Self {
        Self::FirstOf(DEFAULT_BASES.map(str::to_owned).to_vec())
    }
}

/// A revision and the commit that it stood for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    /// The revision, such as `origin/main`.
    pub name: Name,
    /// The commit it points at.
    pub id: String,
}

/// `Ok(None)` if there were several to choose from and none of them exists.
pub(crate) fn resolve(git: &Git, dir: &Path, choice: &BaseChoice) -> Result<Option<Base>> {
    match choice {
        BaseChoice::Exactly(name) => exactly(git, dir, name).map(Some),
        BaseChoice::FirstOf(names) => first_of(git, dir, names),
    }
}

/// Any revision that Git understands, as long as it is a commit.
pub(crate) fn exactly(git: &Git, dir: &Path, name: &str) -> Result<Base> {
    let commit = format!("{name}^{{commit}}");
    let args = [
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &commit,
    ];
    let output = git.run(dir, &args).map_err(|error| match error {
        Error::Git { .. } => Error::NoBase(format!(
            "{:?} is not a commit in this repository",
            Name::from(name)
        )),
        other => other,
    })?;
    let id = String::from_utf8_lossy(&output).trim().to_owned();
    if !is_id(&id) {
        return Err(Error::unexpected("rev-parse", &output));
    }
    Ok(Base {
        name: Name::from(name),
        id,
    })
}

fn first_of(git: &Git, dir: &Path, names: &[String]) -> Result<Option<Base>> {
    // A branch may have the name of a remote one, so the local one is looked at first.
    let places = |name: &String| ["heads", "remotes"].map(|place| format!("refs/{place}/{name}"));
    let refs: Vec<String> = names.iter().flat_map(places).collect();
    if refs.is_empty() {
        return Ok(None);
    }
    let format = "--format=%(refname)%00%(objectname)%00%(symref)";
    let mut args = vec![OsStr::new("for-each-ref"), OsStr::new(format)];
    args.extend(refs.iter().map(OsStr::new));
    let output = git.run_with(dir, &args, Vec::new())?;
    let mut found = Vec::new();
    for line in output
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
    {
        let fields: Vec<&[u8]> = line.split(|b| *b == 0).collect();
        let &[name, id, target] = fields.as_slice() else {
            return Err(Error::unexpected("for-each-ref", line));
        };
        let id = String::from_utf8_lossy(id).into_owned();
        // `origin/HEAD` says less than the branch it stands for.
        let shown = if target.is_empty() { name } else { target };
        let shown = ["refs/heads/", "refs/remotes/"]
            .iter()
            .find_map(|prefix| shown.strip_prefix(prefix.as_bytes()));
        if let (Some(shown), true) = (shown, is_id(&id)) {
            let name_of_base = Name::from(shown);
            found.push((
                name,
                Base {
                    name: name_of_base,
                    id,
                },
            ));
        }
    }
    let first = refs
        .iter()
        .find_map(|name| found.iter().find(|(found, _)| *found == name.as_bytes()));
    Ok(first.map(|(_, base)| base.clone()))
}

impl Base {
    /// Branch names that stand for the base: `origin/main` protects `main` as well.
    pub(crate) fn branches(&self) -> Vec<&[u8]> {
        let full = self.name.as_bytes();
        let short = full.strip_prefix(b"refs/heads/").unwrap_or(full);
        let remote = full.strip_prefix(b"refs/remotes/").unwrap_or(full);
        let slash = remote.iter().position(|b| *b == b'/');
        let after_remote = slash.and_then(|slash| remote.get(slash + 1..));
        [Some(short), after_remote].into_iter().flatten().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_base_protects_the_local_branch() {
        let branches = |name: &str| {
            let base = Base {
                name: Name::from(name),
                id: String::new(),
            };
            let branches = base.branches().into_iter().map(Name::from);
            branches.map(|b| b.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(branches("main"), ["main"]);
        assert_eq!(branches("origin/main"), ["origin/main", "main"]);
        assert_eq!(branches("refs/heads/a/b")[0], "a/b");
        assert_eq!(branches("refs/remotes/up/a/b")[1], "a/b");
    }
}
