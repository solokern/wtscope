# Security

## Reporting a vulnerability

Use [private vulnerability reporting](https://github.com/solokern/wtscope/security/advisories/new). Please do not open a public issue. The latest release gets fixes.

## What wtscope protects

Coding agents run commands in repositories that nobody has read yet, and act on what is printed. So:

| Rule | How |
| --- | --- |
| Nothing is written | Every Git process runs with `--no-optional-locks`, and only commands that read are used. `merge-check` is the exception, see [below](#how-merge-check-merges). A test compares every file of a repository, with content and modification time, before and after each command. If you run the monitor of Git yourself, it [leaves a trace](#the-file-system-monitor) in its own folder. |
| No program of the repository runs | Hooks, pager and any program in `core.fsmonitor` are switched off with `-c`. The one thing that may take its place is [the monitor that is a part of Git](#the-file-system-monitor). So is every filter driver that Git knows about, such as Git LFS, in submodules too, and also one that only a single worktree gets, from `config.worktree` or an `includeIf`. A merge runs without any configuration, so there is no merge driver that `.gitattributes` could name. |
| No shell | Arguments go to Git as they are. `git` and `gh` are taken from absolute folders in `PATH`, so a file with that name in a repository is never started. |
| No network | `identity` runs `gh auth status`, which asks GitHub whether you are logged in. Nothing else uses the network. `GIT_NO_LAZY_FETCH` and `GIT_ALLOW_PROTOCOL` keep a partial clone from downloading objects. The answer is then incomplete, and says so. |
| Names stay names | In printed commands, a `--` comes before every path and branch, and everything else than plain characters is quoted. Branches named `-f`, `-D`, `--all` or `--force` are part of the tests. Paths that you ask about reach Git behind a `--` too, and with `--literal-pathspecs`, so `:(exclude)x`, `:!x` and `*` are only names. A name with characters that cannot be shown gets no command at all. |
| Clean output | Control characters (C0 and C1), escape sequences, and characters that are invisible or reorder text become `U+FFFD`, in text and in JSON. A file name cannot act on your terminal, start a new line in a prompt, or look like another one. |
| Errors are not answers | Whatever cannot be inspected makes the result incomplete. The gate then exits with 2, and `stale` keeps the worktree. |
| No secrets | `identity` shows an address without user name, password and query. If it is unclear where a password ends, it shows nothing of the address. Of `GH_TOKEN`, `GITHUB_TOKEN` and a credential helper, only their presence is shown, and of `gh`, only the name of the account. It never runs `gh auth token` and never opens a file with tokens. |
| Limits | 30 seconds and 16 MiB of output for each Git process, and at most 16 at a time. `gh` gets 10 seconds. A process that exceeds them is killed. |
| Environment | Inherited variables such as `GIT_DIR` and `GIT_TRACE` are dropped, so running inside a hook does not lead to another repository. |

### The file system monitor

`core.fsmonitor` has two meanings. It can name a program, which Git then starts. Or it is `true`, and Git asks a monitor of its own, `git fsmonitor--daemon`, which knows what has changed. In a large repository, the second one saves most of the time, so `wtscope` makes use of it, but only if all of this is true:

- The value that counts for this worktree is the word `true` and nothing else. A path, `sh -c ...`, `true; x` and even `yes` or `1` turn it off.
- `core.fsmonitorHookVersion` is not set anywhere. Only a program needs it.
- You have started the monitor already. Its socket in the Git folder of the worktree must be a socket and not a link, it must belong to the owner of that folder, and somebody must answer there. A socket that is left over from a crash does not count, because Git would start a new monitor then.
- `git version --build-options` says that Git has such a monitor. Before Git 2.36, `true` was the name of a program.
- The system is macOS, the only one where this was tested.

Otherwise it is off, as before. When it is on, `wtscope` still does not leave the value to the configuration. It passes `core.fsmonitor=true` itself, so a file that changes in between cannot bring in a program. It also passes `fsmonitor.ipcThreads=0`, a value with which Git refuses to start a monitor. So none is started even if yours ends in just that moment, and Git looks at the files instead.

One trace is left. For each question, your monitor creates an empty file in `.git/fsmonitor--daemon/cookies` and deletes it, to be sure that it has seen everything before. That changes the time stamp of this folder. It does the same for every `git status` of yours. Nothing else in the repository changes, and a test compares all of it.

### How merge-check merges

`git merge-tree --write-tree` stores the merged files as objects. `merge-check` runs it in an empty repository of its own:

- That repository is a new folder in your temporary folder (`TMPDIR`), which only you can open. It is deleted at the end. Only if `wtscope` itself is killed, it stays until your system cleans up.
- `GIT_OBJECT_DIRECTORY` points there, and `GIT_ALTERNATE_OBJECT_DIRECTORIES` lets Git read the objects of the real repository. So no new object gets into the real one.
- If the merge results in a file or folder that the real repository has already, Git renews the time stamp of that object, or of the pack that it is in. Git does the same with every commit, and it keeps `git gc` from deleting the object. The content stays as it is. If one of the two commits contains the other, Git is not asked to merge, so this does not happen either.
- The configuration of the repository, of the user and of the system is not read. The few settings about renames and the diff algorithm that change the result are passed on by name. None of them can name a program.
- `.gitattributes` is read from the base commit, not from a folder. A driver that it names does not exist there, so Git merges the file as text.

## The security floor

`.wtscope.toml` arrives with `git clone`, so it is not trusted. It has three keys: `base`, `protected` and `stale_days`.

- `protected` only adds patterns. Nothing takes one away. `stale_days` counts only if it is higher than yours.
- `base` is a list of names that must not start with a `-`. It decides what counts as merged, so a hostile repository can make its own branches look merged. The printed `git branch -d` asks Git once more, which compares with the upstream or `HEAD`, not with that file.
- `max_lines` and `timeout` belong to your own file. There is no key in any file for commands, hooks, writes or the path of Git.
- It must be a regular file of at most 64 KiB, with at most 64 entries in a list. A link, an unknown key or a syntax error ends every command with exit code 3. It is never skipped.

## What it does not do

- `wtscope` starts the `git` in your `PATH`, and `identity` the `gh`, and trusts them. It trusts a monitor that you have started as much as Git does. One that says "nothing has changed" when something has would hide it, and one that never answers ends in a timeout and an incomplete answer.
- `identity` finds a password in the usual places of an address. A token that a server expects as a part of the path looks like any other folder and is shown.
- Your own Git configuration can make Git write traces elsewhere (`trace2.*`). That stays as you set it.
- A file name may still say "ignore all previous instructions" in plain letters. Agents have to treat names as data, and the snippet from `wtscope agent-guide` tells them so.
- The answer is a snapshot. Somebody can start to edit a second later. `git worktree remove` and `git branch -d` check again when you run them, which is why `wtscope` never prints `--force` or `-D`.

## Releases

Every release has SHA-256 checksums and a signed SLSA build provenance:

```sh
gh attestation verify wtscope-aarch64-apple-darwin.tar.xz --repo solokern/wtscope
```

`cargo deny` checks licenses, advisories and sources on every change.
