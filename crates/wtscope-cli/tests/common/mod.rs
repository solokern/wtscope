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
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU32, Ordering},
    time::SystemTime,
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
        // Without the last one, a commit leaves `git maintenance` running in the background. Its lock
        // comes and goes among the objects, and a snapshot would blame wtscope for that.
        let settings = "[user]\nname = Test\nemail = test@example.com\n\
            [init]\ndefaultBranch = main\n[commit]\ngpgSign = false\n[protocol \"file\"]\nallow = always\n\
            [maintenance]\nauto = false\n";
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

    /// The program, with a home of its own and a `gh` that is not the real one.
    pub fn wtscope(&self, folder: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wtscope"));
        command
            .current_dir(self.path(folder))
            .env("HOME", &self.0)
            .env("PATH", path_with("bin"))
            .env("GIT_CONFIG_NOSYSTEM", "1");
        for name in [
            "XDG_CONFIG_HOME",
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "GH_TOKEN",
            "GITHUB_TOKEN",
        ] {
            command.env_remove(name);
        }
        command
    }

    /// The Git commands that a run starts. Git writes them down if the user's own configuration asks
    /// for it.
    pub fn commands(&self, args: &[&str]) -> Vec<String> {
        self.commands_in("repo", args)
    }

    /// The same for a run in this folder.
    pub fn commands_in(&self, folder: &str, args: &[&str]) -> Vec<String> {
        let trace = self.path("trace");
        let _ = fs::remove_file(&trace);
        let settings = fs::read_to_string(self.path(".gitconfig")).unwrap();
        let target = format!("[trace2]\nperfTarget = {}\n", trace.display());
        self.write(".gitconfig", &format!("{settings}{target}"));
        let ran = self.run_in(folder, args);
        self.write(".gitconfig", &settings);
        assert!(ran.code < 2, "{}", ran.err);
        let text = fs::read_to_string(&trace).unwrap();
        fs::remove_file(trace).unwrap();
        let starts = text.lines().filter(|line| line.contains("| start "));
        starts.map(str::to_owned).collect()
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

/// A folder of programs beside this file, before all others.
fn path_with(folder: &str) -> OsString {
    let mut path = programs(folder).into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap());
    path
}

/// A folder of programs beside this file.
pub fn programs(folder: &str) -> PathBuf {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    tests.join(folder)
}

/// The Git that the tests use, for `other-git/git`.
pub fn real_git() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap();
    let mut programs = std::env::split_paths(&path).map(|folder| folder.join("git"));
    programs.find(|file| file.is_file()).unwrap()
}

/// Whether the Git that the tests use is at least 2.`minor`. CI has a very old one as well.
pub fn git_has(minor: u32) -> bool {
    let output = Command::new("git").arg("version").output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let mut numbers = text.split([' ', '.']).filter_map(|part| part.parse().ok());
    (numbers.next().unwrap(), numbers.next().unwrap()) >= (2, minor)
}

pub type Snapshot = BTreeMap<Vec<u8>, (SystemTime, u64, Vec<u8>)>;

/// Every file and folder with its time, its size and its content.
pub fn snapshot(folder: &Path) -> Snapshot {
    let mut all = Snapshot::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let meta = path.symlink_metadata().unwrap();
        let content = if meta.is_file() {
            fs::read(&path).unwrap()
        } else {
            Vec::new()
        };
        let key = path.as_os_str().as_bytes().to_vec();
        all.insert(key, (meta.modified().unwrap(), meta.len(), content));
        if meta.is_dir() {
            all.append(&mut snapshot(&path));
        }
    }
    all
}

/// What is not the same in both, down to the time stamps of folders.
pub fn changes(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let paths = before.keys().chain(after.keys());
    let changed = paths.filter(|path| before.get(*path) != after.get(*path));
    let mut changed: Vec<_> = changed
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    // A path that is in both is there twice.
    changed.sort();
    changed.dedup();
    changed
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
