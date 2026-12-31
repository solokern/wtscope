//! Settings from files, and what a repository may not decide.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;
use common::{Ran, Sandbox, entry};
use serde_json::json;
use std::{fs, os::unix::fs::symlink};

const COMMANDS: [&[&str]; 4] = [
    &["overview"],
    &["overlaps"],
    &["stale"],
    &["config", "--show"],
];

/// Where the user's file is without `XDG_CONFIG_HOME`.
const USER_FILE: &str = if cfg!(target_os = "macos") {
    "Library/Application Support/wtscope/config.toml"
} else {
    ".config/wtscope/config.toml"
};

#[test]
fn layers_and_where_each_value_comes_from() {
    let s = Sandbox::new();
    let shown = s.json(&["config", "--show"]);
    assert_eq!(
        (&shown["user_file"], &shown["repo_file"]),
        (&json!(null), &json!(null))
    );
    assert_eq!(
        shown["settings"]["stale_days"],
        json!({ "value": 0, "source": "default" })
    );

    let user = s.write(
        USER_FILE,
        "stale_days = 3\nmax_lines = 4\nprotected = ['mine']\n",
    );
    let repo = s.write(
        "repo/.wtscope.toml",
        "stale_days = 5\nprotected = ['keep/*']\n",
    );
    // From a folder further down as well.
    let shown = s.json_in("repo/src", &["config", "--show"]);
    assert_eq!(
        (&shown["user_file"], &shown["repo_file"]),
        (&json!(user), &json!(repo))
    );
    assert_eq!(
        shown["settings"]["max_lines"],
        json!({ "value": 4, "source": "user" })
    );
    assert_eq!(
        shown["settings"]["stale_days"],
        json!({ "value": 5, "source": "repo" })
    );
    let protected = shown["protected"].as_array().unwrap();
    assert_eq!(
        protected[0],
        json!({ "value": "main", "source": "default" })
    );
    assert_eq!(
        protected.last().unwrap(),
        &json!({ "value": "keep/*", "source": "repo" })
    );
    let text = s.run(&["config", "--show"]).out;
    assert!(
        text.contains("max_lines") && text.contains("repo file: "),
        "{text}"
    );

    // XDG_CONFIG_HOME comes first.
    s.write("xdg/wtscope/config.toml", "max_lines = 7");
    let mut wtscope = s.wtscope("repo");
    wtscope
        .args(["config", "--show", "--json"])
        .env("XDG_CONFIG_HOME", s.path("xdg"));
    let shown = Ran::new(wtscope.output().unwrap()).json();
    assert_eq!(shown["settings"]["max_lines"]["value"], 7);
}

#[test]
fn settings_change_the_verdict() {
    let s = Sandbox::new();
    s.git("repo", &["branch", "develop"]);
    s.worktree_with("keep/one", "x.txt", "x");
    s.worktree_with("done", "y.txt", "y");
    for branch in ["keep/one", "done"] {
        s.git("repo", &["merge", "-q", "--no-ff", "--no-edit", branch]);
    }
    // Nothing is in `develop`, which is what the defaults prefer.
    assert_eq!(s.json(&["stale"])["safe_count"], 0);
    s.write(
        "repo/.wtscope.toml",
        "base = ['main']\nprotected = ['keep/*']\n",
    );
    let found = s.json(&["stale"]);
    assert_eq!(entry(&found, "done")["verdict"], "safe_to_remove");
    assert_eq!(entry(&found, "keep/one")["verdict"], "protected");
    // A flag beats both files.
    assert_eq!(s.json(&["stale", "--base", "develop"])["safe_count"], 0);
    s.write("repo/.wtscope.toml", "stale_days = 30\n");
    assert_eq!(s.json(&["stale", "--base", "main"])["safe_count"], 0);
    assert_eq!(
        s.json(&["stale", "--base", "main", "--days", "0"])["safe_count"],
        2
    );
}

#[test]
fn a_configured_base_that_is_missing_is_not_replaced_by_a_guess() {
    let s = Sandbox::new();
    s.write("repo/.wtscope.toml", "base = ['nope']");
    let ran = s.run(&["overlaps", "--fail-on-overlap", "--json"]);
    assert_eq!((ran.code, &ran.json()["base"]), (2, &json!(null)));
}

/// Every command that reads the file has to stop, with the reason in one line.
fn assert_refused(s: &Sandbox, why: &str) {
    for args in COMMANDS {
        let ran = s.run(&[args, &["--json"]].concat());
        assert_eq!(ran.code, 3, "{args:?}: {}{}", ran.out, ran.err);
        assert_eq!(ran.json()["error"]["code"], "config");
        assert!(ran.err.contains(why), "{}", ran.err);
        assert_eq!(ran.err.lines().count(), 1, "{}", ran.err);
    }
}

#[test]
fn a_broken_or_greedy_repository_file_stops_everything() {
    let s = Sandbox::new();
    let large = format!("# {}\n", "x".repeat(70_000));
    for (text, why) in [
        ("base = [", "line 1"),
        ("\u{0}", "line 1"),
        ("fix = true", "unknown field"),
        ("timeout = 9", "your own configuration"),
        ("max_lines = 1", "your own configuration"),
        ("git = '/tmp/git'", "unknown field"),
        ("[hooks]\nafter = 'x'", "unknown field"),
        ("base = ['--upload-pack=x']", "not a branch name"),
        ("stale_days = 99999", "between 0 and 3650"),
        (large.as_str(), "larger than 64 KiB"),
    ] {
        s.write("repo/.wtscope.toml", text);
        assert_refused(&s, why);
    }
}

#[test]
fn only_a_regular_file_is_read() {
    let s = Sandbox::new();
    let file = s.path("repo/.wtscope.toml");
    s.write("secret", "token = 'hunter2'");
    for target in ["../secret", "nowhere"] {
        symlink(target, &file).unwrap();
        assert_refused(&s, "not a regular file");
        let ran = s.run(&["overview"]);
        assert!(!ran.err.contains("hunter2"));
        fs::remove_file(&file).unwrap();
    }
    fs::create_dir(&file).unwrap();
    assert_refused(&s, "not a regular file");
}

#[test]
fn a_file_outside_of_the_repository_does_not_count() {
    let s = Sandbox::new();
    s.write(".wtscope.toml", "this is not even TOML");
    s.write("repo/src/.wtscope.toml", "neither is this");
    assert_eq!(s.run_in("repo/src", &["overview"]).code, 0);
    // Your own file may be a link, and a mistake in it is reported all the same.
    s.write("dotfiles.toml", "max_lines = 0");
    let user = s.write(USER_FILE, "");
    fs::remove_file(&user).unwrap();
    symlink(s.path("dotfiles.toml"), &user).unwrap();
    assert_refused(&s, "between 1 and 1000");
}
