# Changelog

All notable changes. Versions follow [Semantic Versioning](https://semver.org).

## Unreleased

### Changed

- `wtscope overlaps <path>` asks Git only about these paths. With 20,000 files and 8 worktrees, one file takes 24 ms instead of 182 ms.
- On macOS, only four large worktrees are looked at together, which is faster than all at once.
- Worktrees that are at the base need no history.

### Added

- The file system monitor of Git is used if it is running already (macOS). `wtscope` never starts one, and a program in `core.fsmonitor` still never runs. See [SECURITY.md](SECURITY.md#the-file-system-monitor).

### Fixed

- A filter from the `config.worktree` of the worktree in which `wtscope` is called no longer puts a note on all the others.
- In the library, a path with a zero byte overlaps with nothing, instead of ending in an incomplete answer.

## 0.1.0 - 2026-12-31

First release.

### Added

- `wtscope overview` shows every worktree in one line, with its branch, commit, distance to the base, uncommitted files and state, and the files that collide.
- `wtscope overlaps` lists files with different changes in more than one worktree, committed or not. `--current` limits it to the current worktree, and with paths it tells who else has changed them.
- `--fail-on-overlap` makes it a gate: 1 for an overlap, 2 if something could not be inspected.
- `wtscope stale` gives a verdict on every linked worktree and prints the commands for those that are safe to remove. It never runs them.
- `wtscope merge-check --base <ref>` tells whether a commit merges without a conflict, and lists the files that do not. It needs no checkout, adds nothing to the repository and runs no merge driver.
- `wtscope identity` shows the name, the address and the GitHub account that a commit and a push would use, and exits with 1 on a mismatch. `--expect-gh-user` names the account for repositories of an organization. It never prints a password or a token.
- `wtscope init` prints a short snippet for Claude Code, Codex, Cursor or a `SKILL.md`.
- Squash-merged branches are recognized. They do not count as an overlap, and `stale` asks for a review instead of calling them unmerged.
- `--json` with a versioned schema, printed by `wtscope --schema`.
- `wtscope agent-guide` prints a snippet for `AGENTS.md`, `CLAUDE.md` or `.cursor/rules/wtscope.mdc`.
- Settings in your own file and in `.wtscope.toml`, with a security floor that a repository cannot lower.
