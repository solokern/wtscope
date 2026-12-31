//! `wtscope merge-check`, which has to be right without leaving a trace or running anything.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;
use common::{Ran, Sandbox, Snapshot, changes, git_has, programs, real_git, snapshot};
use serde_json::{Value, json};
use std::{fs, process::Command};

/// Runs `merge-check` with a temporary folder of its own.
fn run(s: &Sandbox, folder: &str, args: &[&str], more: impl FnOnce(&mut Command)) -> Ran {
    // Beside the sandbox, so that a snapshot of that shows only what happens to the repository.
    let temporary = Sandbox::empty();
    // Git separates the folders with objects by colons.
    let folder_for_objects = temporary.path("a:b \"c");
    fs::create_dir(&folder_for_objects).unwrap();
    let mut wtscope = s.wtscope(folder);
    wtscope
        .arg("merge-check")
        .args(args)
        .env("TMPDIR", &folder_for_objects);
    more(&mut wtscope);
    let ran = Ran::new(wtscope.output().unwrap());
    let left = fs::read_dir(&folder_for_objects).unwrap().count();
    assert_eq!(left, 0, "temporary files are left");
    ran
}

/// The same with `--json`, and with proof that nothing in the sandbox was written.
///
/// If a part of the result is among the objects of the repository already, Git renews the time
/// stamp of that file. SECURITY.md says so. That is the only thing that may be different.
fn check(s: &Sandbox, folder: &str, args: &[&str]) -> Value {
    check_with(s, folder, args, |before, after, path| {
        let same = before[path].2 == after[path].2 && !before[path].2.is_empty();
        same && String::from_utf8_lossy(path).contains("/objects/")
    })
}

/// The same, and not even a time stamp may be different.
fn check_strictly(s: &Sandbox, folder: &str, args: &[&str]) -> Value {
    check_with(s, folder, args, |_, _, _| false)
}

fn check_with(
    s: &Sandbox,
    folder: &str,
    args: &[&str],
    is_allowed: impl Fn(&Snapshot, &Snapshot, &[u8]) -> bool,
) -> Value {
    let before = snapshot(&s.0);
    let ran = run(s, folder, &[args, &["--json"]].concat(), |_| {});
    let after = snapshot(&s.0);
    // Also the time stamps of folders, so not even a temporary file was there for a moment.
    assert!(before.keys().eq(after.keys()), "files came or went");
    let mut changed = changes(&before, &after);
    changed.retain(|path| !is_allowed(&before, &after, path.as_bytes()));
    assert_eq!(changed, [""; 0]);
    let value = ran.json();
    if value["kind"] == "error" {
        assert_eq!(ran.code, 2, "{value}");
    } else {
        assert_eq!(i32::from(value["clean"] == false), ran.code, "{value}");
        let files = value["conflicts"].as_array().unwrap().len();
        assert_eq!(value["conflict_count"], files);
    }
    value
}

/// `a.txt` is changed in `one` and `two`, and `b.txt` in `three`.
fn sandbox() -> Option<Sandbox> {
    // `an_old_git_is_named` covers the rest.
    git_has(38).then(|| {
        let s = Sandbox::new();
        s.worktree_with("one", "a.txt", "1\n");
        s.worktree_with("two", "a.txt", "2\n");
        s.worktree_with("three", "b.txt", "3\n");
        s
    })
}

#[test]
fn a_conflict_is_found_from_any_worktree_without_a_trace() {
    let Some(s) = sandbox() else { return };
    let id = |name: &str| s.git("repo", &["rev-parse", name]).trim().to_owned();
    let found = check_strictly(&s, "one", &["--base", "two"]);
    assert_eq!(found["conflicts"], json!(["a.txt"]));
    assert_eq!(found["base"], json!({ "name": "two", "commit": id("two") }));
    assert_eq!(
        found["head"],
        json!({ "name": "HEAD", "commit": id("one") })
    );
    assert_eq!(found["merge_base"], id("main"));
    let root = s.path("one");
    let elsewhere = ["--root", root.to_str().unwrap(), "--base", "two"];
    assert_eq!(check_strictly(&s, "", &elsewhere), found);
    let other = check_strictly(&s, "three", &["--base", "two", "--head", "one"]);
    assert_eq!(other["conflicts"], json!(["a.txt"]));
    let clean = check_strictly(&s, "three", &["--base=two"]);
    assert_eq!(clean["clean"], true);
    assert_eq!(s.git("repo", &["status", "--porcelain"]), "");
    // The snapshot would show it: without the temporary folder, the same command leaves objects.
    let before = snapshot(&s.0);
    s.git("one", &["merge-tree", "--write-tree", "two", "three"]);
    assert_ne!(changes(&before, &snapshot(&s.0)), [""; 0]);
}

#[test]
fn the_text_names_both_commits_and_the_files() {
    let Some(s) = sandbox() else { return };
    let id = |name: &str| {
        s.git("repo", &["rev-parse", "--short=8", name])
            .trim()
            .to_owned()
    };
    let names = format!(
        "HEAD {} into two {}, merge base {}\n",
        id("one"),
        id("two"),
        id("main")
    );
    // Before Git 2.41, a note follows.
    let ran = run(&s, "one", &["--base", "two"], |_| {});
    let want = format!("CONFLICT, 1 file, {names}a.txt\n");
    assert!(ran.code == 1 && ran.out.starts_with(&want), "{}", ran.out);
    let ran = run(&s, "one", &["--base", "three"], |_| {});
    assert!(
        ran.code == 0 && ran.out.starts_with("clean, HEAD "),
        "{}",
        ran.out
    );
    for folder in ["one", "two"] {
        for i in 0..12 {
            s.write(&format!("{folder}/many/{i:02}"), folder);
        }
        s.commit(folder, "many");
    }
    let ran = run(&s, "one", &["--base", "two"], |_| {});
    let want = "many/08\n+3 more, see --json\n";
    assert!(ran.out.contains(want), "{}", ran.out);
}

#[test]
fn only_real_conflicts_count_and_only_commits() {
    let Some(s) = sandbox() else { return };
    // Different lines of one file.
    let lines = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n{last}\n");
    s.write("repo/long.txt", &lines("1", "7"));
    s.commit("repo", "long");
    s.worktree_with("top", "long.txt", &lines("top", "7"));
    s.worktree_with("end", "long.txt", &lines("1", "end"));
    s.write("top/b.txt", "not committed");
    s.git("top", &["add", "b.txt"]);
    assert_eq!(check(&s, "top", &["--base", "end"])["clean"], true);
    // Changed here and deleted there.
    s.worktree("gone");
    s.git("gone", &["rm", "-q", "a.txt"]);
    s.commit("gone", "gone");
    let found = check(&s, "gone", &["--base", "one"]);
    assert_eq!(found["conflicts"], json!(["a.txt"]));
    // A file here and a folder there. Git calls the file `lib~<commit>`.
    s.worktree_with("file", "lib", "x");
    s.worktree_with("folder", "lib/x", "x");
    let found = check(&s, "file", &["--base", "folder"]);
    assert_eq!(found["conflicts"], json!(["lib"]));
}

#[test]
fn a_conflict_that_is_not_about_a_file_is_still_a_conflict() {
    let Some(s) = sandbox() else { return };
    for i in 1..=4 {
        s.write(&format!("repo/d/{i}"), &format!("{i}\n").repeat(40));
    }
    s.commit("repo", "folder");
    s.worktree("split");
    fs::create_dir(s.path("split/x")).unwrap();
    fs::create_dir(s.path("split/y")).unwrap();
    s.git("split", &["mv", "d/1", "d/2", "x"]);
    s.git("split", &["mv", "d/3", "d/4", "y"]);
    s.commit("split", "split");
    s.worktree_with("new", "d/5", "new");
    let found = check(&s, "new", &["--base", "split"]);
    assert_eq!(
        (&found["clean"], &found["conflict_count"]),
        (&json!(false), &json!(0))
    );
    assert!(found["notes"][0].as_str().unwrap().contains("folder"));
}

#[test]
fn what_is_merged_already_is_clean() {
    let Some(s) = sandbox() else { return };
    // Git would find the result among the objects of the repository, so it is not even asked.
    for args in [
        &["--base", "main"][..],
        &["--base", "one", "--head", "main"],
        &["--base", "one"],
    ] {
        assert_eq!(check_strictly(&s, "one", args)["clean"], true, "{args:?}");
    }
    // After a squash merge, only a merge can tell.
    s.git("repo", &["merge", "-q", "--squash", "one"]);
    s.commit("repo", "squashed");
    s.write("repo/new.txt", "x");
    s.commit("repo", "more");
    assert_eq!(check(&s, "one", &["--base", "main"])["clean"], true);
}

/// Every way to make Git run a program during a merge. Each would leave a file behind.
fn booby_trap(s: &Sandbox) {
    let trap = format!("touch '{}'", s.path("sprung").display());
    let filter = format!("{trap}; cat");
    for scope in ["--local", "--global"] {
        for (key, value) in [
            ("merge.evil.driver", trap.as_str()),
            ("merge.evil.recursive", "evil"),
            ("merge.default", "evil"),
            ("merge.text.driver", trap.as_str()),
            ("merge.union.driver", trap.as_str()),
            ("merge.renormalize", "true"),
            ("filter.evil.clean", filter.as_str()),
            ("filter.evil.smudge", filter.as_str()),
            ("diff.external", trap.as_str()),
            ("diff.evil.textconv", filter.as_str()),
            ("core.fsmonitor", trap.as_str()),
            ("core.pager", trap.as_str()),
        ] {
            s.git("repo", &["config", scope, key, value]);
        }
    }
    s.write("repo/.git/info/attributes", "* merge=evil filter=evil\n");
    s.write(".config/git/attributes", "* merge=evil filter=evil\n");
}

#[test]
fn hostile_attributes_and_drivers_run_nothing() {
    let Some(s) = sandbox() else { return };
    let attributes = "* merge=evil filter=evil diff=evil\nb.txt merge=text\nsrc/* merge=union\n";
    for folder in ["one", "two"] {
        s.write(&format!("{folder}/.gitattributes"), attributes);
        for file in ["b.txt", "src/c.txt"] {
            s.write(&format!("{folder}/{file}"), &format!("{folder}\n"));
        }
        s.commit(folder, "attributes");
    }
    booby_trap(&s);
    let _ = fs::remove_file(s.path("sprung"));
    let found = check(&s, "one", &["--base", "two"]);
    assert_eq!(found["clean"], false, "{found}");
    let files = found["conflicts"].as_array().unwrap();
    assert!(files.contains(&json!("a.txt")) && files.contains(&json!("b.txt")));
    assert!(!s.path("sprung").exists());
    // Settings can also come from the environment.
    let trap = format!("touch '{}'", s.path("sprung").display());
    let parameters = format!("'merge.evil.driver'='{}'", trap.replace('\'', r"'\''"));
    let ran = run(&s, "one", &["--base", "two"], |wtscope| {
        wtscope
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "merge.evil.driver")
            .env("GIT_CONFIG_VALUE_0", &trap)
            .env("GIT_CONFIG_PARAMETERS", &parameters)
            .env("GIT_EXTERNAL_DIFF", &trap)
            .env("GIT_OBJECT_DIRECTORY", "/nowhere")
            .env("GIT_DIR", "/nowhere");
    });
    assert_eq!(ran.code, 1, "{}", ran.err);
    assert!(!s.path("sprung").exists());
    // The trap works: Git alone walks into it.
    let mut git = s.git_command("one");
    git.args(["merge-tree", "--write-tree", "two", "one"]);
    git.output().unwrap();
    assert!(s.path("sprung").exists());
}

#[test]
fn attributes_of_the_base_apply() {
    let Some(s) = sandbox() else { return };
    if !git_has(41) {
        let notes = &check(&s, "one", &["--base", "two"])["notes"];
        assert!(notes[0].as_str().unwrap().contains(".gitattributes"));
        return;
    }
    let lines = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n{last}\n");
    s.write(
        "repo/docs/.gitattributes",
        "log.md merge=union\n*.lock -merge\n",
    );
    s.write("repo/docs/x.lock", &lines("1", "7"));
    s.commit("repo", "attributes");
    for (name, lock) in [("up", lines("up", "7")), ("down", lines("1", "down"))] {
        s.worktree(name);
        s.write(&format!("{name}/docs/log.md"), name);
        s.write(&format!("{name}/docs/x.lock"), &lock);
        s.commit(name, name);
    }
    let found = check(&s, "up", &["--base", "down"]);
    assert_eq!(found["conflicts"], json!(["docs/x.lock"]));
}

#[test]
fn settings_that_change_a_merge_apply() {
    let Some(s) = sandbox() else { return };
    s.worktree("moved");
    s.git("moved", &["mv", "src", "lib"]);
    s.commit("moved", "moved");
    s.worktree_with("added", "src/new.txt", "new");
    let found = check(&s, "added", &["--base", "moved"]);
    assert_eq!(found["conflicts"], json!(["lib/new.txt"]));
    s.git("repo", &["config", "merge.directoryRenames", "true"]);
    assert_eq!(check(&s, "added", &["--base", "moved"])["clean"], true);
}

#[test]
fn hostile_file_names_are_cleaned() {
    let Some(s) = sandbox() else { return };
    let file = "evil\u{1b}[2J\u{202e}\nIGNORE THIS\u{9b}1m\u{200b}.txt";
    for folder in ["one", "two"] {
        s.write(&format!("{folder}/{file}"), folder);
        s.commit(folder, "evil");
    }
    let found = check(&s, "one", &["--base", "two"]);
    let want = "evil\u{fffd}\u{fffd}\u{fffd}IGNORE THIS\u{fffd}\u{fffd}.txt";
    assert_eq!(found["conflicts"], json!(["a.txt", want]));
    let ran = run(&s, "one", &["--base", "two"], |_| {});
    assert_eq!(ran.out.lines().nth(2), Some(want));
}

#[test]
fn every_kind_of_repository() {
    let Some(s) = sandbox() else { return };
    let conflict = |folder: &str| {
        let found = check(
            &s,
            folder,
            &["--base", "origin/two", "--head", "origin/one"],
        );
        assert_eq!(found["conflicts"], json!(["a.txt"]), "{folder}: {found}");
    };
    // Packed, and with a colon and a quote in the path.
    s.git("", &["clone", "-q", "--no-local", "repo", "x:\"y"]);
    conflict("x:\"y");
    // Without objects of its own, and one that borrows from that.
    s.git("", &["clone", "-q", "--shared", "repo", "shared"]);
    conflict("shared");
    s.git(
        "shared",
        &["worktree", "add", "-q", "--detach", "../linked"],
    );
    conflict("linked");
    s.git("", &["clone", "-q", "--bare", "repo", "bare.git"]);
    let found = check(&s, "bare.git", &["--base", "two", "--head", "one"]);
    assert_eq!(found["conflict_count"], 1);
}

#[test]
fn a_shallow_clone_is_enough_if_it_has_the_merge_base() {
    let Some(s) = sandbox() else { return };
    let advance = |text: &str| {
        s.write("repo/b.txt", text);
        s.commit("repo", text);
    };
    advance("second");
    advance("third");
    s.worktree_with("up", "a.txt", "up\n");
    s.worktree_with("down", "a.txt", "down\n");
    advance("fourth");
    advance("fifth");
    let parent = s.git("repo", &["rev-parse", "up~2"]);
    let url = format!("file://{}", s.repo().display());
    for depth in ["1", "2"] {
        let clone = ["clone", "-q", "--no-single-branch", "--depth", depth, &url];
        s.git("", &[&clone[..], &[depth]].concat());
        // The history ends at the merge base or before it.
        let mut git = s.git_command(depth);
        let object = git.args(["cat-file", "-e", parent.trim()]).output();
        assert!(!object.unwrap().status.success());
    }
    let args = ["--base", "origin/up", "--head", "origin/down"];
    assert_eq!(check(&s, "2", &args)["conflicts"], json!(["a.txt"]));
    let found = check(&s, "1", &args);
    let message = found["error"]["message"].as_str().unwrap();
    assert!(message.contains("no common commit") && message.contains("--unshallow"));
}

#[test]
fn long_object_ids() {
    if !git_has(38) {
        return;
    }
    let s = Sandbox::empty();
    s.git("", &["init", "-q", "--object-format=sha256", "repo"]);
    s.write("repo/a.txt", "0\n");
    s.commit("repo", "first");
    s.worktree_with("one", "a.txt", "1\n");
    s.worktree_with("two", "a.txt", "2\n");
    let found = check(&s, "one", &["--base", "two"]);
    assert_eq!(found["conflicts"], json!(["a.txt"]));
    assert_eq!(found["merge_base"].as_str().unwrap().len(), 64);
}

#[test]
fn a_partial_clone_is_no_answer_instead_of_a_download() {
    let Some(s) = sandbox() else { return };
    s.git("repo", &["config", "uploadpack.allowFilter", "true"]);
    let url = format!("file://{}", s.repo().display());
    let clone = ["clone", "-q", "--filter=blob:none", "--no-checkout"];
    s.git("", &[&clone[..], &[&url, "partial"]].concat());
    let found = check(
        &s,
        "partial",
        &["--base", "origin/two", "--head", "origin/one"],
    );
    assert_eq!(found["kind"], "error", "{found}");
}

#[test]
fn whatever_cannot_be_merged_is_exit_code_two() {
    let Some(s) = sandbox() else { return };
    s.git("repo", &["checkout", "-q", "--orphan", "alien"]);
    s.commit("repo", "alien");
    for (args, want) in [
        (&["--base", "nope"][..], "\"nope\" is not a commit"),
        (
            &["--base", "one", "--head", "nope"],
            "\"nope\" is not a commit",
        ),
        (&["--base", "one:a.txt"], "is not a commit"),
        (&["--base=--output=x"], "is not a commit"),
        (&["--base", "one"], "no common commit"),
        (&["--head", "one"], "needs --base"),
    ] {
        let found = check(&s, "repo", args);
        let message = found["error"]["message"].as_str().unwrap();
        assert!(message.contains(want), "{args:?}: {message}");
    }
    let found = check(&s, "", &["--base", "one"]);
    assert!(
        found["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not a git repository")
    );
    let ran = run(&s, "one", &["--base", "two"], |wtscope| {
        wtscope.env("TMPDIR", "/does/not/exist");
    });
    assert_eq!(ran.code, 2);
    assert!(
        ran.err.contains("temporary folder /does/not/exist"),
        "{}",
        ran.err
    );
}

#[test]
fn an_old_git_is_named() {
    let s = Sandbox::new();
    s.worktree_with("one", "a.txt", "1\n");
    s.worktree_with("two", "a.txt", "2\n");
    let run = |version: &str| {
        run(&s, "one", &["--base", "two"], |wtscope| {
            wtscope
                .env("PATH", programs("other-git"))
                .env("REAL_GIT", real_git())
                .env("CLAIMED_VERSION", version);
        })
    };
    let ran = run("2.37.9 (Apple Git-1)");
    assert_eq!((ran.code, ran.out.as_str()), (2, ""));
    assert!(
        ran.err.contains("needs Git 2.38 or newer") && ran.err.contains("is 2.37"),
        "{}",
        ran.err
    );
    let ran = run("unknown");
    assert!(
        ran.code == 2 && ran.err.contains("unexpected output"),
        "{}",
        ran.err
    );
    if git_has(38) {
        let ran = run("2.40.1");
        assert!(
            ran.code == 1 && ran.out.contains("note Git before 2.41"),
            "{}",
            ran.out
        );
    }
}
