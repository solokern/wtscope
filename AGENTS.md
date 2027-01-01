# Working on wtscope

A read-only conflict radar for Git worktrees. Rust 2024, two crates: `crates/wtscope-core` (library, no dependencies) and `crates/wtscope-cli` (the `wtscope` program). Read [ARCHITECTURE.md](ARCHITECTURE.md) before a change that spans modules.

## Commands

```sh
cargo test --workspace                                  # below 10 seconds, needs git
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
scripts/check-hygiene.sh                                # personal data, file length, copies
benches/run.sh                                          # the numbers in the README, about a minute
```

All but the last must pass before a commit.

## Rules

- Never write to a repository. Every Git call goes through `Git::finish`, which adds the options that keep Git from writing or running programs. The one command that writes objects goes through `Git::finish_apart` and a `Scratch` folder. Besides `git.rs`, only `gh.rs` starts a process.
- Never print a secret. An address of a remote only gets out as a `Remote`. What a token variable, a credential helper or `gh` says is never printed and never part of an error.
- Never turn an error into "nothing found". What cannot be inspected becomes a `Problem`, and the gate exits with 2.
- `stale` errs on the side of keeping. A new reason to keep a worktree is fine, a new way to call one safe needs a test that tries to lose data.
- Whatever comes out of a repository is a `Name`. It reaches the output only through `Display`, which removes control characters, and it goes behind a `--` in a command.
- A new key in `.wtscope.toml` is a security decision. See the security floor in [SECURITY.md](SECURITY.md).
- One Git process per worktree, and a fixed number for the repository. More than that needs a measurement. With the monitor, a second one lists the files in new folders, if there are any. A second one lists the filters where a `config.worktree` or an `includeIf` may add some. Never skip it: a filter that is not listed runs.
- `core.fsmonitor` is `false`, or `monitor::ON` if `Filters::monitored` and `monitor::is_running` agree. Never leave it to the configuration, and never use `true` without the setting that keeps Git from starting a monitor.
- A path that the user names is passed to Git only through `Filter::paths_for_git`. Git may find more than the filter wants, never less.
- `wtscope-core` never prints, never exits and never panics. No `unsafe` anywhere.
- At most 500 lines per file.

## Where things are

| To change | Look at |
| --- | --- |
| What counts as an overlap | `crates/wtscope-core/src/overlap.rs`, `content.rs`, tests in `crates/wtscope-cli/tests/overlaps.rs` |
| Which commits and files a branch adds | `crates/wtscope-core/src/history.rs` |
| Which worktrees are safe to remove | `crates/wtscope-core/src/stale.rs`, tests in `crates/wtscope-cli/tests/stale.rs` |
| Whether two commits merge | `crates/wtscope-core/src/merge.rs`, `scratch.rs`, `crates/wtscope-cli/src/merge.rs`, tests in `crates/wtscope-cli/tests/merge_check.rs` |
| Who commits and pushes | `crates/wtscope-core/src/identity.rs`, `remote.rs`, `gh.rs`, `crates/wtscope-cli/src/identity.rs`, tests in `crates/wtscope-cli/tests/identity.rs` |
| What is asked about single paths | `Filter` in `crates/wtscope-core/src/overlap.rs`, tests in `crates/wtscope-cli/tests/paths.rs` |
| When the file system monitor is used | `crates/wtscope-core/src/monitor.rs`, `parse_filters` in `git.rs`, `Crew::look` in `inspect.rs`, tests in `crates/wtscope-cli/tests/monitor.rs` |
| How Git is called | `crates/wtscope-core/src/git.rs`, `process.rs` |
| Text and JSON output | `crates/wtscope-cli/src/text.rs`, `json.rs`, `assets/v1.output.schema.json` and its copy in `schemas/` |
| Flags and help | `crates/wtscope-cli/src/args.rs`, `assets/help.txt` |
| The snippets for other projects | `crates/wtscope-cli/assets/init.md` with `crates/wtscope-cli/src/init.rs`, and `assets/agent-guide.md`, quoted in the README |
