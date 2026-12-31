#!/bin/sh
# What a script has to ask Git to know what `wtscope overview` prints: the changes, the distance to
# the base and the committed files of every worktree, and then the files that occur twice.
set -eu
base=main
git worktree list --porcelain | sed -n 's/^worktree //p' | while IFS= read -r worktree; do
    git -C "$worktree" status --porcelain | cut -c4-
    git -C "$worktree" rev-list --left-right --count "$base...HEAD" >&2
    git -C "$worktree" diff --name-only "$base...HEAD"
done | sort | uniq -d
