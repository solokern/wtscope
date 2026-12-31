//! Which worktrees can go, and why the others cannot.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;
use common::{Sandbox, entry};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    process::Command,
    time::{Duration, SystemTime},
};

fn merge(s: &Sandbox, branch: &str) {
    s.git("repo", &["merge", "-q", "--no-ff", "--no-edit", branch]);
}

/// A worktree whose branch has a commit that is in `main` by now.
fn merged_worktree(s: &Sandbox, name: &str) {
    s.worktree_with(name, &format!("{name}.txt"), name);
    merge(s, name);
}

fn verdict<'a>(value: &'a Value, folder: &str) -> &'a str {
    let entry = entry(value, folder);
    let safe = entry["safe_to_remove"].as_bool().unwrap();
    assert_eq!(safe, entry["verdict"] == "safe_to_remove", "{entry}");
    assert_eq!(safe, entry["reasons"] == json!([]), "{entry}");
    assert!(safe || entry["commands"] == json!([]), "{entry}");
    entry["verdict"].as_str().unwrap()
}

#[test]
fn each_reason_to_keep_a_worktree() {
    let s = Sandbox::new();
    for name in [
        "safe",
        "dirty",
        "new-file",
        "locked",
        "missing",
        "current",
        "release/1.0",
    ] {
        merged_worktree(&s, name);
    }
    s.write("dirty/a.txt", "edited");
    s.write("new-file/new/file.txt", "new");
    s.git(
        "repo",
        &["worktree", "lock", "../locked", "--reason", "on a stick"],
    );
    fs::remove_dir_all(s.path("missing")).unwrap();
    s.worktree_with("unmerged", "a.txt", "unmerged");
    s.worktree("fresh");
    s.worktree("broken");
    s.write("repo/.git/worktrees/broken/index", "not an index");

    let found = s.json_in("current", &["stale"]);
    for (folder, want) in [
        ("safe", "safe_to_remove"),
        ("dirty", "dirty"),
        ("new-file", "dirty"),
        ("locked", "locked"),
        ("missing", "missing"),
        ("current", "current"),
        ("release/1.0", "protected"),
        ("unmerged", "unmerged"),
        ("fresh", "no_commits_yet"),
        ("broken", "status_failed"),
    ] {
        assert_eq!(verdict(&found, folder), want, "{folder}");
    }
    // The main worktree cannot be removed, so it is not listed.
    assert_eq!(found["worktrees"].as_array().unwrap().len(), 10);
    assert_eq!(
        (&found["safe_count"], &found["complete"]),
        (&json!(1), &json!(false))
    );
    assert_eq!(entry(&found, "unmerged")["ahead"], 1);
}

#[test]
fn all_reasons_are_given_at_once() {
    let s = Sandbox::new();
    s.worktree_with("release/2", "a.txt", "x");
    s.write("release/2/a.txt", "y");
    s.git("repo", &["worktree", "lock", "../release/2"]);
    let found = s.json(&["stale", "--days", "3"]);
    let want = json!(["locked", "dirty", "protected", "unmerged", "recent"]);
    assert_eq!(entry(&found, "release/2")["reasons"], want);
}

#[test]
fn unfinished_operations_are_not_safe_even_when_clean() {
    let s = Sandbox::new();
    s.write("repo/a.txt", "second");
    s.commit("repo", "second");
    s.write("repo/a.txt", "third");
    s.commit("repo", "third");
    for name in ["bisecting", "rebasing", "picking", "merging", "reverting"] {
        s.git(
            "repo",
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                name,
                &format!("../{name}"),
                "main~1",
            ],
        );
    }
    s.git("bisecting", &["bisect", "start", "--no-checkout"]);
    // These stop at a conflict, which is then resolved without a trace.
    let stop = |folder: &str, args: &[&str]| {
        let output = s.git_command(folder).args(args).output().unwrap();
        assert!(!output.status.success(), "{folder} did not stop");
        s.git(folder, &["checkout", "-q", "HEAD", "--", "."]);
    };
    for name in ["rebasing", "picking", "merging"] {
        s.write(&format!("{name}/a.txt"), name);
        s.commit(name, name);
    }
    stop("rebasing", &["rebase", "main"]);
    stop("picking", &["cherry-pick", "main"]);
    stop("merging", &["merge", "main"]);
    s.write("reverting/a.txt", "again");
    s.commit("reverting", "again");
    stop("reverting", &["revert", "--no-edit", "HEAD~1"]);

    let found = s.json(&["stale"]);
    let overview = s.json(&["overview"]);
    for (folder, operation) in [
        ("bisecting", "bisect"),
        ("rebasing", "rebase"),
        ("picking", "cherry-pick"),
        ("merging", "merge"),
        ("reverting", "revert"),
    ] {
        assert_eq!(verdict(&found, folder), "in_progress", "{folder}");
        assert_eq!(entry(&overview, folder)["in_progress"], operation);
    }
    // A rebase detaches HEAD, but the branch still belongs to this worktree.
    let rebasing = entry(&overview, "rebasing");
    assert_eq!(
        (&rebasing["branch"], &rebasing["detached"]),
        (&json!("rebasing"), &json!(true))
    );
}

#[test]
fn squash_merges_are_for_a_human_to_judge() {
    let s = Sandbox::new();
    s.git("", &["clone", "-q", "--bare", "repo", "remote.git"]);
    s.git("repo", &["remote", "add", "origin", "../remote.git"]);
    let push = |name: &str, file: &str| {
        s.worktree_with(name, file, name);
        s.git(name, &["push", "-q", "-u", "origin", name]);
    };
    let squash = |name: &str| {
        s.git("repo", &["merge", "-q", "--squash", name]);
        s.commit("repo", &format!("squash {name}"));
    };
    push("squashed", "a.txt");
    push("closed", "b.txt");
    push("open", "src/c.txt");
    squash("squashed");
    s.worktree_with("local", "local.txt", "local");
    squash("local");
    s.git("remote.git", &["branch", "-D", "squashed", "closed"]);
    s.git("repo", &["fetch", "-q", "--prune", "origin"]);

    let found = s.json(&["stale", "--base", "main"]);
    for (folder, want, gone, landed) in [
        ("squashed", "review_squash_merged", true, true),
        ("closed", "review_squash_merged", true, false),
        ("local", "review_squash_merged", false, true),
        ("open", "unmerged", false, false),
    ] {
        assert_eq!(verdict(&found, folder), want, "{folder}");
        let entry = entry(&found, folder);
        assert_eq!(entry["upstream_gone"], gone, "{folder}");
        assert_eq!(entry["changes_in_base"], landed, "{folder}");
    }
}

#[test]
fn ignored_files_are_counted_because_they_go_too() {
    let s = Sandbox::new();
    s.write("repo/.gitignore", "build/\n.env\n");
    s.commit("repo", "ignore");
    merged_worktree(&s, "done");
    s.write("done/.env", "KEY=1");
    s.write("done/build/a/b", "1");
    s.write("done/build/c", "1");
    let found = s.json(&["stale"]);
    assert_eq!(verdict(&found, "done"), "safe_to_remove");
    let done = entry(&found, "done");
    assert_eq!(done["ignored_count"], 2);
    assert_eq!(done["ignored"], json!([".env", "build/"]));
    let text = s.run(&["stale"]).out;
    assert!(text.contains("2 ignored: .env, build/"), "{text}");
}

#[test]
fn a_worktree_with_another_one_inside_stays() {
    let s = Sandbox::new();
    s.write("repo/.gitignore", ".worktrees/\n");
    s.commit("repo", "ignore");
    merged_worktree(&s, "outer");
    s.git(
        "outer",
        &["worktree", "add", "-q", "-b", "inner", ".worktrees/inner"],
    );
    s.write("outer/.worktrees/inner/a.txt", "work of somebody else");
    // Git would remove both without a word, because the inner one is ignored.
    assert_eq!(verdict(&s.json(&["stale"]), "outer"), "has_nested_worktree");
}

#[test]
fn a_nested_worktree_that_is_not_ignored_makes_the_outer_one_dirty() {
    let s = Sandbox::new();
    merged_worktree(&s, "outer");
    s.git("outer", &["worktree", "add", "-q", "-b", "inner", "inner"]);
    let found = s.json(&["stale"]);
    let want = json!(["dirty", "has_nested_worktree"]);
    assert_eq!(entry(&found, "outer")["reasons"], want);
}

#[test]
fn git_does_not_remove_a_worktree_with_a_submodule() {
    let s = Sandbox::new();
    s.git("", &["clone", "-q", "repo", "library"]);
    s.git(
        "repo",
        &["submodule", "--quiet", "add", "../library", "lib"],
    );
    s.commit("repo", "submodule");
    for name in ["empty", "filled"] {
        merged_worktree(&s, name);
    }
    s.git("filled", &["submodule", "--quiet", "update", "--init"]);
    let found = s.json(&["stale"]);
    assert_eq!(verdict(&found, "filled"), "has_submodules");
    // So it would be wrong to print a command.
    let remove = |name: &str| {
        let mut git = s.git_command("repo");
        git.args(["worktree", "remove", &format!("../{name}")]);
        git.output().unwrap().status.success()
    };
    assert!(!remove("filled"));
    assert_eq!(verdict(&found, "empty"), "safe_to_remove");
    assert!(remove("empty"));
    s.write("filled/lib/new.txt", "new");
    let want = json!(["dirty", "has_submodules"]);
    assert_eq!(entry(&s.json(&["stale"]), "filled")["reasons"], want);
}

#[test]
fn branches_that_nobody_committed_to_may_be_in_use() {
    let s = Sandbox::new();
    s.worktree("fresh");
    s.worktree("updated");
    s.git("repo", &["branch", "-m", "fresh", "renamed"]);
    merged_worktree(&s, "done");
    s.git("updated", &["merge", "-q", "--ff-only", "main"]);
    let found = s.json(&["stale"]);
    assert_eq!(verdict(&found, "fresh"), "no_commits_yet");
    assert_eq!(verdict(&found, "updated"), "no_commits_yet");
    assert_eq!(verdict(&found, "done"), "safe_to_remove");
}

/// The README promises both for a bare repository, where Git does not record that a branch is new.
#[test]
fn a_new_branch_of_a_bare_repository_can_be_kept() {
    let s = Sandbox::new();
    s.git("", &["clone", "-q", "--bare", "repo", "bare.git"]);
    let add = |name: &str| {
        let folder = format!("../{name}");
        let args = ["worktree", "add", "-q", "-b", name, &folder, "main"];
        s.git("bare.git", &args);
    };
    add("fresh");
    let found = s.json_in("bare.git", &["stale", "--days", "1"]);
    assert_eq!(verdict(&found, "fresh"), "recent");
    s.git("bare.git", &["config", "core.logAllRefUpdates", "true"]);
    add("fresher");
    let found = s.json_in("bare.git", &["stale"]);
    assert_eq!(verdict(&found, "fresher"), "no_commits_yet");
}

#[test]
fn a_detached_worktree_is_judged_by_its_commit() {
    let s = Sandbox::new();
    for name in ["merged", "unmerged"] {
        s.git(
            "repo",
            &["worktree", "add", "-q", "--detach", &format!("../{name}")],
        );
    }
    s.write("unmerged/a.txt", "x");
    s.commit("unmerged", "loose");
    let found = s.json(&["stale"]);
    assert_eq!(verdict(&found, "unmerged"), "unmerged");
    assert_eq!(verdict(&found, "merged"), "safe_to_remove");
    let path = s.path("merged");
    let want = json!([["git", "worktree", "remove", "--", path.to_str().unwrap()]]);
    assert_eq!(entry(&found, "merged")["commands"], want);
}

/// Makes it look as if these files of a worktree were written ten days ago.
fn ten_days_ago(s: &Sandbox, worktree: &str, files: &[&str]) {
    let state = s.path("repo/.git/worktrees").join(worktree);
    let long_ago = SystemTime::now() - Duration::from_secs(10 * 24 * 60 * 60 + 60);
    for file in files {
        let file = File::options().append(true).open(state.join(file));
        file.unwrap().set_modified(long_ago).unwrap();
    }
}

#[test]
fn the_age_counts_from_the_last_move_of_head() {
    let s = Sandbox::new();
    merged_worktree(&s, "old");
    merged_worktree(&s, "young");
    ten_days_ago(&s, "old", &["HEAD", "logs/HEAD"]);
    let found = s.json(&["stale", "--days", "10"]);
    assert_eq!(verdict(&found, "old"), "safe_to_remove");
    assert_eq!(entry(&found, "old")["idle_days"], 10);
    assert_eq!(verdict(&found, "young"), "recent");
    assert_eq!(verdict(&s.json(&["stale", "--days=11"]), "old"), "recent");
    assert_eq!(verdict(&s.json(&["stale"]), "young"), "safe_to_remove");
}

#[test]
fn the_base_and_its_local_branch_are_protected() {
    let s = Sandbox::new();
    s.git("", &["clone", "-q", "--bare", "repo", "remote.git"]);
    s.git("repo", &["remote", "add", "origin", "../remote.git"]);
    s.git("repo", &["push", "-q", "origin", "main:integration"]);
    s.git("repo", &["fetch", "-q"]);
    s.git(
        "repo",
        &["worktree", "add", "-q", "../integration", "integration"],
    );
    let found = s.json(&["stale", "--base", "origin/integration"]);
    assert_eq!(verdict(&found, "integration"), "protected");
}

/// Runs the printed commands with a real shell.
fn clean_up(s: &Sandbox, folder: &str, args: &[&str]) -> i32 {
    let text = s.run_in(folder, args).out;
    let line = text.lines().find(|line| line.starts_with("git ")).unwrap();
    let mut sh = Command::new("/bin/sh");
    sh.args(["-c", line])
        .current_dir(s.path(folder))
        .env("HOME", &s.0);
    sh.env_remove("XDG_CONFIG_HOME")
        .status()
        .unwrap()
        .code()
        .unwrap()
}

#[test]
fn printed_commands_do_what_they_say_and_nothing_else() {
    let s = Sandbox::new();
    s.git(
        "repo",
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "odd;name",
            "../it's $(odd); a b",
            "main",
        ],
    );
    s.write("it's $(odd); a b/x.txt", "x");
    s.commit("it's $(odd); a b", "x");
    merge(&s, "odd;name");
    s.worktree_with("keep", "a.txt", "keep");
    assert_eq!(clean_up(&s, "repo", &["stale"]), 0);
    assert!(!s.path("it's $(odd); a b").exists());
    let left = s.git("repo", &["branch", "--format=%(refname:short)"]);
    assert_eq!(left.lines().collect::<Vec<_>>(), ["keep", "main"]);
    assert!(s.path("keep/a.txt").exists());
}

#[test]
fn commands_for_another_folder_name_it() {
    let s = Sandbox::new();
    merged_worktree(&s, "done");
    let repo = s.repo();
    let args = ["stale", "--root", repo.to_str().unwrap()];
    let found = s.json_in("", &args);
    let commands = &entry(&found, "done")["commands"];
    assert_eq!(commands[0][1], "-C");
    assert_eq!(
        commands[1],
        json!(["git", "-C", repo, "branch", "-d", "--", "done"])
    );
    assert_eq!(clean_up(&s, "", &args), 0);
    assert!(!s.path("done").exists());
}

#[test]
fn git_checks_again_before_it_deletes() {
    let s = Sandbox::new();
    merged_worktree(&s, "done");
    let found = s.json(&["stale"]);
    // Somebody starts to work there after the audit.
    s.write("done/a.txt", "last minute");
    let commands = entry(&found, "done")["commands"].as_array().unwrap();
    let args = commands[0]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .map(|a| a.as_str().unwrap());
    let refused = s.git_command("repo").args(args).status().unwrap();
    assert!(!refused.success());
    assert!(s.path("done/a.txt").exists());
}

#[test]
fn without_a_base_there_is_no_verdict() {
    let s = Sandbox::new();
    s.git("repo", &["branch", "-m", "unusual"]);
    let ran = s.run(&["stale", "--json"]);
    assert_eq!(ran.code, 2);
    let message = ran.json()["error"]["message"].to_string();
    assert!(message.contains("--base"), "{message}");
}

/// A repository in the newer format for branches. `None` for Git before 2.45.
fn with_reftable() -> Option<Sandbox> {
    let s = Sandbox::empty();
    s.write("repo/a.txt", "a");
    let mut init = s.git_command("repo");
    init.args(["init", "-q", "--ref-format=reftable"]);
    init.output().unwrap().status.success().then_some(s)
}

#[test]
fn a_commit_in_the_newer_format_counts_as_use() {
    let Some(s) = with_reftable() else { return };
    s.commit("repo", "first");
    merged_worktree(&s, "busy");
    // There, `HEAD` is a file that never changes, and `logs` does not exist.
    ten_days_ago(&s, "busy", &["HEAD", "reftable/tables.list"]);
    let found = s.json(&["stale", "--days", "5"]);
    assert_eq!(verdict(&found, "busy"), "safe_to_remove");
    assert_eq!(entry(&found, "busy")["idle_days"], 10);
    s.write("busy/more.txt", "more");
    s.commit("busy", "more");
    merge(&s, "busy");
    let found = s.json(&["stale", "--days", "5"]);
    assert_eq!(entry(&found, "busy")["idle_days"], 0);
    assert_eq!(verdict(&found, "busy"), "recent");
}

#[test]
fn the_newer_format_for_branches_works_as_well() {
    let Some(s) = with_reftable() else { return };
    // `git log` can be told to check signatures, and would run this program. It reads all of its
    // input, because Git gives up on one that ends before that.
    let sprung = s.path("sprung");
    let trap = format!(
        "#!/bin/sh\ntouch '{}'\ncat > /dev/null\nprintf '\\n[GNUPG:] SIG_CREATED \\n' >&2\n\
        printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nx\\n-----END PGP SIGNATURE-----\\n'\n",
        sprung.display()
    );
    let trap = s.write("trap", &trap);
    fs::set_permissions(&trap, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    s.git("repo", &["config", "gpg.program", trap.to_str().unwrap()]);
    s.git("repo", &["config", "log.showSignature", "true"]);
    s.git("repo", &["config", "commit.gpgSign", "true"]);
    s.commit("repo", "first");
    s.worktree("fresh");
    merged_worktree(&s, "done");
    fs::remove_file(&sprung).unwrap();
    let found = s.json(&["stale"]);
    assert_eq!(verdict(&found, "fresh"), "no_commits_yet");
    assert_eq!(verdict(&found, "done"), "safe_to_remove");
    assert!(!sprung.exists());
}
