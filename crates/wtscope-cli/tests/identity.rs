//! `wtscope identity`, which has to notice the wrong account and must never print a secret.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;
use common::{Ran, Sandbox, programs, real_git};
use serde_json::{Value, json};
use std::process::Command;

/// Stands for every password and token here. Nothing may ever print it.
const SECRET: &str = "hunter2";

/// Lets `gh` be logged in with two accounts, of which this one is active.
fn log_in(s: &Sandbox, user: &str) {
    let text = format!(
        "github.com\n  \u{2713} Logged in to github.com account {user} (keyring)\n  - Active account: true\n  \
         - Token: {SECRET}\n\n  \u{2713} Logged in to github.com account idle (keyring)\n  - Active account: false\n"
    );
    s.write("gh.txt", &text);
}

/// A repository of `acme` on GitHub, with `gh` logged in as `acme`.
fn sandbox() -> Sandbox {
    let s = Sandbox::new();
    let url = "https://github.com/acme/shop.git";
    s.git("repo", &["remote", "add", "origin", url]);
    log_in(&s, "acme");
    s
}

/// Runs it as text and as JSON, and compares the two. Neither may print a secret.
fn check(s: &Sandbox, args: &[&str], more: impl Fn(&mut Command)) -> (i32, Value) {
    let run = |args: &[&str]| {
        let mut wtscope = s.wtscope("repo");
        wtscope.arg("identity").args(args);
        more(&mut wtscope);
        let ran = Ran::new(wtscope.output().unwrap());
        for text in [&ran.out, &ran.err] {
            assert!(!text.contains(SECRET), "{text}");
        }
        ran
    };
    let (text, json) = (run(args), run(&[args, &["--json"]].concat()));
    assert!(
        !s.path("gh-misused").exists(),
        "gh was asked for something else"
    );
    assert_eq!(text.code, json.code);
    let value = json.json();
    if value["kind"] == "identity" {
        assert_eq!(value["ok"], json.code == 0, "{value}");
        let first = if json.code == 0 { "ok" } else { "MISMATCH, " };
        assert!(text.out.starts_with(first), "{}", text.out);
        for warning in value["warnings"].as_array().unwrap() {
            assert!(text.out.contains(warning.as_str().unwrap()), "{warning}");
        }
    }
    (json.code, value)
}

fn codes(value: &Value) -> Vec<&str> {
    let mismatches = value["mismatches"].as_array().unwrap().iter();
    mismatches.map(|m| m["code"].as_str().unwrap()).collect()
}

fn warns(value: &Value, about: &str) -> bool {
    let mut warnings = value["warnings"].as_array().unwrap().iter();
    warnings.any(|warning| warning.as_str().unwrap().contains(about))
}

#[test]
fn the_right_person_with_the_right_account() {
    let s = sandbox();
    // One for all repositories is as it should be.
    s.git(
        "repo",
        &["config", "--global", "credential.helper", "store"],
    );
    let expected = [
        "--expect-owner",
        "Acme",
        "--expect-email",
        "test@example.com",
    ];
    let (code, found) = check(&s, &expected, |_| {});
    assert_eq!(code, 0);
    let want = json!({
        "schema_version": 1, "kind": "identity", "ok": true,
        "user_name": "Test", "user_email": "test@example.com", "user_email_scope": "global",
        "origin_url": "https://github.com/acme/shop.git", "origin_host": "github.com",
        "origin_owner": "acme", "origin_repo": "shop", "push_urls": [], "gh_user": "acme",
        "local_credential_helper": false, "overrides": [], "mismatches": [], "warnings": [],
    });
    assert_eq!(found, want);
    let text = s.run(&["identity"]).out;
    let want = "ok\nuser    Test <test@example.com>  (global)\n\
        origin  acme/shop                https://github.com/acme/shop.git\ngh      acme\n";
    assert_eq!(text, want);
}

#[test]
fn the_wrong_account_is_noticed() {
    let s = sandbox();
    log_in(&s, "octocat");
    for url in [
        "https://github.com/acme/shop",
        "git@github.com:acme/shop.git",
        "git@github.com-work:acme/shop.git",
        "ssh://git@ssh.github.com:443/acme/shop.git",
    ] {
        s.git("repo", &["remote", "set-url", "origin", url]);
        let (code, found) = check(&s, &["--expect-owner", "acme"], |_| {});
        assert_eq!((code, codes(&found)), (1, vec!["gh_user"]), "{url}");
        assert_eq!(
            (&found["origin_url"], &found["gh_user"]),
            (&json!(url), &json!("octocat"))
        );
    }
    // Not on GitHub, so that `gh` has no say.
    for url in ["git@gitlab.com:acme/shop.git", "../shop"] {
        s.git("repo", &["remote", "set-url", "origin", url]);
        assert_eq!(check(&s, &[], |_| {}).0, 0, "{url}");
    }
    s.git(
        "repo",
        &["remote", "set-url", "origin", "git@work:acme/shop.git"],
    );
    let (code, found) = check(&s, &[], |_| {});
    assert!(code == 0 && warns(&found, "work may be another name for github.com"));
}

#[test]
fn an_unknown_account_is_null_and_not_a_mismatch() {
    let s = sandbox();
    let is_unknown = |more: &dyn Fn(&mut Command), why: &str| {
        let (code, found) = check(&s, &[], more);
        assert_eq!((code, &found["gh_user"]), (0, &json!(null)), "{found}");
        assert!(warns(&found, why), "{found}");
    };
    is_unknown(
        &|wtscope| {
            wtscope
                .env("PATH", programs("other-git"))
                .env("REAL_GIT", real_git());
        },
        "gh is not installed",
    );
    // Without an end, so that no test depends on how fast this machine is.
    s.write("gh-floods", "");
    is_unknown(&|_| {}, "gh did not answer");
    std::fs::remove_file(s.path("gh-floods")).unwrap();
    std::fs::remove_file(s.path("gh.txt")).unwrap();
    is_unknown(&|_| {}, "gh has no active account");
}

#[test]
fn a_repository_of_an_organization_names_its_account() {
    let s = sandbox();
    let url = "https://github.com/acme-org/shop.git";
    s.git("repo", &["remote", "set-url", "origin", url]);
    let expected = ["--expect-owner", "acme-org", "--expect-gh-user", "alice"];
    let check_as_alice = |more: &dyn Fn(&mut Command)| check(&s, &expected, more);
    for user in ["alice", "Alice"] {
        log_in(&s, user);
        let (code, found) = check_as_alice(&|_| {});
        assert_eq!((code, codes(&found)), (0, vec![]), "{found}");
        assert_eq!(found["warnings"], json!([]));
    }
    // Without the flag, nobody can be the organization.
    let (code, found) = check(&s, &["--expect-owner", "acme-org"], |_| {});
    assert_eq!((code, codes(&found)), (1, vec!["gh_user"]));
    // It does not replace the check of the owner.
    let args = ["--expect-owner", "acme", "--expect-gh-user", "alice"];
    let (code, found) = check(&s, &args, |_| {});
    assert_eq!((code, codes(&found)), (1, vec!["owner"]));

    let is_wrong = |more: &dyn Fn(&mut Command), why: &str| {
        let (code, found) = check_as_alice(more);
        assert_eq!((code, codes(&found)), (1, vec!["gh_user"]), "{found}");
        assert_eq!(found["mismatches"][0]["message"], why);
    };
    for user in ["bob", "acme-org", "alice-2"] {
        log_in(&s, user);
        let why = format!("gh is logged in as {user}, not as alice");
        is_wrong(&|_| {}, &why);
    }
    // An answer is expected, so none is not good enough.
    std::fs::remove_file(s.path("gh.txt")).unwrap();
    let why = "gh has no active account on github.com, expected alice";
    is_wrong(&|_| {}, why);
    s.write("gh-floods", "");
    is_wrong(&|_| {}, "gh did not answer, expected alice");
    let without_gh = |wtscope: &mut Command| {
        wtscope
            .env("PATH", programs("other-git"))
            .env("REAL_GIT", real_git());
    };
    is_wrong(&without_gh, "gh is not installed, expected alice");
}

#[test]
fn an_expected_account_counts_wherever_the_repository_is() {
    let s = sandbox();
    // The first may be GitHub under another name. Now it does not matter.
    for url in ["git@work:acme/shop.git", "git@gitlab.com:acme/shop.git"] {
        s.git("repo", &["remote", "set-url", "origin", url]);
        let (code, found) = check(&s, &["--expect-gh-user", "acme"], |_| {});
        assert_eq!((code, &found["warnings"]), (0, &json!([])), "{url}");
        let (code, found) = check(&s, &["--expect-gh-user", "x\u{1b}[31m"], |_| {});
        assert_eq!((code, codes(&found)), (1, vec!["gh_user"]), "{url}");
        let message = &found["mismatches"][0]["message"];
        assert_eq!(message, "gh is logged in as acme, not as x\u{fffd}");
    }
}

#[test]
fn no_part_of_a_password_is_printed() {
    let s = sandbox();
    // With a `~` for the `@`, so that no scanner takes these for real ones.
    for url in [
        "https://me:SECRET~HUB/acme/shop.git",
        "https://SECRET~HUB/acme/shop.git",
        "https://SECRET:x-oauth-basic~HUB/acme/shop.git",
        "https://me:x~SECRET~HUB/acme/shop.git",
        "https://me:x/SECRET~HUB/acme/shop.git",
        "https://me:1/SECRET~HUB/acme/shop.git",
        "https://me:1?SECRET~HUB/acme/shop.git",
        "https://me:SECRET#x~HUB/acme/shop.git",
        "https://HUB/acme/shop.git?token=SECRET",
        "me:SECRET~HUB:acme/shop.git",
        "helper::https://me:SECRET~HUB/acme/shop.git",
    ] {
        let url = url.replace("SECRET", SECRET).replace("HUB", "github.com");
        let url = url.replace('~', "@");
        s.git("repo", &["remote", "set-url", "origin", &url]);
        for args in [
            &[][..],
            &["--expect-owner", "acme"],
            &["--expect-owner", "x"],
        ] {
            let (_, found) = check(&s, args, |_| {});
            let warned = ["not shown", "which is not shown"]
                .iter()
                .any(|w| warns(&found, w));
            assert!(warned, "{url}: {found}");
        }
    }
    // From an address that is replaced by another one, a second one for pushes, and a helper.
    s.git("repo", &["remote", "set-url", "origin", "gh:acme/shop.git"]);
    let secret_url = ["https://me:", SECRET, "@", "github.com/"].concat();
    let key = format!("url.{secret_url}.insteadOf");
    s.git("repo", &["config", &key, "gh:"]);
    let push = format!("{secret_url}acme/mirror.git");
    s.git("repo", &["config", "remote.origin.pushurl", &push]);
    let helper = format!("!echo password={SECRET}");
    s.git("repo", &["config", "credential.helper", &helper]);
    let header = format!("Authorization: Basic {SECRET}");
    s.git(
        "repo",
        &["config", "http.https://github.com/.extraheader", &header],
    );
    let (code, found) = check(&s, &["--expect-owner", "acme"], |wtscope| {
        wtscope
            .env("GH_TOKEN", SECRET)
            .env("GITHUB_TOKEN", SECRET)
            .env("GIT_AUTHOR_NAME", SECRET);
    });
    assert_eq!(code, 0, "{found}");
    assert_eq!(found["origin_url"], "https://github.com/acme/shop.git");
    assert_eq!(
        found["push_urls"],
        json!(["https://github.com/acme/mirror.git"])
    );
    assert_eq!(found["local_credential_helper"], true);
    let names = found["overrides"].as_array().unwrap().iter();
    let names: Vec<_> = names.map(|o| o["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["GIT_AUTHOR_NAME", "GH_TOKEN", "GITHUB_TOKEN"]);
    assert!(warns(&found, "GH_TOKEN is set") && warns(&found, "GIT_AUTHOR_NAME is set"));
}

#[test]
fn an_expected_address_covers_everything_that_beats_it() {
    let s = sandbox();
    let expected = ["--expect-email", "test@example.com"];
    let (code, found) = check(&s, &["--expect-email", "other@example.com"], |_| {});
    assert_eq!((code, codes(&found)), (1, vec!["email"]));
    // The variable is a surprise, and a mismatch once an address is expected.
    let other = |wtscope: &mut Command| {
        wtscope.env("GIT_COMMITTER_EMAIL", "other@example.com");
    };
    let (code, found) = check(&s, &[], other);
    assert!(code == 0 && warns(&found, "GIT_COMMITTER_EMAIL is set to other@example.com"));
    let (code, found) = check(&s, &expected, other);
    assert_eq!((code, codes(&found)), (1, vec!["email"]));
    s.git("repo", &["config", "author.email", "third@example.com"]);
    let (code, found) = check(&s, &expected, |_| {});
    let want = json!([{ "name": "author.email", "email": "third@example.com" }]);
    assert_eq!((code, &found["overrides"]), (1, &want));
    // A setting for one command, and one for this repository.
    let (_, found) = check(&s, &[], |wtscope| {
        wtscope
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "user.email")
            .env("GIT_CONFIG_VALUE_0", "once@example.com");
    });
    let email = |found: &Value| {
        (
            found["user_email"].clone(),
            found["user_email_scope"].clone(),
        )
    };
    assert_eq!(email(&found), (json!("once@example.com"), json!("command")));
    s.git("repo", &["config", "user.email", "here@example.com"]);
    let (_, found) = check(&s, &[], |_| {});
    assert_eq!(email(&found), (json!("here@example.com"), json!("local")));
}

#[test]
fn a_missing_name_or_address_is_a_mismatch() {
    let s = sandbox();
    s.write(".gitconfig", "[user]\nname = Test\n");
    let (code, found) = check(&s, &[], |_| {});
    assert_eq!((code, codes(&found)), (1, vec!["no_email"]));
    s.write(".gitconfig", "[user]\nname =\nemail = test@example.com\n");
    let (code, found) = check(&s, &[], |_| {});
    assert_eq!((code, codes(&found)), (1, vec!["no_name"]));
    assert_eq!(found["user_name"], json!(null));
}

#[test]
fn a_push_to_somewhere_else_counts() {
    let s = sandbox();
    let push = "git@github.com:octocat/shop.git";
    s.git("repo", &["config", "remote.origin.pushurl", push]);
    let (code, found) = check(&s, &["--expect-owner", "acme"], |_| {});
    assert_eq!((code, codes(&found)), (1, vec!["owner", "gh_user"]));
    assert_eq!(found["origin_owner"], "acme");
    assert_eq!(found["push_urls"], json!([push]));
}

#[test]
fn a_repository_without_an_origin() {
    let s = Sandbox::new();
    let (code, found) = check(&s, &[], |_| {});
    assert_eq!((code, &found["origin_url"]), (0, &json!(null)));
    assert!(warns(&found, "no remote named origin"));
    let (code, found) = check(&s, &["--expect-owner", "acme"], |_| {});
    assert_eq!((code, codes(&found)), (1, vec!["owner"]));
    // Git would tell the global name even here.
    let ran = s.run_in("", &["identity", "--json"]);
    assert_eq!((ran.code, &ran.json()["error"]["code"]), (2, &json!("git")));
    let root = s.repo();
    let args = ["identity", "--root", root.to_str().unwrap()];
    assert_eq!(s.run_in("", &args).code, 0);
}

#[test]
fn names_in_the_configuration_are_cleaned() {
    let s = sandbox();
    s.git("repo", &["config", "user.name", "a\u{1b}[31m\u{202e}b\nc"]);
    s.git(
        "repo",
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/ac\u{1b}[2Jme/shop",
        ],
    );
    let (_, found) = check(&s, &["--expect-owner", "x\u{1b}[31m"], |_| {});
    assert_eq!(found["user_name"], "a\u{fffd}\u{fffd}b\u{fffd}c");
    assert_eq!(found["origin_url"], "https://github.com/ac\u{fffd}me/shop");
    assert_eq!(found["origin_owner"], json!(null));
    let message = &found["mismatches"][0]["message"];
    assert!(
        message.as_str().unwrap().ends_with("expected x\u{fffd}"),
        "{message}"
    );
    let text = s.run(&["identity", "--expect-owner", "x\u{1b}[31m"]).out;
    assert!(!text.contains('\u{1b}'), "{text:?}");
}
