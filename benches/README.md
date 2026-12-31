# Benchmark

`benches/run.sh` prints the tables in the main README. It takes about a minute and needs `perl` and no network.

## Repository

The script builds three repositories with 1, 4 and 12 worktrees in the temporary folder. Each has 2,000 files of 40 lines in 100 folders. Every linked worktree has a branch with one commit, one uncommitted edit, and one file that all of them have changed in their own way. `FILES=20000` makes a larger one.

After that, it waits for a second and refreshes every index. Otherwise Git would read each file again on every run, because it is as young as the index, and that would hide everything else.

## Method

- **Sequential `git` script** is [`sequential.sh`](sequential.sh): `git status`, `git rev-list --count` and `git diff --name-only` in one worktree after the other, then `sort | uniq -d`. That is the least a script has to ask to know what `wtscope overview` prints. It does not notice identical changes, squash merges or errors.
- **`wt list`** and **`git gtr list`** are timed if they are in `PATH`. They answer a different question: they show the state of each worktree, but not which files collide. `wt list` also compares with the remote.
- The commands take turns, 30 rounds after one that only fills the caches. The table has the median and, in parentheses, the best time. Both include the start of the process. The speed compares the best times, because other programs on the machine disturb them least.
- The settings of the machine are left out: no global or system configuration of Git, and an empty home folder.
- Measure on a quiet machine. Under load, the median of the sequential script grows more than that of `wtscope`, which looks good and means nothing.

## What to expect

Nearly all of the time is spent on starting `git`, which takes about 4 ms on macOS and below 1 ms on Linux. `wtscope` starts one per worktree, plus about nine for the repository, and runs them in parallel. So the gain grows with the number of worktrees and cores.
