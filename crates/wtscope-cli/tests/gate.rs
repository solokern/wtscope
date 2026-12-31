//! `--fail-on-overlap` must never say "no overlap" when it does not know.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;
use common::{Sandbox, overlaps};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

/// Runs the gate and checks that its answer is "cannot tell", in both forms.
fn assert_unsure(s: &Sandbox, args: &[&str], why: &str) {
    let gate = [&["overlaps", "--fail-on-overlap"], args].concat();
    let ran = s.run(&[&gate[..], &["--json"]].concat());
    let found = ran.json();
    assert_eq!(
        (ran.code, &found["complete"]),
        (2, &false.into()),
        "{found}"
    );
    assert!(found["problems"].to_string().contains(why), "{found}");
    let text = s.run(&gate);
    assert_eq!(text.code, 2);
    let first = text.out.lines().next().unwrap();
    assert!(first.ends_with(", INCOMPLETE"), "{first}");
    assert!(
        text.out.contains("\nINCOMPLETE ") && text.out.contains(why),
        "{}",
        text.out
    );
    // Without the gate it is an answer like any other, but one that says so.
    assert_eq!(s.run(&[&["overlaps"], args].concat()).code, 0);
}

#[test]
fn a_broken_worktree() {
    let s = Sandbox::new();
    s.worktree("broken");
    s.write("broken/.git", "gitdir: /does/not/exist");
    assert_unsure(&s, &[], "broken");
}

#[test]
fn a_broken_index() {
    let s = Sandbox::new();
    s.worktree("broken");
    s.write("repo/.git/worktrees/broken/index", "not an index");
    assert_unsure(&s, &[], "index");
}

#[test]
fn no_base() {
    let s = Sandbox::new();
    s.git("repo", &["branch", "-m", "unusual"]);
    assert_unsure(&s, &[], "no base branch found");
    // Naming one settles it.
    let ran = s.run(&["overlaps", "--fail-on-overlap", "--base", "unusual"]);
    assert_eq!(ran.code, 0);
}

#[test]
fn no_common_history() {
    let s = Sandbox::new();
    s.git("repo", &["worktree", "add", "-q", "--detach", "../island"]);
    s.git("island", &["checkout", "-q", "--orphan", "island"]);
    s.commit("island", "from nowhere");
    assert_unsure(&s, &[], "no commit in common");
}

#[test]
fn a_shallow_clone_that_lost_the_merge_base() {
    let s = Sandbox::new();
    s.git("repo", &["switch", "-qc", "topic"]);
    s.write("repo/a.txt", "topic");
    s.commit("repo", "topic");
    s.git("repo", &["switch", "-q", "main"]);
    s.write("repo/b.txt", "main");
    s.commit("repo", "main");
    let url = format!("file://{}", s.repo().display());
    s.git(
        "",
        &[
            "clone",
            "-q",
            "--depth=1",
            "--no-single-branch",
            &url,
            "shallow",
        ],
    );
    s.git("shallow", &["worktree", "add", "-q", "../topic", "topic"]);
    let ran = s.run_in("shallow", &["overlaps", "--fail-on-overlap", "--json"]);
    assert_eq!(ran.code, 2, "{}", ran.out);
    assert!(ran.out.contains("shallow clone"), "{}", ran.out);
}

#[test]
fn a_missing_commit() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.worktree_with("two", "b.txt", "2");
    let head = s.git("one", &["rev-parse", "HEAD"]);
    let (folder, file) = head.trim().split_at(2);
    fs::remove_file(s.repo().join(".git/objects").join(folder).join(file)).unwrap();
    assert_unsure(&s, &[], "one");
    // The other one is still compared.
    s.worktree("three");
    s.write("three/b.txt", "3");
    let ran = s.run(&["overlaps", "--fail-on-overlap", "--json"]);
    let want = ["b.txt: three [unstaged], two [committed]"];
    assert_eq!(overlaps(&ran.json()), want);
    // An overlap that was found is certain, whatever else is broken.
    assert_eq!(ran.code, 1);
}

#[test]
fn a_folder_without_permission() {
    let s = Sandbox::new();
    let path = s.worktree("secret");
    let set = |mode| fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    set(0o000);
    // Root can read it anyway.
    let is_root = fs::read_dir(&path).is_ok();
    let ran = s.run(&["overlaps", "--fail-on-overlap"]);
    set(0o755);
    assert_eq!(ran.code, if is_root { 0 } else { 2 }, "{}", ran.out);
}

/// A stand-in for Git that behaves until it is asked for one command.
fn fake_git(s: &Sandbox, command: &str, instead: &str) -> String {
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|folder| folder.join("git"))
        .find(|git| git.exists())
        .unwrap();
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *\" {command} \"*) {instead};; esac\nexec '{}' \"$@\"\n",
        real.display()
    );
    let file = s.write("bin/git", &script);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    let folder = Path::new(&file).parent().unwrap().display().to_string();
    format!("{folder}:{}", std::env::var("PATH").unwrap())
}

#[test]
fn a_git_that_hangs_floods_or_talks_nonsense() {
    let s = Sandbox::new();
    s.worktree("other");
    s.write("home/wtscope/config.toml", "timeout = 1");
    for (command, instead, why) in [
        ("status", "exec sleep 60", "stopped after 1 s"),
        ("status", "exec yes", "more than 16777216 bytes"),
        ("status", "echo surprise; exit 0", "unexpected output"),
        ("status", "echo 'fatal: no luck' >&2; exit 128", "no luck"),
        ("status", "kill -9 $$", "ended by a signal"),
    ] {
        let path = fake_git(&s, command, instead);
        let start = std::time::Instant::now();
        let output = s
            .wtscope("repo")
            .args(["overlaps", "--fail-on-overlap", "--json"])
            .env("PATH", path)
            .env("XDG_CONFIG_HOME", s.path("home"))
            .output()
            .unwrap();
        let ran = common::Ran::new(output);
        assert_eq!(ran.code, 2, "{instead}: {}", ran.out);
        assert!(ran.out.contains(why), "{instead}: {}", ran.out);
        assert!(start.elapsed().as_secs() < 20, "{instead}");
    }
}

#[test]
fn a_git_that_leaves_out_an_answer() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.worktree_with("two", "a.txt", "2");
    for (command, instead) in [
        ("diff-tree", "exit 0"),
        ("rev-list", "echo nonsense; exit 0"),
        ("worktree list", "echo nonsense; exit 0"),
    ] {
        let mut wtscope = s.wtscope("repo");
        wtscope.args(["overlaps", "--fail-on-overlap"]);
        let output = wtscope.env("PATH", fake_git(&s, command, instead)).output();
        assert_eq!(output.unwrap().status.code(), Some(2), "{command}");
    }
}

#[test]
fn an_old_git_that_cannot_list_every_path() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.worktree_with("two", "a.txt", "2");
    // What Git before 2.36 says.
    let old =
        "case \" $* \" in *\" -z \"*) echo \"error: unknown switch \\`z'\" >&2; exit 129;; esac";
    let run = |s: &Sandbox| {
        let mut wtscope = s.wtscope("repo");
        wtscope.args(["overlaps", "--fail-on-overlap", "--json"]);
        wtscope.env("PATH", fake_git(s, "worktree list", old));
        common::Ran::new(wtscope.output().unwrap())
    };
    let ran = run(&s);
    assert_eq!(
        (ran.code, overlaps(&ran.json()).len()),
        (1, 1),
        "{}",
        ran.err
    );
    // A worktree that seems to be missing is not one without changes.
    s.git("repo", &["worktree", "move", "../two", "../line\nbreak"]);
    let ran = run(&s);
    assert_eq!(ran.code, 2);
    assert!(ran.err.contains("needs Git 2.36"), "{}", ran.err);
}

#[test]
fn a_missing_folder_is_gone_and_not_a_problem() {
    let s = Sandbox::new();
    let path = s.worktree("gone");
    fs::remove_dir_all(path).unwrap();
    let ran = s.run(&["overlaps", "--fail-on-overlap", "--json"]);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.json()["worktree_count"], 1);
    // A folder that lost its `.git` would be taken for a part of the repository around it.
    s.git("repo", &["worktree", "add", "-q", "-b", "inner", "inner"]);
    fs::remove_file(s.path("repo/inner/.git")).unwrap();
    let inner = &s.json(&["overview"]);
    assert_eq!(common::entry(inner, "repo/inner")["missing"], true);
}

#[test]
fn a_partial_clone_is_not_completed_on_the_way() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1");
    s.write("repo/b.txt", "second");
    s.commit("repo", "second");
    s.git("repo", &["config", "uploadpack.allowFilter", "true"]);
    let url = format!("file://{}", s.repo().display());
    s.git("", &["clone", "-q", "--filter=tree:0", &url, "partial"]);
    s.git("partial", &["worktree", "add", "-q", "../other", "one"]);
    // The files of the commit where both branches began were never downloaded.
    let objects = |s: &Sandbox| s.git("partial", &["count-objects", "--verbose"]);
    let before = objects(&s);
    let ran = s.run_in("partial", &["overlaps", "--fail-on-overlap", "--json"]);
    assert_eq!((ran.code, &ran.json()["complete"]), (2, &false.into()));
    assert_eq!(objects(&s), before);
}
