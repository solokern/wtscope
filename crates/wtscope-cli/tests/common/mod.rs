//! A repository of its own for every test, and ways to run Git and wtscope in it.
#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "not every test file uses everything, and a test may panic"
)]

use serde_json::Value;
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU32, Ordering},
};

/// A folder with a home, a repository in `repo`, and room for worktrees beside it.
pub struct Sandbox(pub PathBuf);

pub struct Ran {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Ran {
    pub fn new(output: Output) -> Self {
        Self {
            code: output.status.code().unwrap(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }

    pub fn json(&self) -> Value {
        assert_eq!(self.out.lines().count(), 1, "{}{}", self.out, self.err);
        serde_json::from_str(&self.out).unwrap()
    }
}

impl Sandbox {
    /// A folder without a repository.
    pub fn empty() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("wtscope-test-{}-{id}", std::process::id());
        let folder = std::env::temp_dir().canonicalize().unwrap().join(name);
        fs::create_dir_all(&folder).unwrap();
        let sandbox = Self(folder);
        let settings = "[user]\nname = Test\nemail = test@example.com\n\
            [init]\ndefaultBranch = main\n[commit]\ngpgSign = false\n[protocol \"file\"]\nallow = always\n";
        sandbox.write(".gitconfig", settings);
        sandbox
    }

    /// A repository on `main` with one commit: `a.txt`, `b.txt` and `src/c.txt`.
    pub fn new() -> Self {
        let sandbox = Self::empty();
        fs::create_dir(sandbox.repo()).unwrap();
        sandbox.git("repo", &["init", "--quiet"]);
        for file in ["a.txt", "b.txt", "src/c.txt"] {
            sandbox.write(&format!("repo/{file}"), "one\ntwo\nthree\n");
        }
        sandbox.commit("repo", "first");
        sandbox
    }

    pub fn path(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }

    pub fn repo(&self) -> PathBuf {
        self.path("repo")
    }

    pub fn write(&self, path: &str, text: &str) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    /// Git without the settings of the machine that runs the tests.
    pub fn git_command(&self, folder: &str) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(self.path(folder))
            .env("HOME", &self.0)
            .env_remove("XDG_CONFIG_HOME")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        command
    }

    pub fn git(&self, folder: &str, args: &[impl AsRef<OsStr>]) -> String {
        let output = self.git_command(folder).args(args).output().unwrap();
        let ran = Ran::new(output);
        assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
        ran.out
    }

    /// Whether Git can list a worktree with a line break in its path. That takes 2.36.
    pub fn lists_line_breaks(&self) -> bool {
        let mut git = self.git_command("repo");
        git.args(["worktree", "list", "--porcelain", "-z"]);
        git.output().unwrap().status.success()
    }

    /// Commits everything in a worktree.
    pub fn commit(&self, folder: &str, message: &str) {
        self.git(folder, &["add", "--all"]);
        self.git(folder, &["commit", "--quiet", "--message", message]);
    }

    /// A new worktree beside the repository, on a new branch of the same name.
    pub fn worktree(&self, name: &str) -> PathBuf {
        let path = format!("../{name}");
        self.git(
            "repo",
            &["worktree", "add", "--quiet", "-b", name, &path, "main"],
        );
        self.path(name)
    }

    /// A worktree with one commit that changes one file.
    pub fn worktree_with(&self, name: &str, file: &str, text: &str) {
        self.worktree(name);
        self.write(&format!("{name}/{file}"), text);
        self.commit(name, name);
    }

    pub fn wtscope(&self, folder: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wtscope"));
        command
            .current_dir(self.path(folder))
            .env("HOME", &self.0)
            .env_remove("XDG_CONFIG_HOME")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("XDG_CONFIG_HOME");
        command
    }

    pub fn run_in(&self, folder: &str, args: &[&str]) -> Ran {
        Ran::new(self.wtscope(folder).args(args).output().unwrap())
    }

    pub fn run(&self, args: &[&str]) -> Ran {
        self.run_in("repo", args)
    }

    /// The JSON of a command that succeeds.
    pub fn json_in(&self, folder: &str, args: &[&str]) -> Value {
        let ran = self.run_in(folder, &[args, &["--json"]].concat());
        assert_eq!(ran.code, 0, "{}{}", ran.out, ran.err);
        ran.json()
    }

    pub fn json(&self, args: &[&str]) -> Value {
        self.json_in("repo", args)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `file: branch [state+state], ...` for each overlap.
pub fn overlaps(value: &Value) -> Vec<String> {
    let owner = |owner: &Value| {
        let states: Vec<_> = owner["states"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        format!(
            "{} [{}]",
            owner["branch"].as_str().unwrap_or("-"),
            states.join("+")
        )
    };
    let line = |overlap: &Value| {
        let owners: Vec<_> = overlap["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .map(owner)
            .collect();
        format!(
            "{}: {}",
            overlap["file"].as_str().unwrap(),
            owners.join(", ")
        )
    };
    value["overlaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(line)
        .collect()
}

/// The entry of a worktree, by the name of its folder.
pub fn entry<'a>(value: &'a Value, folder: &str) -> &'a Value {
    let mut entries = value["worktrees"].as_array().unwrap().iter();
    let is_it = |e: &&Value| Path::new(e["path"].as_str().unwrap()).ends_with(folder);
    entries
        .find(is_it)
        .unwrap_or_else(|| panic!("no {folder} in {value}"))
}
