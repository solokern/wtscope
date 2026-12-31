//! Promises to other programs and to readers: the JSON Schema, the help and the documents.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests"
)]

mod common;
use common::{Sandbox, git_has};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

fn read(path: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(path)).unwrap()
}

/// The part of JSON Schema that our schema uses. An unknown keyword is an error, so that no rule
/// is ever skipped without notice.
fn check(schema: &Value, value: &Value, defs: &Value) -> Result<(), String> {
    for (keyword, rule) in schema.as_object().unwrap() {
        let ok = match keyword.as_str() {
            "$schema" | "$id" | "$defs" | "title" | "description" => true,
            "$ref" => {
                let name = rule.as_str().unwrap().strip_prefix("#/$defs/").unwrap();
                check(&defs[name], value, defs)?;
                true
            }
            "const" => value == rule,
            "enum" => rule.as_array().unwrap().contains(value),
            "type" => match rule {
                Value::Array(types) => types.iter().any(|t| has_type(value, t)),
                one => has_type(value, one),
            },
            "minimum" => value.as_f64().is_none_or(|v| v >= rule.as_f64().unwrap()),
            "required" => {
                let mut names = rule.as_array().unwrap().iter();
                value.is_null() || names.all(|n| value.get(n.as_str().unwrap()).is_some())
            }
            "properties" => {
                for (name, rule) in rule.as_object().unwrap() {
                    if let Some(value) = value.get(name) {
                        check(rule, value, defs).map_err(|e| format!("{name}: {e}"))?;
                    }
                }
                true
            }
            "items" => {
                for item in value.as_array().into_iter().flatten() {
                    check(rule, item, defs)?;
                }
                true
            }
            "oneOf" => {
                let all = rule.as_array().unwrap().iter();
                all.filter(|s| check(s, value, defs).is_ok()).count() == 1
            }
            other => return Err(format!("the test does not know {other}")),
        };
        if !ok {
            return Err(format!("{keyword} {rule} does not hold for {value}"));
        }
    }
    undocumented(schema, value)
}

/// A field that the schema does not mention is a promise that nobody has written down.
fn undocumented(schema: &Value, value: &Value) -> Result<(), String> {
    let (Some(known), Some(fields)) = (schema.get("properties"), value.as_object()) else {
        return Ok(());
    };
    // The top describes what all kinds have, and each kind the rest.
    let is_top = |name: &str| name == "schema_version" || name == "kind";
    let is_unknown = |name: &&String| known.get(name).is_none() && !is_top(name);
    if schema.get("oneOf").is_some() {
        return Ok(());
    }
    match fields.keys().find(is_unknown) {
        Some(name) => Err(format!("{name} is not in the schema")),
        None => Ok(()),
    }
}

fn has_type(value: &Value, name: &Value) -> bool {
    match name.as_str().unwrap() {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "integer" => value.is_i64() || value.is_u64(),
        other => panic!("unknown type {other}"),
    }
}

fn schema(s: &Sandbox) -> Value {
    let printed = s.run_in("", &["--schema"]).out;
    serde_json::from_str(&printed).unwrap()
}

#[test]
fn the_printed_schema_is_the_published_one() {
    let printed = Sandbox::empty().run_in("", &["--schema"]).out;
    let published = read("schemas/v1.output.schema.json");
    assert!(
        printed == published,
        "copy assets/v1.output.schema.json to schemas/"
    );
}

/// A repository in which most fields have something to say.
fn busy() -> Sandbox {
    let s = Sandbox::new();
    s.worktree_with("done", "done.txt", "x");
    s.git("repo", &["merge", "-q", "--no-ff", "--no-edit", "done"]);
    s.write("done/new.txt", "x");
    s.worktree_with("one", "a.txt", "1");
    s.worktree_with("clash", "a.txt", "0");
    s.git(
        "repo",
        &["remote", "add", "origin", "git@github.com:acme/shop.git"],
    );
    s.git("repo", &["config", "author.email", "author@example.com"]);
    s.write(
        "gh.txt",
        "Logged in to github.com account octocat (keyring)\n",
    );
    s.worktree("two");
    s.write("two/a.txt", "2");
    s.git("repo", &["worktree", "lock", "../two", "--reason", "why"]);
    s.git("repo", &["worktree", "add", "-q", "--detach", "../loose"]);
    s.worktree("gone");
    fs::remove_dir_all(s.path("gone")).unwrap();
    s.worktree("broken");
    s.write("repo/.git/worktrees/broken/index", "no index");
    s
}

#[test]
fn every_kind_of_output_follows_the_schema() {
    let s = busy();
    let schema = schema(&s);
    for args in [
        &["overview"][..],
        &["overlaps"],
        &["overlaps", "--current"],
        &["overlaps", "a.txt"],
        &["stale"],
        &["merge-check", "--base", "one"],
        &["merge-check", "--base", "one", "--head", "two"],
        &["merge-check", "--base", "clash", "--head", "one"],
        &["merge-check"],
        &["identity"],
        &["identity", "--expect-owner", "x", "--expect-email", "x"],
        &["identity", "--expect-gh-user", "x"],
        &["config", "--show"],
        &["init"],
        &["init", "--host", "claude"],
        &["init", "--host", "codex"],
        &["init", "--host", "cursor"],
        &["init", "--host", "skill"],
        &["init", "--host", "nope"],
        &["overview", "--base", "nope"],
        &["overview", "--nope"],
        &["overlaps", "/elsewhere"],
    ] {
        let value = s.run(&[args, &["--json"]].concat()).json();
        let result = check(&schema, &value, &schema["$defs"]);
        assert_eq!(result, Ok(()), "{args:?}: {value}");
    }
    s.write("repo/.wtscope.toml", "nope = 1");
    let value = s.run(&["stale", "--json"]).json();
    assert_eq!(check(&schema, &value, &schema["$defs"]), Ok(()), "{value}");
}

#[test]
fn every_new_kind_says_something_in_the_busy_repository() {
    let s = busy();
    let found = s.run(&["identity", "--json"]).json();
    for list in ["overrides", "mismatches", "warnings"] {
        assert_ne!(found[list], json!([]), "{list}");
    }
    if git_has(38) {
        let args = ["merge-check", "--base", "clash", "--head", "one", "--json"];
        assert_eq!(s.run(&args).json()["conflicts"], json!(["a.txt"]));
    }
}

#[test]
fn init_prints_a_whole_file_or_a_section_and_writes_nothing() {
    let s = Sandbox::empty();
    let before = common::snapshot(&s.0);
    let shared = read("crates/wtscope-cli/assets/init.md");
    for (args, file, start) in [
        (
            &["init"][..],
            "add this to AGENTS.md",
            "## Parallel worktrees\n",
        ),
        (
            &["init", "--host", "claude"],
            "add this to CLAUDE.md",
            "## Parallel worktrees\n",
        ),
        (
            &["init", "--host=codex"],
            "add this to AGENTS.md",
            "## Parallel worktrees\n",
        ),
        (
            &["init", "--host", "cursor"],
            "save this as .cursor/rules/wtscope.mdc",
            "---\ndescription: ",
        ),
        (
            &["init", "--host", "skill"],
            "save this as wtscope/SKILL.md",
            "---\nname: wtscope\n",
        ),
    ] {
        let ran = s.run_in("", args);
        assert_eq!(ran.code, 0);
        assert!(
            ran.out.starts_with(start) && ran.out.contains(&shared),
            "{}",
            ran.out
        );
        assert_eq!(ran.err, format!("wtscope: {file}\n"));
        let found = s.run_in("", &[args, &["--json"]].concat()).json();
        assert_eq!(found["content"], ran.out);
        assert!(file.ends_with(found["file"].as_str().unwrap()));
        // A frontmatter only works at the start of a file.
        assert_eq!(found["action"] == "create", ran.out.starts_with("---\n"));
        if found["action"] == "create" {
            let (front, _) = ran.out.split_once("\n---\n\n").unwrap();
            assert!(front.lines().skip(1).all(|l| l.contains(": ")), "{front}");
        }
    }
    assert_eq!(common::changes(&before, &common::snapshot(&s.0)), [""; 0]);
}

#[test]
fn the_snippets_name_commands_that_exist() {
    let s = Sandbox::new();
    let snippet = s.run(&["init"]).out;
    let commands: Vec<_> = snippet
        .split('`')
        .filter(|c| c.starts_with("wtscope "))
        .collect();
    assert_eq!(commands.len(), 7, "{commands:?}");
    for command in commands {
        let command = command.replace("<branch to merge into>", "main");
        let args: Vec<_> = command
            .split(' ')
            .skip(1)
            .map(|a| a.replace("<path>", "a.txt"))
            .collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let ran = s.run(&args);
        let is_old = args[0] == "merge-check" && !git_has(38);
        assert!(ran.code == 0 || is_old, "{command}: {}", ran.err);
    }
}

#[test]
fn the_schema_rejects_what_it_should() {
    let s = busy();
    let schema = schema(&s);
    let good = s.run(&["overlaps", "--json"]).json();
    for (key, bad) in [
        ("schema_version", json!(2)),
        ("kind", json!("stale")),
        ("identical_count", json!(-1)),
        ("complete", json!("yes")),
        ("surprise", json!(1)),
    ] {
        let mut value = good.clone();
        value[key] = bad;
        assert!(check(&schema, &value, &schema["$defs"]).is_err(), "{value}");
    }
}

#[test]
fn documents_quote_the_real_output() {
    let s = Sandbox::empty();
    let guide = s.run_in("", &["agent-guide"]).out;
    let help = s.run_in("", &["--help"]).out;
    assert!(help.lines().count() <= 30 && help.lines().all(|l| l.len() <= 100));
    assert_eq!(s.run_in("", &[]).out, help);
    let (readme, llms) = (read("README.md"), read("llms.txt"));
    assert!(
        readme.contains(guide.trim()),
        "README.md: update the agent snippet"
    );
    for command in [
        "overview",
        "overlaps",
        "stale",
        "merge-check --base",
        "identity",
        "config --show",
        "init",
    ] {
        let command = format!("wtscope {command}");
        for text in [&help, &readme, &llms] {
            assert!(text.contains(&command), "{command}");
        }
    }
    for flag in [
        "--root",
        "--base",
        "--json",
        "--current",
        "--fail-on-overlap",
        "--days",
        "--head",
        "--expect-owner",
        "--expect-email",
        "--expect-gh-user",
        "--host",
        "--schema",
    ] {
        assert!(help.contains(flag) && readme.contains(flag), "{flag}");
    }
    for command in ["merge-check --base", "identity", "--expect-gh-user"] {
        assert!(guide.contains(command), "agent-guide.md: {command}");
    }
    let init = s.run_in("", &["init"]).out;
    assert!(init.contains("--expect-gh-user") && llms.contains("--expect-gh-user"));
    for host in ["claude", "codex", "cursor", "skill"] {
        assert!(readme.contains(&format!("| `{host}` |")), "{host}");
    }
    for code in 0..=3 {
        assert!(readme.contains(&format!("| `{code}` |")), "{code}");
    }
}

#[test]
fn every_verdict_is_explained() {
    let readme = read("README.md");
    let schema = schema(&Sandbox::empty());
    let verdicts = schema["$defs"]["candidate"]["properties"]["verdict"]["enum"]
        .as_array()
        .unwrap();
    assert_eq!(verdicts.len(), 14);
    for verdict in verdicts {
        let row = format!("| `{}` |", verdict.as_str().unwrap());
        assert!(readme.contains(&row), "README.md: explain {verdict}");
    }
}
