//! One line per worktree.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;
use common::{Sandbox, entry, overlaps};
use serde_json::json;
use std::fs;

#[test]
fn counts_everything_once() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.write("one/b.txt", "staged");
    s.git("one", &["add", "b.txt"]);
    s.write("one/src/c.txt", "edited");
    s.write("one/new/x", "new");
    s.write("one/new/y", "new");
    s.write("repo/a.txt", "main moved on");
    s.commit("repo", "second");
    let found = s.json_in("one/src", &["overview"]);
    assert_eq!(found["kind"], "overview");
    assert_eq!(found["base"]["name"], "main");
    let one = entry(&found, "one");
    for (key, want) in [
        ("ahead", json!(1)),
        ("behind", json!(1)),
        ("staged", json!(1)),
        ("unstaged", json!(1)),
        ("untracked", json!(2)),
        ("conflicted", json!(0)),
        ("current", json!(true)),
        ("main", json!(false)),
        ("locked", json!(false)),
        ("branch", json!("one")),
        ("in_progress", json!(null)),
    ] {
        assert_eq!(one[key], want, "{key}");
    }
    let main = entry(&found, "repo");
    assert_eq!((&main["ahead"], &main["behind"]), (&json!(0), &json!(0)));
    assert_eq!(
        (&main["main"], &main["current"]),
        (&json!(true), &json!(false))
    );
}

#[test]
fn a_line_for_each_worktree_and_each_overlap() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.worktree("two");
    s.write("two/a.txt", "2");
    s.git("repo", &["worktree", "lock", "../two"]);
    let text = s.run_in("two", &["overview"]).out;
    let head = s.git("repo", &["rev-parse", "--short=8", "HEAD"]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "{text}");
    assert_eq!(
        lines[0],
        format!("3 worktrees, 1 overlapping file, base main {}", head.trim())
    );
    assert!(lines[1].starts_with("main ") && lines[1].contains("  +0 -0  clean  "));
    assert!(lines[2].starts_with("one ") && lines[2].contains("  +1 -0  clean, 1 overlap  "));
    assert!(lines[3].starts_with("two* "));
    assert!(
        lines[3].contains("  1 unstaged, locked, 1 overlap  "),
        "{text}"
    );
    assert!(lines[3].ends_with(s.path("two").to_str().unwrap()));
    assert_eq!(lines[4], "! a.txt: one [committed], two* [unstaged]");
}

#[test]
fn long_lists_are_cut_in_text_and_complete_in_json() {
    let s = Sandbox::new();
    for name in ["one", "two"] {
        s.worktree(name);
        for i in 0..14 {
            s.write(&format!("{name}/new/{i}.txt"), name);
        }
    }
    for command in ["overview", "overlaps"] {
        assert_eq!(s.json(&[command])["overlaps"].as_array().unwrap().len(), 14);
        let text = s.run(&[command]).out;
        assert_eq!(text.matches("untracked]").count(), 20, "{text}");
        assert!(text.contains("\n+4 more, see --json\n"), "{text}");
    }
}

#[test]
fn a_branch_without_commits() {
    let s = Sandbox::empty();
    fs::create_dir(s.repo()).unwrap();
    s.git("repo", &["init", "-q"]);
    s.write("repo/a.txt", "a");
    let found = s.json(&["overview"]);
    let main = &found["worktrees"][0];
    assert_eq!(
        (&main["head"], &main["branch"]),
        (&json!(null), &json!("main"))
    );
    assert_eq!(
        (&main["untracked"], &main["ahead"]),
        (&json!(1), &json!(null))
    );
    assert_eq!(found["complete"], false);
}

#[test]
fn conflicts_are_counted_as_such() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.write("repo/a.txt", "main");
    s.commit("repo", "second");
    assert!(
        !s.git_command("one")
            .args(["merge", "-q", "main"])
            .status()
            .unwrap()
            .success()
    );
    let found = s.json(&["overview"]);
    let one = entry(&found, "one");
    assert_eq!((&one["conflicted"], &one["staged"]), (&json!(1), &json!(0)));
    assert_eq!(one["in_progress"], "merge");
}

#[test]
fn the_base_is_the_first_that_exists() {
    let s = Sandbox::new();
    let base = |args: &[&str]| s.json(&[&["overview"], args].concat())["base"]["name"].clone();
    assert_eq!(base(&[]), "main");
    s.git("repo", &["branch", "develop"]);
    assert_eq!(base(&[]), "develop");
    s.git(
        "repo",
        &["update-ref", "refs/remotes/origin/develop", "HEAD"],
    );
    assert_eq!(base(&[]), "origin/develop");
    s.git("repo", &["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
    s.git(
        "repo",
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    assert_eq!(base(&[]), "origin/trunk");
    // Any revision can be given, a tag or a commit as well.
    s.git("repo", &["tag", "-a", "-m", "x", "v1"]);
    for name in ["v1", "HEAD~0", "main"] {
        assert_eq!(base(&["--base", name]), name);
    }
}

#[test]
fn a_submodule_is_a_repository_of_its_own() {
    let s = Sandbox::new();
    s.git("", &["clone", "-q", "repo", "library"]);
    s.git(
        "repo",
        &["submodule", "--quiet", "add", "../library", "lib"],
    );
    s.commit("repo", "submodule");
    s.git(
        "repo/lib",
        &["worktree", "add", "-q", "-b", "other", "../../other"],
    );
    for folder in ["repo/lib", "other"] {
        s.write(&format!("{folder}/a.txt"), folder);
    }
    for folder in ["repo/lib", "other"] {
        let found = s.json_in(folder, &["overlaps"]);
        assert_eq!(overlaps(&found).len(), 1, "{folder}: {found}");
        assert_eq!(found["complete"], true);
        assert_eq!(
            found["overlaps"][0]["worktrees"][0]["path"],
            json!(s.path("repo/lib"))
        );
    }
    // From outside, it is one changed entry.
    assert_eq!(s.json(&["overview"])["worktrees"][0]["unstaged"], 1);
}

#[test]
fn errors_have_a_message_and_a_code() {
    let s = Sandbox::empty();
    s.write("plain/file", "");
    let nowhere = ["--root", "/does/not/exist"];
    for (args, why) in [
        (&["overview"][..], "not a git repository"),
        (&["overlaps", "--fail-on-overlap"], "not a git repository"),
        (&["stale", nowhere[0], nowhere[1]], "No such file"),
    ] {
        let ran = s.run_in("plain", &[args, &["--json"]].concat());
        assert_eq!(ran.code, 2, "{args:?}");
        let error = &ran.json()["error"];
        assert_eq!(error["code"], "git");
        assert!(error["message"].as_str().unwrap().contains(why), "{error}");
        assert_eq!(ran.err.lines().count(), 1, "{}", ran.err);
        // Without --json, stdout stays empty.
        assert_eq!(s.run_in("plain", args).out, "");
    }
    let s = Sandbox::new();
    let ran = s.run(&["overview", "--base", "nope"]);
    assert_eq!((ran.code, ran.out.as_str()), (2, ""));
    assert!(ran.err.contains("\"nope\" is not a commit"), "{}", ran.err);
}

#[test]
fn a_reader_that_leaves_early_is_no_error() {
    let s = Sandbox::new();
    let mut child = s
        .wtscope("repo")
        .arg("overview")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    assert_eq!(child.wait().unwrap().code(), Some(0));
}
