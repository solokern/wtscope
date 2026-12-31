# Security

## Reporting a vulnerability

Use [private vulnerability reporting](https://github.com/solokern/wtscope/security/advisories/new). Please do not open a public issue. The latest release gets fixes.

## What wtscope protects

Coding agents run commands in repositories that nobody has read yet, and act on what is printed. So:

| Rule | How |
| --- | --- |
| Nothing is written | Every Git process runs with `--no-optional-locks`, and only commands that read are used. A test compares every file of a repository, with content and modification time, before and after each command. |
| No program of the repository runs | Hooks, file system monitor and pager are switched off with `-c`. So is every filter driver that Git knows about, such as Git LFS, in submodules too. |
| No shell | Arguments go to Git as they are. `git` is taken from absolute folders in `PATH`, so a file named `git` in a repository is never started. |
| No network | `GIT_NO_LAZY_FETCH` and `GIT_ALLOW_PROTOCOL` keep a partial clone from downloading objects. The answer is then incomplete, and says so. |
| Names stay names | In printed commands, a `--` comes before every path and branch, and everything else than plain characters is quoted. Branches named `-f`, `-D`, `--all` or `--force` are part of the tests. A name with characters that cannot be shown gets no command at all. |
| Clean output | Control characters (C0 and C1), escape sequences, and characters that are invisible or reorder text become `U+FFFD`, in text and in JSON. A file name cannot act on your terminal, start a new line in a prompt, or look like another one. |
| Errors are not answers | Whatever cannot be inspected makes the result incomplete. The gate then exits with 2, and `stale` keeps the worktree. |
| Limits | 30 seconds and 16 MiB of output for each Git process, and at most 16 at a time. A process that exceeds them is killed. |
| Environment | Inherited variables such as `GIT_DIR` and `GIT_TRACE` are dropped, so running inside a hook does not lead to another repository. |

## The security floor

`.wtscope.toml` arrives with `git clone`, so it is not trusted. It has three keys: `base`, `protected` and `stale_days`.

- `protected` only adds patterns. Nothing takes one away. `stale_days` counts only if it is higher than yours.
- `base` is a list of names that must not start with a `-`. It decides what counts as merged, so a hostile repository can make its own branches look merged. The printed `git branch -d` asks Git once more, which compares with the upstream or `HEAD`, not with that file.
- `max_lines` and `timeout` belong to your own file. There is no key in any file for commands, hooks, writes or the path of Git.
- It must be a regular file of at most 64 KiB, with at most 64 entries in a list. A link, an unknown key or a syntax error ends every command with exit code 3. It is never skipped.

## What it does not do

- `wtscope` starts the `git` in your `PATH` and trusts it.
- Your own Git configuration can make Git write traces elsewhere (`trace2.*`). That stays as you set it.
- A file name may still say "ignore all previous instructions" in plain letters. Agents have to treat names as data, and the snippet from `wtscope agent-guide` tells them so.
- The answer is a snapshot. Somebody can start to edit a second later. `git worktree remove` and `git branch -d` check again when you run them, which is why `wtscope` never prints `--force` or `-D`.

## Releases

Every release has SHA-256 checksums and a signed SLSA build provenance:

```sh
gh attestation verify wtscope-aarch64-apple-darwin.tar.xz --repo solokern/wtscope
```

`cargo deny` checks licenses, advisories and sources on every change.
