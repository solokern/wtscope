# Changelog

All notable changes. Versions follow [Semantic Versioning](https://semver.org).

## 0.1.0 - 2026-12-31

First release.

### Added

- `wtscope overview` shows every worktree in one line, with its branch, commit, distance to the base, uncommitted files and state, and the files that collide.
- `wtscope overlaps` lists files with different changes in more than one worktree, committed or not. `--current` limits it to the current worktree, and with paths it tells who else has changed them.
- `--fail-on-overlap` makes it a gate: 1 for an overlap, 2 if something could not be inspected.
- `wtscope stale` gives a verdict on every linked worktree and prints the commands for those that are safe to remove. It never runs them.
- Squash-merged branches are recognized. They do not count as an overlap, and `stale` asks for a review instead of calling them unmerged.
- `--json` with a versioned schema, printed by `wtscope --schema`.
- `wtscope agent-guide` prints a snippet for `AGENTS.md`, `CLAUDE.md` or `.cursorrules`.
- Settings in your own file and in `.wtscope.toml`, with a security floor that a repository cannot lower.
