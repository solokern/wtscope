//! Files that are changed in more than one worktree.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;
use common::{Sandbox, overlaps};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt};

const NONE: [&str; 0] = [];

#[test]
fn commits_and_edits_count_alike() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.worktree("two");
    s.write("two/a.txt", "2");
    s.write("two/b.txt", "2");
    s.worktree("three");
    s.write("three/b.txt", "3");
    s.git("three", &["add", "b.txt"]);
    s.write("three/src/c.txt", "nobody else");
    let found = s.json(&["overlaps"]);
    let want = [
        "a.txt: one [committed], two [unstaged]",
        "b.txt: three [staged], two [unstaged]",
    ];
    assert_eq!(overlaps(&found), want);
    assert_eq!(found["overlap_count"], 2);
    assert_eq!(found["complete"], true);
    assert_eq!(found["worktree_count"], 4);
}

#[test]
fn every_state_has_a_name() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.write("one/a.txt", "1 staged");
    s.git("one", &["add", "a.txt"]);
    s.write("one/a.txt", "1 edited");
    s.write("one/new.txt", "1");
    fs::remove_file(s.path("one/b.txt")).unwrap();
    s.worktree("two");
    s.write("two/a.txt", "2");
    s.write("two/new.txt", "2");
    s.write("two/b.txt", "2");
    let want = [
        "a.txt: one [committed+staged+unstaged], two [unstaged]",
        "b.txt: one [unstaged+deleted], two [unstaged]",
        "new.txt: one [untracked], two [untracked]",
    ];
    assert_eq!(overlaps(&s.json(&["overlaps"])), want);
}

#[test]
fn stacked_branches_only_overlap_where_they_differ() {
    let s = Sandbox::new();
    s.worktree_with("base", "a.txt", "a");
    s.write("base/b.txt", "b");
    s.commit("base", "more");
    s.git(
        "repo",
        &["worktree", "add", "-q", "-b", "top", "../top", "base"],
    );
    s.write("top/src/c.txt", "c");
    s.commit("top", "top");
    let found = s.json(&["overlaps"]);
    assert_eq!(overlaps(&found), NONE);
    assert_eq!(found["identical_count"], 2);
    assert_eq!(s.run(&["overlaps", "--fail-on-overlap"]).code, 0);

    s.write("top/b.txt", "b, but better");
    s.commit("top", "change what the base of the stack did");
    let found = s.json(&["overlaps"]);
    assert_eq!(
        overlaps(&found),
        ["b.txt: base [committed], top [committed]"]
    );
    assert_eq!(found["identical_count"], 1);
    assert_eq!(s.run(&["overlaps", "--fail-on-overlap"]).code, 1);
}

#[test]
fn the_same_content_is_no_overlap_however_it_got_there() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "same");
    s.write("one/new.txt", "same");
    fs::remove_file(s.path("one/b.txt")).unwrap();
    s.worktree("two");
    s.write("two/a.txt", "same");
    s.write("two/new.txt", "same");
    s.git("two", &["add", "new.txt"]);
    s.git("two", &["rm", "-q", "b.txt"]);
    let found = s.json(&["overlaps"]);
    assert_eq!(overlaps(&found), NONE);
    assert_eq!(found["identical_count"], 3);

    // The same bytes with another mode are another file.
    let program = s.path("two/new.txt");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(s.json(&["overlaps"])["overlap_count"], 1);
}

#[test]
fn what_cannot_be_compared_counts_as_different() {
    let s = Sandbox::new();
    for name in ["one", "two"] {
        s.worktree(name);
        std::os::unix::fs::symlink("a.txt", s.path(name).join("link")).unwrap();
        s.write(&format!("{name}/a.txt"), "staged");
        s.git(name, &["add", "a.txt"]);
        s.write(&format!("{name}/a.txt"), "edited");
    }
    let want = [
        "a.txt: one [staged+unstaged], two [staged+unstaged]",
        "link: one [untracked], two [untracked]",
    ];
    assert_eq!(overlaps(&s.json(&["overlaps"])), want);
}

#[test]
fn a_squash_merge_ends_the_overlap() {
    let s = Sandbox::new();
    s.worktree_with("done", "a.txt", "done");
    s.git("repo", &["merge", "-q", "--squash", "done"]);
    s.commit("repo", "squashed");
    s.worktree("next");
    s.write("next/a.txt", "next");
    // The work of `done` is in the base, so there is nothing left to collide with.
    assert_eq!(overlaps(&s.json(&["overlaps"])), NONE);
    s.write("done/a.txt", "not done after all");
    assert_eq!(s.json(&["overlaps"])["overlap_count"], 1);
}

#[test]
fn a_rename_touches_both_paths() {
    let s = Sandbox::new();
    s.worktree("one");
    s.git("one", &["mv", "a.txt", "renamed.txt"]);
    s.commit("one", "rename");
    s.worktree("two");
    s.write("two/a.txt", "edited under the old name");
    let want = ["a.txt: one [committed+deleted], two [unstaged]"];
    assert_eq!(overlaps(&s.json(&["overlaps"])), want);
}

#[test]
fn the_current_scope_leaves_the_fights_of_others_alone() {
    let s = Sandbox::new();
    for (name, file) in [
        ("one", "a.txt"),
        ("two", "a.txt"),
        ("two", "b.txt"),
        ("me", "b.txt"),
    ] {
        if !s.path(name).exists() {
            s.worktree(name);
        }
        s.write(&format!("{name}/{file}"), name);
    }
    assert_eq!(s.json(&["overlaps"])["overlap_count"], 2);
    let mine = s.json_in("me", &["overlaps", "--current"]);
    assert_eq!(overlaps(&mine), ["b.txt: me [unstaged], two [unstaged]"]);
    assert_eq!(mine["scope"], "current");
    // The main worktree has no changes, so it has no overlaps either.
    let gate = ["overlaps", "--current", "--fail-on-overlap"];
    assert_eq!(s.run(&gate).code, 0);
    assert_eq!(s.run_in("me", &gate).code, 1);
    // Everything is listed for all, but the own ones come first.
    let all = overlaps(&s.json_in("me", &["overlaps"]));
    assert!(all[0].starts_with("b.txt") && all[1].starts_with("a.txt"));
}

#[test]
fn the_current_scope_only_names_those_who_differ() {
    let s = Sandbox::new();
    for (name, text) in [("me", "x"), ("same", "x"), ("other", "y")] {
        s.worktree_with(name, "a.txt", text);
    }
    let want = ["a.txt: me [committed], other [committed]"];
    assert_eq!(overlaps(&s.json_in("me", &["overlaps", "--current"])), want);
}

#[test]
fn paths_answer_who_else_is_there_before_the_first_edit() {
    let s = Sandbox::new();
    s.worktree_with("other", "src/c.txt", "other");
    s.write("other/src/new.txt", "other");
    s.worktree("me");
    let ask = |folder: &str, path: &str| overlaps(&s.json_in(folder, &["overlaps", path]));
    let file = "src/c.txt: other [committed]";
    assert_eq!(ask("me", "src/c.txt"), [file]);
    assert_eq!(ask("me/src", "c.txt"), [file]);
    assert_eq!(ask("me/src", "../src/./c.txt"), [file]);
    assert_eq!(ask("me", s.path("me/src/c.txt").to_str().unwrap()), [file]);
    assert_eq!(ask("me", "src/"), [file, "src/new.txt: other [untracked]"]);
    assert_eq!(ask("me", ".").len(), 2);
    assert_eq!(ask("me", "sr"), NONE);
    assert_eq!(ask("me", "a.txt"), NONE);
    // Your own changes are not somebody else's.
    assert_eq!(ask("other", "src"), NONE);
    let gate = |path| {
        s.run_in("me", &["overlaps", "--fail-on-overlap", "--", path])
            .code
    };
    assert_eq!((gate("src/new.txt"), gate("a.txt")), (1, 0));
    // The same content is fine.
    s.write("me/src/c.txt", "other");
    assert_eq!(
        s.json_in("me", &["overlaps", "src/c.txt"])["identical_count"],
        1
    );
}

#[test]
fn a_path_elsewhere_is_an_error_and_not_a_no() {
    let s = Sandbox::new();
    s.worktree("other");
    for path in ["../other/a.txt", "/etc/hosts", "../.."] {
        let ran = s.run(&["overlaps", "--json", path]);
        assert_eq!(ran.code, 2, "{path}");
        assert_eq!(ran.json()["error"]["code"], "usage");
    }
}

#[test]
fn detached_worktrees_take_part() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.git(
        "repo",
        &["worktree", "add", "-q", "--detach", "../loose", "main"],
    );
    s.write("loose/a.txt", "2");
    s.commit("loose", "loose");
    let found = s.json(&["overlaps"]);
    assert_eq!(overlaps(&found), ["a.txt: - [committed], one [committed]"]);
    let text = s.run(&["overlaps"]).out;
    assert!(text.contains("@loose [committed]"), "{text}");
}

#[test]
fn a_branch_that_merged_the_base_has_only_its_own_changes() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.worktree_with("two", "src/c.txt", "2");
    s.write("repo/b.txt", "main moved on");
    s.commit("repo", "second");
    s.git("one", &["merge", "-q", "--no-edit", "main"]);
    s.write("two/b.txt", "2");
    assert_eq!(overlaps(&s.json(&["overlaps"])), NONE);
    s.write("two/a.txt", "2");
    assert_eq!(s.json(&["overlaps"])["overlap_count"], 1);
}

#[test]
fn several_merge_bases_are_left_to_git() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.write("repo/b.txt", "main");
    s.commit("repo", "second");
    // Each merges the other as it was before: a criss-cross.
    let (one, main) = (
        s.git("one", &["rev-parse", "HEAD"]),
        s.git("repo", &["rev-parse", "HEAD"]),
    );
    s.git("repo", &["merge", "-q", "--no-edit", one.trim()]);
    s.git("one", &["merge", "-q", "--no-edit", main.trim()]);
    s.write("one/src/c.txt", "1");
    s.commit("one", "after");
    s.worktree("two");
    s.write("two/src/c.txt", "2");
    let found = s.json(&["overlaps"]);
    assert_eq!(
        overlaps(&found),
        ["src/c.txt: one [committed], two [unstaged]"]
    );
    assert_eq!(found["complete"], true);
}

#[test]
fn nested_worktrees_are_not_files_of_the_outer_one() {
    let s = Sandbox::new();
    for name in ["x", "y"] {
        let path = format!(".worktrees/{name}");
        s.git("repo", &["worktree", "add", "-q", "-b", name, &path]);
        s.write(&format!("repo/{path}/a.txt"), name);
    }
    let found = s.json(&["overlaps"]);
    assert_eq!(overlaps(&found), ["a.txt: x [unstaged], y [unstaged]"]);
    let main = &s.json(&["overview"])["worktrees"][0];
    assert_eq!(
        (&main["untracked"], &main["main"]),
        (&json!(0), &json!(true))
    );
}

#[test]
fn a_bare_repository_with_worktrees_works() {
    let s = Sandbox::new();
    s.git("", &["clone", "-q", "--bare", "repo", "bare.git"]);
    for name in ["one", "two"] {
        let path = format!("../{name}");
        s.git(
            "bare.git",
            &["worktree", "add", "-q", "-b", name, &path, "main"],
        );
        s.write(&format!("{name}/a.txt"), name);
    }
    for folder in ["bare.git", "one"] {
        let found = s.json_in(folder, &["overlaps"]);
        assert_eq!(overlaps(&found), ["a.txt: one [unstaged], two [unstaged]"]);
        assert_eq!(found["worktree_count"], 2);
    }
    // There is no current worktree in there.
    let ran = s.run_in("bare.git", &["overlaps", "--current", "--fail-on-overlap"]);
    assert_eq!((ran.code, ran.out.as_str()), (2, ""));
}

#[test]
fn a_file_that_cannot_be_read_counts_as_different_and_spoils_no_other() {
    let s = Sandbox::new();
    for name in ["one", "two", "three"] {
        s.worktree(name);
        s.write(&format!("{name}/a.txt"), "same");
    }
    s.write("one/b.txt", "1");
    let secret = s.write("two/b.txt", "2");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    let found = s.json(&["overlaps"]);
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(overlaps(&found), ["b.txt: one [unstaged], two [unstaged]"]);
    assert_eq!(found["identical_count"], 1);
}
