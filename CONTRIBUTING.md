# Contributing

The most useful bug report is a list of `git` commands that build a repository in which `wtscope` is wrong. If it said that a worktree is safe to remove and it was not, or missed an overlap, please say so in the title.

## Before a pull request

```sh
scripts/check-hygiene.sh
shellcheck scripts/*.sh benches/*.sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

CI runs the same on macOS and Linux, with musl and with Rust 1.89. The tests build real repositories in the temporary folder, and need Git 2.31 or newer. Those about merging need 2.38 and do nothing before that. None of them asks the real `gh`.

## Rules

- No file above 500 lines.
- No `unsafe`, and no `unwrap`, `expect`, `panic!` or indexing outside of tests.
- No Git command that writes to a repository. Only `merge-check` needs temporary files, in a private folder that it deletes.
- A new dependency needs a reason that is longer than its code.
- Fix a bug together with a test that fails without the fix.
- Commit messages follow [Conventional Commits](https://www.conventionalcommits.org).

[ARCHITECTURE.md](ARCHITECTURE.md) explains how the parts fit together.

## Changing the JSON

Edit `crates/wtscope-cli/assets/v1.output.schema.json` and copy it to `schemas/`. New fields are fine. Anything else needs a new `schema_version`.

## Releasing

1. Set the version in `Cargo.toml`, in `[workspace.package]` and for `wtscope-core` in `[workspace.dependencies]`.
2. Draft the section with `git cliff --unreleased --tag vX.Y.Z --prepend CHANGELOG.md`, then edit it for readers.
3. Run `benches/run.sh` and update the table in the README if the numbers moved.
4. Merge, then push the tag `vX.Y.Z`. [`dist`](https://axodotdev.github.io/cargo-dist) builds four targets, checksums, attestations, the installer and the Homebrew formula. That last step needs the secret `HOMEBREW_TAP_TOKEN`.
5. `cargo publish -p wtscope-core`, then `cargo publish -p wtscope`.

`.github/workflows/release.yml` is generated. Change `dist-workspace.toml` and run `dist generate`.

Contributions are licensed under MIT and Apache-2.0, like the rest.
