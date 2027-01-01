//! What each branch has committed since it left the base.
//!
//! Asking Git once per worktree would take two or three processes each. Here, one `git rev-list`
//! finds every merge base and one `git diff-tree` finds every changed file, for any number of
//! worktrees.

use crate::{Error, Name, Result, content::Version, git::Git, pool, worktree::is_id};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::OsStr,
    panic::resume_unwind,
    path::Path,
    thread,
};

/// The commits of one worktree that the base does not have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Branch {
    /// How many commits.
    pub(crate) ahead: usize,
    /// The files that it changed, with their content. Not those that look the same in the base by
    /// now, because a squash merge brought them there.
    pub(crate) files: HashMap<Name, Version>,
    /// Whether it changed files, and all of them look the same in the base. `None` if unknown.
    pub(crate) landed: Option<bool>,
}

/// For each of the commits `heads`, its [`Branch`] in relation to the commit `base`.
///
/// If Git fails for one, only that one gets an error. With `paths`, only files in there are listed.
pub(crate) fn since(
    git: &Git,
    dir: &Path,
    base: &str,
    heads: &BTreeSet<&str>,
    paths: &[Name],
) -> HashMap<String, Result<Branch>> {
    let mut branches = HashMap::new();
    let mut pairs = Vec::new();
    let mut aheads = HashMap::new();
    let mut heads = heads.clone();
    if heads.remove(base) {
        // Nothing to ask for.
        branches.insert(base.to_owned(), Ok(Branch::default()));
    }
    for (head, trace) in traces(git, dir, base, &heads) {
        match trace.and_then(|trace| merge_base(git, dir, base, head, trace)) {
            Ok((0, _)) => drop(branches.insert(head.to_owned(), Ok(Branch::default()))),
            Ok((ahead, from)) => {
                aheads.insert(head, ahead);
                pairs.push((head, from));
            }
            Err(error) => drop(branches.insert(head.to_owned(), Err(error))),
        }
    }
    // Unless the base has moved on, nothing of a branch can be in it.
    let moved: Vec<(&str, String)> = pairs
        .iter()
        .filter(|(_, from)| from != base)
        .map(|(head, _)| (*head, base.to_owned()))
        .collect();
    let (changed, differing) = thread::scope(|scope| {
        let differing = scope.spawn(|| diffs(git, dir, &moved, paths));
        let changed = diffs(git, dir, &pairs, paths);
        (
            changed,
            differing
                .join()
                .unwrap_or_else(|panic| resume_unwind(panic)),
        )
    });
    let mut differing: HashMap<&str, _> = differing.into_iter().collect();
    for (head, files) in changed {
        let ahead = aheads.get(head).copied().unwrap_or_default();
        let branch = files.map(|files| match differing.remove(head) {
            None => Branch::new(ahead, files, Some(false)),
            // Then all of its changes count as open, which can only report too much.
            Some(Err(_)) => Branch::new(ahead, files, None),
            Some(Ok(differing)) => {
                let had_files = !files.is_empty();
                let open = files
                    .into_iter()
                    .filter(|(file, _)| differing.contains_key(file));
                let open: HashMap<Name, Version> = open.collect();
                let landed = had_files && open.is_empty();
                Branch::new(ahead, open, Some(landed))
            }
        });
        // Some of the files say nothing about all of them.
        let branch = branch.map(|branch| Branch {
            landed: branch.landed.filter(|_| paths.is_empty()),
            ..branch
        });
        branches.insert(head.to_owned(), branch);
    }
    branches
}

impl Branch {
    fn new(ahead: usize, files: HashMap<Name, Version>, landed: Option<bool>) -> Self {
        Self {
            ahead,
            files,
            landed,
        }
    }
}

/// How many commits a head has on its own, and which commits of the base they build on.
#[derive(Debug, Default, PartialEq, Eq)]
struct Trace {
    ahead: usize,
    bases: BTreeSet<String>,
}

fn traces<'a>(
    git: &Git,
    dir: &Path,
    base: &str,
    heads: &BTreeSet<&'a str>,
) -> Vec<(&'a str, Result<Trace>)> {
    let without_base = format!("^{base}");
    let mut args = vec!["rev-list", "--parents", "--boundary"];
    args.extend(heads);
    args.extend([without_base.as_str(), "--"]);
    if heads.is_empty() {
        return Vec::new();
    }
    let output = git.run(dir, &args);
    let graph = output.and_then(|output| Graph::parse(&output));
    match graph {
        Ok(graph) => heads
            .iter()
            .map(|head| (*head, Ok(graph.trace(head))))
            .collect(),
        // One broken head must not take the others with it.
        Err(_) if heads.len() > 1 => heads
            .iter()
            .flat_map(|head| traces(git, dir, base, &BTreeSet::from([*head])))
            .collect(),
        Err(error) => heads
            .iter()
            .map(|head| (*head, Err(error.clone())))
            .collect(),
    }
}

/// The commits that are not in the base, each with its parents.
#[derive(Debug, Default)]
struct Graph(HashMap<String, Vec<String>>);

impl Graph {
    /// Reads lines of `<commit> <parent>...`. The boundary, marked with `-`, belongs to the base.
    fn parse(output: &[u8]) -> Result<Self> {
        let text =
            std::str::from_utf8(output).map_err(|_| Error::unexpected("rev-list", output))?;
        let mut graph = Self::default();
        for line in text.lines().filter(|line| !line.starts_with('-')) {
            let mut ids = line.split(' ').map(str::to_owned);
            let commit = ids.next().filter(|id| is_id(id));
            let commit = commit.ok_or_else(|| Error::unexpected("rev-list", line.as_bytes()))?;
            graph.0.insert(commit, ids.collect());
        }
        Ok(graph)
    }

    fn trace(&self, head: &str) -> Trace {
        let mut trace = Trace::default();
        let mut seen = HashSet::from([head]);
        let mut queue = vec![head];
        while let Some(commit) = queue.pop() {
            let Some(parents) = self.0.get(commit) else {
                trace.bases.insert(commit.to_owned());
                continue;
            };
            trace.ahead += 1;
            queue.extend(
                parents
                    .iter()
                    .map(String::as_str)
                    .filter(|p| seen.insert(p)),
            );
        }
        trace
    }
}

/// The number of commits, and the commit to compare with.
fn merge_base(
    git: &Git,
    dir: &Path,
    base: &str,
    head: &str,
    trace: Trace,
) -> Result<(usize, String)> {
    let mut bases = trace.bases.into_iter();
    match (bases.next(), bases.next()) {
        (Some(only), None) => Ok((trace.ahead, only)),
        // The base was merged into the branch along the way. Which one counts is up to Git.
        (Some(_), Some(_)) => {
            let output = git.run(dir, &["merge-base", base, head])?;
            let text = String::from_utf8_lossy(&output);
            let id = text.lines().next().filter(|id| is_id(id));
            let id = id.ok_or_else(|| Error::unexpected("merge-base", &output))?;
            Ok((trace.ahead, id.to_owned()))
        }
        (None, _) => Err(Error::NoBase(
            "it has no commit in common with the base, or a shallow clone cut it off".to_owned(),
        )),
    }
}

/// For each pair of `(head, from)`, the files that differ, with their content in `head`.
///
/// A head may appear only once.
fn diffs<'a>(
    git: &Git,
    dir: &Path,
    pairs: &[(&'a str, String)],
    paths: &[Name],
) -> Vec<(&'a str, Result<HashMap<Name, Version>>)> {
    if pairs.is_empty() {
        return Vec::new();
    }
    let args = [
        "diff-tree",
        "--stdin",
        "--always",
        "-r",
        "--raw",
        "-z",
        "--no-abbrev",
        "--no-renames",
        "--ignore-submodules=none",
        "--",
    ];
    let args = args.iter().map(OsStr::new);
    let args: Vec<&OsStr> = args.chain(paths.iter().map(Name::as_os_str)).collect();
    // A line of commits means: the first one, as if the others were its parents.
    let lines: Vec<String> = pairs
        .iter()
        .map(|(head, from)| format!("{head} {from}\n"))
        .collect();
    let output = git.run_with(dir, &args, lines.concat().into_bytes());
    match output.and_then(|output| parse_diffs(&output, pairs)) {
        Ok(files) => pairs
            .iter()
            .zip(files)
            .map(|((head, _), files)| (*head, Ok(files)))
            .collect(),
        Err(_) if pairs.len() > 1 => pairs
            .chunks(1)
            .flat_map(|pair| diffs(git, dir, pair, paths))
            .collect(),
        Err(error) => pairs
            .iter()
            .map(|(head, _)| (*head, Err(error.clone())))
            .collect(),
    }
}

/// Reads `<head> NUL`, then `:<mode> <mode> <id> <id> <letter> NUL <path> NUL` for each file.
fn parse_diffs(output: &[u8], pairs: &[(&str, String)]) -> Result<Vec<HashMap<Name, Version>>> {
    let mut found: Vec<HashMap<Name, Version>> = Vec::with_capacity(pairs.len());
    let mut fields = output.split(|b| *b == 0).filter(|field| !field.is_empty());
    while let Some(field) = fields.next() {
        let wrong = || Error::unexpected("diff-tree", field);
        let Some(meta) = field.strip_prefix(b":") else {
            // The answers have to come in the order of the questions.
            let (head, _) = pairs.get(found.len()).ok_or_else(wrong)?;
            if field != head.as_bytes() {
                return Err(wrong());
            }
            found.push(HashMap::new());
            continue;
        };
        let meta: Vec<&[u8]> = meta.split(|b| *b == b' ').collect();
        let (&[_, mode, _, id, _], Some(path), Some(files)) =
            (meta.as_slice(), fields.next(), found.last_mut())
        else {
            return Err(wrong());
        };
        files.insert(Name::from(path), Version::object(mode, id));
    }
    if found.len() == pairs.len() {
        Ok(found)
    } else {
        Err(Error::unexpected("diff-tree", b"too few commits"))
    }
}

/// How many commits of the base each head lacks. A head that Git cannot count is left out.
///
/// One process answers for all branches. It takes Git 2.41, and heads that are on a branch.
pub(crate) fn behind(
    git: &Git,
    dir: &Path,
    base: &str,
    heads: &BTreeSet<&str>,
    branches: &[&Name],
) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    if !branches.is_empty() {
        let format = format!("--format=%(objectname) %(ahead-behind:{base})");
        let refs: Vec<Name> = branches.iter().map(|b| full_name(b)).collect();
        let mut args = vec![OsStr::new("for-each-ref"), OsStr::new(&format)];
        args.extend(refs.iter().map(Name::as_os_str));
        let output = git.run_with(dir, &args, Vec::new()).unwrap_or_default();
        for line in String::from_utf8_lossy(&output).lines() {
            let mut fields = line.split(' ');
            if let (Some(id), Some(Ok(count))) = (fields.next(), fields.nth(1).map(str::parse)) {
                counts.insert(id.to_owned(), count);
            }
        }
    }
    let missing: Vec<&str> = heads
        .iter()
        .copied()
        .filter(|h| !counts.contains_key(*h))
        .collect();
    let count = |head: &&str| {
        let args = ["rev-list", "--count", base, &format!("^{head}"), "--"];
        let output = git.run(dir, &args).ok()?;
        let count = String::from_utf8_lossy(&output).trim().parse().ok()?;
        Some(((*head).to_owned(), count))
    };
    counts.extend(pool::map(&missing, count).into_iter().flatten());
    counts
}

/// The branch with `refs/heads/`, so that it can never be taken for an option.
pub(crate) fn full_name(branch: &Name) -> Name {
    Name::from([b"refs/heads/", branch.as_bytes()].concat().as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A commit id made of one letter.
    fn id(letter: char) -> String {
        letter.to_string().repeat(40)
    }

    fn graph(lines: &[&str]) -> Graph {
        let line = |line: &&str| {
            let (mark, ids) = line.strip_prefix('-').map_or(("", *line), |ids| ("-", ids));
            let ids: Vec<String> = ids.chars().map(id).collect();
            format!("{mark}{}\n", ids.join(" "))
        };
        Graph::parse(lines.iter().map(line).collect::<String>().as_bytes()).unwrap()
    }

    fn trace(graph: &Graph, head: char) -> (usize, String) {
        let trace = graph.trace(&id(head));
        let bases = trace.bases.iter().filter_map(|id| id.chars().next());
        (trace.ahead, bases.collect())
    }

    #[test]
    fn finds_where_each_head_left_the_base() {
        // f-e-0 and a-0 are branches, a-c merges the base at 1.
        let graph = graph(&["fe", "e0", "ca1", "a0", "-0", "-1"]);
        assert_eq!(trace(&graph, 'f'), (2, "0".into()));
        assert_eq!(trace(&graph, 'a'), (1, "0".into()));
        assert_eq!(trace(&graph, 'c'), (2, "01".into()));
        // A head that the base has already.
        assert_eq!(trace(&graph, '1'), (0, "1".into()));
    }

    #[test]
    fn a_diamond_is_counted_once_and_a_root_has_no_base() {
        let graph = graph(&["dbc", "ba", "ca", "a0", "ef", "f", "-0"]);
        assert_eq!(trace(&graph, 'd'), (4, "0".into()));
        assert_eq!(trace(&graph, 'e'), (2, String::new()));
        assert!(Graph::parse(b"what is this\n").is_err());
    }

    #[test]
    fn reads_the_diffs_of_several_heads() {
        let (a, b, c) = (id('a'), id('b'), id('c'));
        let output = format!(
            "{a}\0:100644 100755 11 22 M\0x y\0:100644 000000 11 00 D\0:gone\0{b}\0{c}\0\
             :000000 100644 00 33 A\0new\nline\0"
        );
        let pairs = [&a, &b, &c].map(|head| (head.as_str(), String::new()));
        let found = parse_diffs(output.as_bytes(), &pairs).unwrap();
        assert_eq!(
            found[0][&Name::from("x y")],
            Version::object(b"100755", b"22")
        );
        assert_eq!(found[0][&Name::from(":gone")], Version::Deleted);
        assert!(found[1].is_empty());
        assert_eq!(found[2].len(), 1);
    }

    #[test]
    fn a_diff_with_a_gap_is_an_error() {
        let (a, b) = (id('a'), id('b'));
        let pairs = [&a, &b].map(|head| (head.as_str(), String::new()));
        for output in [
            String::new(),
            format!("{a}\0"),
            format!("{b}\0{a}\0"),
            format!("{a}\0{b}\0{a}\0"),
            format!("{a}\0:100644 100644 11 22 M\0"),
            ":100644 100644 11 22 M\0x\0".to_owned(),
        ] {
            assert!(
                parse_diffs(output.as_bytes(), &pairs).is_err(),
                "{output:?}"
            );
        }
    }
}
