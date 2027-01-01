//! With paths, Git only looks at those. The answer has to be the same as if it looked at everything.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;
use common::{Sandbox, overlaps};
use serde_json::Value;
use std::{fs, os::unix::fs::symlink, path::Path};
use wtscope_core::{Query, Repo, Scope};

/// Which of `git status` and `git diff-tree` got which paths.
fn traced(s: &Sandbox, args: &[&str]) -> Vec<String> {
    let commands = s.commands(args).into_iter();
    let looks = commands.filter(|line| line.contains(" status ") || line.contains(" diff-tree "));
    let paths = looks.map(|line| line.rsplit_once(" --").unwrap().1.trim().to_owned());
    paths.collect()
}

/// What `overlaps <path>` has to say, taken from an answer about the whole worktree.
fn expected(all: &[String], path: &str) -> Vec<String> {
    let is_in = |line: &&String| {
        let file = line.rsplit_once(": ").unwrap().0;
        let rest = file.strip_prefix(path);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    all.iter().filter(is_in).cloned().collect()
}

/// The answer about these paths, whatever they look like.
fn ask(s: &Sandbox, paths: &[&str]) -> Value {
    let ran = s.run(&[&["overlaps", "--json", "--"], paths].concat());
    assert_eq!(ran.code, 0, "{paths:?}: {}", ran.err);
    ran.json()
}

/// Asks for each path alone, and for all of them together.
fn assert_same(s: &Sandbox, paths: &[&str]) {
    // `.` is the whole worktree, and for that one Git gets no path.
    assert!(traced(s, &["overlaps", "."]).iter().all(String::is_empty));
    let all = s.json(&["overlaps", "."]);
    let all = overlaps(&all);
    for path in paths {
        let found = ask(s, &[path]);
        assert_eq!(found["complete"], true, "{path:?}");
        assert_eq!(overlaps(&found), expected(&all, path), "{path:?}");
        let given = traced(s, &["overlaps", "--", path]);
        assert!(given.len() > 1, "{given:?}");
        assert!(given.iter().all(|given| !given.is_empty()), "{path:?}");
    }
    let found = ask(s, paths);
    let is_wanted = |line: &&String| {
        let mut paths = paths.iter();
        paths.any(|path| expected(std::slice::from_ref(line), path).len() == 1)
    };
    let want: Vec<String> = all.iter().filter(is_wanted).cloned().collect();
    assert_eq!(overlaps(&found), want);
}

#[test]
fn files_and_folders_give_the_same_answer_as_the_whole_worktree() {
    let s = Sandbox::new();
    for file in ["src/deep/d.txt", "srcs/e.txt", "src.txt", "gone/f.txt"] {
        s.write(&format!("repo/{file}"), "one\n");
    }
    s.commit("repo", "more");
    s.worktree_with("one", "src/deep/d.txt", "1");
    s.write("one/src/c.txt", "staged");
    s.git("one", &["add", "src/c.txt"]);
    s.write("one/srcs/e.txt", "edited");
    s.write("one/src/new/file.txt", "untracked");
    fs::remove_file(s.path("one/gone/f.txt")).unwrap();
    s.worktree("two");
    // A file in the place of a folder, and a folder in the place of a file.
    fs::remove_dir_all(s.path("two/gone")).unwrap();
    s.write("two/gone", "a file");
    fs::remove_file(s.path("two/src.txt")).unwrap();
    s.write("two/src.txt/inside.txt", "a folder");
    s.write("two/src/new/file.txt", "another");
    s.write("two/src/deep/d.txt", "2");
    symlink("src", s.path("two/link")).unwrap();
    s.git("two", &["mv", "a.txt", "src/moved.txt"]);
    assert_same(
        &s,
        &[
            "src",
            "src/deep",
            "src/c.txt",
            "src/new",
            "src/new/file.txt",
            "src.txt",
            "srcs",
            "src.txt/inside.txt",
            "gone",
            "gone/f.txt",
            "link",
            "link/c.txt",
            "a.txt",
            "b.txt",
            "src/moved.txt",
            "nothing/here",
            ".git",
            ".git/config",
        ],
    );
    // A slash at the end and a detour are the same folder.
    for path in ["src/", "./src", "srcs/../src/", "src/deep/.."] {
        let found = s.json(&["overlaps", path]);
        assert_eq!(
            overlaps(&found),
            overlaps(&s.json(&["overlaps", "src"])),
            "{path}"
        );
    }
}

/// Git gives a meaning to such paths, and a meaning can only find too much or too little.
#[test]
fn a_path_that_looks_like_a_pattern_or_an_option_is_only_a_path() {
    let s = Sandbox::new();
    let names = [
        "*.txt",
        "?.txt",
        "[ab].txt",
        ":(icase)A.TXT",
        ":(glob)**",
        ":(top)a.txt",
        ":(exclude)a.txt",
        ":!a.txt",
        ":^a.txt",
        ":/a.txt",
        "-x",
        "--",
        "--output=x",
        "--help",
        "a b",
        "\\a.txt",
        "!a.txt",
        "#a.txt",
        "line\nbreak",
        "\"quoted\"",
    ];
    for name in names {
        s.write(&format!("repo/{name}"), "one\n");
        s.write(&format!("repo/in/{name}"), "one\n");
    }
    s.commit("repo", "strange names");
    s.worktree("one");
    let everything = names
        .iter()
        .flat_map(|name| [(*name).to_owned(), format!("in/{name}")]);
    for name in everything.chain(["a.txt".to_owned(), "b.txt".to_owned()]) {
        s.write(&format!("one/{name}"), "changed\n");
    }
    assert_eq!(
        s.json(&["overlaps", "."])["overlap_count"],
        2 * names.len() + 2
    );
    for name in names {
        for path in [name.to_owned(), format!("in/{name}")] {
            let found = ask(&s, &[&path]);
            assert_eq!(found["overlap_count"], 1, "{path:?}: {found}");
            let file = found["overlaps"][0]["file"].as_str().unwrap().to_owned();
            assert_eq!(file, path.replace('\n', "\u{fffd}"));
        }
    }
    // The same where no such file exists: nothing, and not everything.
    for path in [
        "*",
        "**",
        ":(glob)**/*.txt",
        ":(icase)B.TXT",
        ":/b.txt",
        ":!x",
        ":(attr:x)",
        "--all",
    ] {
        let found = ask(&s, &[path]);
        assert_eq!(
            (&found["overlap_count"], &found["complete"]),
            (&0.into(), &true.into()),
            "{path}"
        );
    }
    assert!(!s.path("repo/x").exists());
}

/// macOS hands out names with accents in one of two forms, and Git rewrites its arguments to the
/// other one. Whoever asks for a file under the name that it has must get it.
#[test]
fn names_with_accents_are_found_in_both_forms() {
    for name in ["cafe\u{301}.txt", "caf\u{e9}.txt"] {
        let s = Sandbox::new();
        s.git("repo", &["config", "core.precomposeUnicode", "false"]);
        s.write(&format!("repo/{name}"), "one\n");
        s.commit("repo", "accent");
        s.worktree("one");
        s.write(&format!("one/{name}"), "1");
        s.git("repo", &["config", "core.precomposeUnicode", "true"]);
        // Git may list the second form as a new file besides. That is its own affair.
        let want = expected(&overlaps(&ask(&s, &["."])), name);
        assert_eq!(want.len(), 1, "{name:?}");
        assert_eq!(overlaps(&ask(&s, &[name])), want, "{name:?}");
    }
}

/// The shell cannot pass such a path, but who uses the library can. No file has that name, and that
/// is an answer and not a failure.
#[test]
fn a_path_with_a_zero_byte_is_one_that_nobody_has_changed() {
    let s = Sandbox::new();
    for name in ["one", "two"] {
        s.worktree_with(name, "a.txt", name);
        s.write(&format!("{name}/b.txt"), name);
    }
    let repo = Repo::discover(&Query::new(s.path("one"))).unwrap();
    let count = |paths: &[&str]| {
        let paths = paths.iter().map(Into::into).collect();
        let found = repo.overlaps(&Scope::Paths(paths)).unwrap();
        assert!(found.is_complete(), "{:?}", found.problems);
        found.files.len()
    };
    assert_eq!(count(&["a\0b"]), 0);
    assert_eq!(count(&["a.txt\0", "b.txt"]), 1);
    assert_eq!(count(&["a.txt", "b.txt"]), 2);
}

#[test]
fn what_cannot_be_inspected_is_not_hidden_by_a_path() {
    let s = Sandbox::new();
    s.worktree("one");
    s.worktree("two");
    s.write("two/a.txt", "2");
    s.write("repo/.git/worktrees/one/index", "not an index");
    let gate = s.run(&["overlaps", "b.txt", "--fail-on-overlap", "--json"]);
    assert_eq!((gate.code, &gate.json()["complete"]), (2, &false.into()));
    let gate = s.run(&["overlaps", "a.txt", "--fail-on-overlap"]);
    assert_eq!(gate.code, 1);
}

#[test]
fn a_submodule_counts_if_the_path_leads_to_it() {
    let s = Sandbox::new();
    s.git("", &["clone", "-q", "repo", "library"]);
    s.git(
        "repo",
        &["submodule", "--quiet", "add", "../library", "lib/sub"],
    );
    s.commit("repo", "submodule");
    s.worktree("one");
    s.git("one", &["submodule", "--quiet", "update", "--init"]);
    s.write("one/lib/sub/a.txt", "changed");
    let count = |path: &str| {
        let found = s.json(&["overlaps", path]);
        assert_eq!(found["complete"], true, "{path}");
        found["overlap_count"].as_u64().unwrap()
    };
    assert_eq!(
        ["lib", "lib/sub", ".", "a.txt", "li"].map(count),
        [1, 1, 1, 0, 0]
    );
    // Another one that is broken only matters to those who ask for it.
    let modules = s.path("repo/.git/worktrees/one/modules/lib/sub/index");
    assert!(Path::new(&modules).exists());
    fs::write(modules, "not an index").unwrap();
    for (path, want) in [
        ("lib", 2),
        ("lib/sub", 2),
        ("lib/sub/a.txt", 2),
        ("b.txt", 0),
    ] {
        assert_eq!(
            s.run(&["overlaps", "--fail-on-overlap", path]).code,
            want,
            "{path}"
        );
    }
}

#[test]
fn worktrees_at_the_base_need_no_history() {
    let s = Sandbox::new();
    s.worktree("one");
    s.write("one/a.txt", "1");
    let found = s.json(&["overlaps", "a.txt"]);
    assert_eq!(overlaps(&found), ["a.txt: one [unstaged]"]);
    // One look at each worktree, and not a single `diff-tree`.
    assert_eq!(traced(&s, &["overlaps", "a.txt"]), ["a.txt", "a.txt"]);
    assert_eq!(s.json(&["overview"])["worktrees"][1]["ahead"], 0);
}
