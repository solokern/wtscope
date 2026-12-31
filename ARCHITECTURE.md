# Architecture

`wtscope` asks Git a few questions at the same time, compares the answers in memory, and prints them.

```
             ┌─ git worktree list ─┐    ┌─ git status, one per worktree ──┐
Repo ────────┼─ git rev-parse ─────┼────┼─ git rev-list ── git diff-tree ─┼──▶ Findings
::discover   ├─ git for-each-ref ──┤    └─ git for-each-ref (behind) ────┘       │
             └─ git config ────────┘                                             ▼
                                              git hash-object ◀── overlap · overview · stale
                                                                                 │
                                                          text or JSON (cli) ◀───┘
```

## Crates

| Crate | Job | Rules |
| --- | --- | --- |
| `wtscope-core` | Finds worktrees, runs Git, compares, judges | No dependencies. Never prints, never exits, never panics |
| `wtscope` (`crates/wtscope-cli`) | Arguments, configuration, text, JSON, exit codes | No knowledge of Git |

### `wtscope-core`

| Module | Job |
| --- | --- |
| `process` | Runs one program with a time limit and an output limit |
| `git` | The only place that starts Git, with the options that keep it from writing or running programs |
| `scratch` | The temporary repository that takes the objects of a merge |
| `gh` | The only place that starts `gh`, to ask for the name of its account |
| `pool` | Runs jobs on at most 16 threads |
| `repo`, `worktree`, `base` | Which worktrees there are, what they are compared with |
| `state` | What only the files in `.git` tell: a rebase in progress, the last move of `HEAD`, whether a branch was ever used |
| `status`, `submodule` | Uncommitted changes of one worktree and of the submodules in it |
| `history` | Commits and files that each branch has on top of the base |
| `content` | Whether two changed files are the same |
| `inspect` | Puts `status` and `history` together for all worktrees |
| `overlap`, `overview`, `stale` | The three answers about all worktrees |
| `merge`, `identity` | The two answers about one folder, without a list of worktrees |
| `remote` | Host, owner and repository from an address, without its credentials |
| `protect`, `command`, `name` | Branch patterns, commands to print, and text that is safe to print |

## Decisions

**Git gives the facts.** `wtscope` does not read the index or objects by itself. A second implementation of Git would be fast and wrong in rare cases, and rare cases are what a gate is for. The price is that starting processes takes most of the time.

**As few processes as possible.** A script needs about three per worktree. Here it is one per worktree, plus about nine for the repository. One `git rev-list --parents --boundary` lists the commits that any worktree has on top of the base, and a walk over that graph finds the merge base of each. One `git diff-tree --stdin` compares all of them. One `git hash-object` reads all edited files that could overlap. If such a batch fails, it is repeated for each worktree alone, so that one broken worktree does not hide the others.

**An overlap needs different content.** Stacked branches share commits, so the same file with the same content in two worktrees is counted and not listed. Committed and staged files are compared by object id. Edited files are hashed without storing them, up to 16 MiB each and 1,000 per worktree. Whatever cannot be compared cheaply, such as links, partly staged files and submodules, counts as different.

**What has landed is not pending.** After a squash merge, a branch still has its commits, but the base has the same content. `history` compares with the merge base and with the base, and keeps only files that differ from both.

**An error is never a zero.** Each worktree has a `Result`. An error becomes a `Problem`, the answer becomes incomplete, the gate exits with 2, and `stale` says `status_failed`. An overlap that was found is certain, so the gate exits with 1 even if something else failed.

**`stale` looks for reasons to keep.** A worktree is safe only if no reason is left. Two of them are easy to forget. A branch without any commit looks merged, but an agent may have just started there, so its reflog is read. And Git deletes ignored files without a word, so a worktree inside another one is a reason, and ignored files are counted.

**No filters.** `git status` runs filter drivers on files whose time stamp changed. They are programs from the configuration, and some write. So each driver that `git config` lists is switched off, and the worktree gets a note if that may have made a file look changed. One list is enough for all worktrees, unless one has a `config.worktree` or an include has a condition (`includeIf`), which may hold in one worktree only. Then each worktree is asked for its own list. With one `includeIf` and 12 worktrees on an Apple M4, that takes about 10 ms more. For the same reason, Git is told not to look into submodules, and each one is asked separately with its own drivers switched off. A nested repository that `.gitmodules` does not list only shows other commits, not uncommitted files.

**Bytes in, clean text out.** Paths and branches are a `Name`, which keeps the bytes for comparing and for arguments. Its `Display` is the only way out, and it replaces everything that is invisible or acts on a terminal. If something had to be replaced, no command is printed, because it would name something else.

**A merge happens elsewhere.** `git merge-tree --write-tree` gives the exact answer of `git merge`, but it writes objects and runs merge drivers. Switching off each driver by name needs a replacement, which is a command for a shell again. So `merge` runs in a `Scratch` repository that has no configuration, where a driver that `.gitattributes` names does not exist and Git falls back to its own text merge. [SECURITY.md](SECURITY.md#how-merge-check-merges) has the details. Whether the merge is clean is the exit code of Git and not an empty list, because a conflict about a moved folder has no file.

**A secret cannot be printed by accident.** `remote` takes an address apart and builds a new one from the parts that cannot be a password. If one part looks odd, nothing of the address is kept. Names of credential helpers are asked for without their values, and an error never quotes what `gh` has printed.

**The repository's configuration is not trusted.** [SECURITY.md](SECURITY.md#the-security-floor) lists what it may do.

**Few dependencies.** None in the library; `serde`, `serde_json` and `toml` in the program. Argument parsing, patterns and quoting are small enough to own.

## JSON

`schemas/v1.output.schema.json` describes every object. Within `schema_version` 1, fields may be added but not removed, renamed or given another meaning.
