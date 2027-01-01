//! The file system monitor of Git may be asked if it runs, and that is all: it is never started, and
//! nothing else that `core.fsmonitor` names is ever run.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;
use common::{Ran, Sandbox, changes, snapshot};
use serde_json::Value;
use std::{
    fs,
    io::ErrorKind,
    os::unix::{fs::PermissionsExt, fs::symlink, net::UnixListener},
    path::PathBuf,
    time::{Duration, Instant},
};

const FOLDERS: [&str; 4] = ["repo", "one", "two", "three"];
const COMMANDS: [&[&str]; 4] = [
    &["overview"],
    &["overlaps"],
    &["overlaps", "--current"],
    &["stale"],
];

/// Four worktrees that are large enough to ask a monitor. Ends the monitors with the test.
struct Large(Sandbox);

impl Large {
    fn new() -> Self {
        let s = Sandbox::new();
        // What makes a worktree large is the size of its index, so long names are enough.
        let name = "long-".repeat(46);
        for i in 0..1200 {
            s.write(&format!("repo/pad/{i}-{name}"), "");
        }
        s.write("repo/.gitignore", "*.log\n");
        s.commit("repo", "large");
        assert!(s.path("repo/.git/index").metadata().unwrap().len() > 300_000);
        for name in &FOLDERS[1..] {
            s.worktree(name);
        }
        s.git("repo", &["config", "core.untrackedCache", "true"]);
        Self(s)
    }

    fn start(&self) {
        for folder in FOLDERS {
            self.0.git(folder, &["fsmonitor--daemon", "start"]);
        }
    }

    fn is_running(&self, folder: &str) -> bool {
        let mut git = self.0.git_command(folder);
        let output = git.args(["fsmonitor--daemon", "status"]).output();
        output.unwrap().status.success()
    }

    fn socket(&self, folder: &str) -> PathBuf {
        let args = ["rev-parse", "--path-format=absolute", "--git-dir"];
        let git_dir = self.0.git(folder, &args);
        PathBuf::from(git_dir.trim_end()).join("fsmonitor--daemon.ipc")
    }

    /// How many worktrees had their monitor asked.
    fn asked(&self, args: &[&str]) -> usize {
        self.asks("repo", args).len()
    }

    /// The Git commands that asked a monitor, in a run from this folder.
    fn asks(&self, from: &str, args: &[&str]) -> Vec<String> {
        let mut commands = self.0.commands_in(from, args);
        commands.retain(|line| line.contains("core.fsmonitor=true"));
        for line in &commands {
            // Never without the setting that keeps Git from starting one.
            assert!(line.contains("fsmonitor.ipcThreads=0"), "{line}");
        }
        commands
    }

    /// From wherever wtscope is called, exactly the monitors of these worktrees are asked, and the
    /// others do not even get a new time stamp.
    fn assert_only(&self, want: &[&str], when: &str) {
        let s = &self.0;
        let cookies = |folder: &str| {
            let socket = self.socket(folder);
            let cookies = socket.with_file_name("fsmonitor--daemon").join("cookies");
            cookies.to_str().unwrap().to_owned()
        };
        let mut traces: Vec<_> = want.iter().map(|folder| cookies(folder)).collect();
        traces.sort();
        for from in FOLDERS {
            let asks = self.asks(from, &["overview"]);
            let is_asked = |folder: &&str| {
                let at = format!(" -C {} ", s.path(folder).display());
                asks.iter().any(|line| line.contains(&at))
            };
            let asked: Vec<_> = FOLDERS.into_iter().filter(is_asked).collect();
            assert_eq!(asked, want, "{when}, from {from}");
            assert_eq!(asks.len(), want.len(), "{when}, from {from}");
            let before = snapshot(&s.0);
            for args in COMMANDS {
                assert_eq!(s.json_in(from, args)["complete"], true, "{when}");
            }
            let changes = changes(&before, &snapshot(&s.0));
            assert_eq!(changes, traces, "{when}, from {from}");
        }
    }

    /// The answer of Git without a monitor, whatever the other configuration says.
    fn without(&self, folder: &str, args: &[&str]) -> Value {
        let mut wtscope = self.0.wtscope(folder);
        wtscope
            .args(args)
            .arg("--json")
            .env("GIT_CONFIG_COUNT", "1");
        wtscope.env("GIT_CONFIG_KEY_0", "core.fsmonitor");
        wtscope.env("GIT_CONFIG_VALUE_0", "false");
        Ran::new(wtscope.output().unwrap()).json()
    }
}

impl Drop for Large {
    fn drop(&mut self) {
        for folder in FOLDERS.iter().chain(&["repo/trees/four"]) {
            let mut git = self.0.git_command(folder);
            let _ = git.args(["fsmonitor--daemon", "stop"]).output();
        }
    }
}

#[test]
fn a_running_monitor_gives_the_same_answers_and_leaves_a_trace_only_in_its_own_folder() {
    let large = Large::new();
    let s = &large.0;
    s.git("repo", &["config", "core.fsmonitor", "true"]);
    large.start();
    // Git notes in the index from when on it has to ask.
    for folder in FOLDERS {
        s.git(folder, &["status"]);
        s.git(folder, &["status"]);
    }
    s.write("one/a.txt", "1");
    s.write("one/src/c.txt", "staged");
    s.git("one", &["add", "src/c.txt"]);
    s.write("one/new/deep/file.txt", "1");
    s.write("one/new/b c\u{e9}.txt", "1");
    s.write("one/only/ignored.log", "1");
    s.git("one", &["rm", "-q", "--cached", "b.txt"]);
    s.write("two/a.txt", "2");
    s.write("two/new/deep/file.txt", "2");
    s.write("two/new/b c\u{e9}.txt", "2");
    s.write("two/src/c.txt", "2");
    fs::remove_file(s.path("two/b.txt")).unwrap();
    s.git("two", &["mv", ".gitignore", "moved"]);
    // No longer tracked, and now in a folder that Git lists as a whole.
    s.git("two", &["rm", "-q", "-r", "--cached", "src"]);
    // A worktree and a repository that lie inside of another worktree, each beside a new file.
    s.git(
        "repo",
        &["worktree", "add", "-q", "-b", "four", "trees/four"],
    );
    s.write("repo/trees/note.txt", "1");
    s.git(
        "",
        &["clone", "-q", "--no-local", "repo", "three/other/nested"],
    );
    s.write("three/other/file.txt", "1");
    s.write("three/trees/note.txt", "3");

    let before = snapshot(&s.0);
    let mut answers = Vec::new();
    for folder in ["repo", "one", "two", "three"] {
        for args in COMMANDS {
            answers.push((folder, args, s.json_in(folder, args)));
        }
    }
    let traces = changes(&before, &snapshot(&s.0));
    assert!(!traces.is_empty(), "no monitor was asked");
    for trace in traces {
        assert!(trace.ends_with("/fsmonitor--daemon/cookies"), "{trace}");
    }
    for (folder, args, answer) in answers {
        assert_eq!(answer["complete"], true);
        assert_eq!(answer, large.without(folder, args), "{args:?} in {folder}");
    }
    // Git itself has started one for `four`. And `stale` leaves out the main worktree.
    assert_eq!(COMMANDS.map(|args| large.asked(args)), [5, 5, 5, 4]);
    assert_eq!(large.asked(&["overlaps", "src"]), 0);
}

#[test]
fn a_monitor_that_does_not_run_is_never_started() {
    let large = Large::new();
    let s = &large.0;
    s.git("repo", &["config", "core.fsmonitor", "true"]);
    let assert_untouched = |when: &str| {
        let before = snapshot(&s.0);
        for args in COMMANDS {
            for folder in ["repo", "one"] {
                assert_eq!(s.json_in(folder, args)["complete"], true, "{when}");
            }
        }
        assert_eq!(changes(&before, &snapshot(&s.0)), [""; 0], "{when}");
        assert_eq!(large.asked(&["overview"]), 0, "{when}");
        assert!(
            !FOLDERS.iter().any(|folder| large.is_running(folder)),
            "{when}"
        );
    };
    assert_untouched("there never was one");
    // A crash and a restart of the computer leave the socket behind, and nobody listens.
    for folder in FOLDERS {
        drop(UnixListener::bind(short(&large.socket(folder))).unwrap());
        assert!(large.socket(folder).exists());
    }
    assert_untouched("its socket is left over");
    for folder in FOLDERS {
        fs::remove_file(large.socket(folder)).unwrap();
        s.git(folder, &["fsmonitor--daemon", "start"]);
        s.git(folder, &["status"]);
        s.git(folder, &["fsmonitor--daemon", "stop"]);
    }
    assert_untouched("it has been stopped");
    // The test would notice: Git itself does start one.
    s.git("repo", &["--no-optional-locks", "status"]);
    assert!(large.is_running("repo"));
}

/// Tests run in a folder whose path is too long for the address of a socket.
fn short(socket: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::MetadataExt;
    let meta = socket.parent().unwrap().metadata().unwrap();
    let folder = PathBuf::from(format!("/.vol/{}/{}", meta.dev(), meta.ino()));
    folder.join(socket.file_name().unwrap())
}

#[test]
fn no_program_runs_in_the_place_of_a_monitor() {
    let large = Large::new();
    let s = &large.0;
    // Everything else would be fine: they are running.
    large.start();
    let sprung = s.path("sprung");
    let touch = format!("touch '{}'", sprung.display());
    let evil = s.write("evil.sh", &format!("#!/bin/sh\n{touch}\n"));
    fs::set_permissions(&evil, fs::Permissions::from_mode(0o755)).unwrap();
    let evil = evil.to_str().unwrap();
    let assert_quiet = |asked: usize, what: &str| {
        // The two ways to ask `git status`. This runs often, so once each.
        assert_eq!(s.json(&["stale"])["complete"], true, "{what}");
        assert_eq!(large.asked(&["overview"]), asked, "{what}");
        assert!(!sprung.exists(), "{what} ran");
    };
    let hooks = [
        evil.to_owned(),
        format!("sh -c \"{touch}\""),
        format!("true; {touch}"),
        format!("true && {touch}"),
        format!("true\n{touch}"),
    ];
    for hook in &hooks {
        for version in ["", "1", "2"] {
            s.git("repo", &["config", "core.fsmonitor", hook]);
            if !version.is_empty() {
                s.git("repo", &["config", "core.fsmonitorHookVersion", version]);
            }
            assert_quiet(0, &format!("{hook:?} {version}"));
            // Also where the word is right, but something else says that it is about a program.
            if !version.is_empty() {
                s.git("repo", &["config", "core.fsmonitor", "true"]);
                assert_quiet(0, &format!("true, version {version}"));
                s.git("repo", &["config", "--unset", "core.fsmonitorHookVersion"]);
            }
        }
        // The trap works: Git itself does run the program.
        s.git("repo", &["config", "core.fsmonitor", hook]);
        s.git("repo", &["--no-optional-locks", "status"]);
        assert!(sprung.exists(), "{hook:?} is never used");
        fs::remove_file(&sprung).unwrap();
    }
    // Words that mean the same to Git are not worth the doubt.
    for word in ["TRUE", "yes", "on", "1"] {
        s.git("repo", &["config", "core.fsmonitor", word]);
        assert_quiet(0, word);
    }

    // Only one worktree has the program, and the others may use their monitor.
    s.git("repo", &["config", "core.fsmonitor", "true"]);
    assert_quiet(4, "true");
    s.git("repo", &["config", "extensions.worktreeConfig", "true"]);
    s.git("two", &["config", "--worktree", "core.fsmonitor", evil]);
    assert_quiet(3, "config.worktree");
    s.git(
        "two",
        &["config", "--worktree", "--unset", "core.fsmonitor"],
    );
    let include = s.path("evil.inc");
    let include = include.to_str().unwrap();
    s.git(
        "repo",
        &["config", "--file", include, "core.fsmonitor", evil],
    );
    for condition in ["gitdir:**/two", "onbranch:two"] {
        let key = format!("includeIf.{condition}.path");
        s.git("repo", &["config", &key, include]);
        assert_quiet(3, condition);
        s.git("repo", &["config", "--unset", &key]);
    }
}

/// wtscope reads the settings where it is called. What only holds there must not reach the others.
#[test]
fn a_setting_of_one_worktree_is_not_one_of_the_others() {
    let large = Large::new();
    let s = &large.0;
    large.start();
    // Everybody has a monitor, and an index that says so. Only the settings are in the way.
    for folder in FOLDERS {
        s.git(folder, &["-c", "core.fsmonitor=true", "status"]);
        s.git(folder, &["-c", "core.fsmonitor=true", "status"]);
    }
    s.git("repo", &["config", "extensions.worktreeConfig", "true"]);
    let set = |folder: &str, value: &str| {
        s.git(folder, &["config", "--worktree", "core.fsmonitor", value]);
    };
    let unset = |folder: &str| {
        let args = ["config", "--worktree", "--unset", "core.fsmonitor"];
        s.git(folder, &args);
        // Without the file, this worktree looks like one that never had settings of its own.
        let file = large.socket(folder).with_file_name("config.worktree");
        fs::remove_file(file).unwrap();
    };

    s.git("repo", &["config", "core.fsmonitor", "false"]);
    set("two", "true");
    large.assert_only(&["two"], "on in a linked one");
    unset("two");

    s.git("repo", &["config", "core.fsmonitor", "true"]);
    set("two", "false");
    large.assert_only(&["repo", "one", "three"], "off in a linked one");
    unset("two");

    s.git("repo", &["config", "--unset", "core.fsmonitor"]);
    set("repo", "true");
    assert!(s.path("repo/.git/config.worktree").exists());
    large.assert_only(&["repo"], "on in the main one");
}

#[test]
fn a_socket_that_is_not_the_one_of_a_monitor_is_left_alone() {
    let large = Large::new();
    let s = &large.0;
    s.git("repo", &["config", "core.fsmonitor", "true"]);
    // A link that leads to another program, such as an agent for keys.
    let elsewhere = s.path("agent");
    let agent = UnixListener::bind(short(&elsewhere)).unwrap();
    agent.set_nonblocking(true).unwrap();
    symlink(&elsewhere, large.socket("repo")).unwrap();
    s.write("elsewhere", "no socket");
    fs::copy(s.path("elsewhere"), large.socket("one")).unwrap();
    fs::create_dir(large.socket("two")).unwrap();
    for args in COMMANDS {
        assert_eq!(s.json(args)["complete"], true);
    }
    assert_eq!(large.asked(&["overview"]), 0);
    assert_eq!(agent.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

#[test]
fn a_monitor_that_never_answers_makes_the_answer_incomplete() {
    let large = Large::new();
    let s = &large.0;
    s.git("repo", &["config", "core.fsmonitor", "true"]);
    s.write(
        "Library/Application Support/wtscope/config.toml",
        "timeout = 1\n",
    );
    let _silent = UnixListener::bind(short(&large.socket("one"))).unwrap();
    let start = Instant::now();
    let ran = s.run(&["overlaps", "--fail-on-overlap", "--json"]);
    assert_eq!(
        (ran.code, &ran.json()["complete"]),
        (2, &false.into()),
        "{}",
        ran.out
    );
    assert!(start.elapsed() < Duration::from_secs(10));
}
