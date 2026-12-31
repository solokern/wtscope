#!/usr/bin/env bash
# Rules that no compiler checks: nothing personal in the repository, short files, and copies that
# are the same as their original. CI runs this, and so should you before a commit.
#
# PRIVATE_TERMS may hold more words to look for, separated by `|`. They are matched in any letter
# case and never printed, so the list itself can stay out of the repository.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "$0")/.."

failed=0
fail() {
    printf 'hygiene: %s\n' "$1" >&2
    [ -z "${2-}" ] || printf '%s\n' "$2" | cut -c1-200 | sed 's/^/    /' >&2
    failed=1
}

# Tracked and new files, without what .gitignore covers.
files=()
while IFS= read -r -d '' file; do
    if [ -L "$file" ]; then
        fail "$file is a link, and links do not survive every checkout"
    elif [ -f "$file" ]; then
        files+=("$file")
    fi
done < <(git ls-files -z --cached --others --exclude-standard)
[ "${#files[@]}" -gt 0 ] || fail "found no files to check"

# forbid <what> <pattern> [<allowed>]
forbid() {
    local found
    found=$(grep -InoE -e "$2" -- "${files[@]}" /dev/null || true)
    if [ -n "${3-}" ]; then found=$(printf '%s\n' "$found" | grep -vE -e "$3" || true); fi
    [ -z "$found" ] || fail "$1" "$found"
}
# `linuxbrew` and `axo.dev` are in the release workflow that `dist generate` writes, and `git@` is how
# everybody logs in to these two servers.
forbid "home folder of a real user" '/(Users|home)/[A-Za-z0-9._-]+' ':/home/linuxbrew$'
forbid "temporary folder of a real machine" '/var/folders/[a-z0-9]|/private/(tmp|var)/[a-z]'
forbid "email address" '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}' \
    '(@example\.com|:git@(ssh\.)?git(hub|lab)\.com|:375925959\+solokern@users\.noreply\.github\.com|:admin\+bot@axo\.dev)$'
forbid "credential" \
    '-----BEGIN [A-Z ]*PRIVATE KEY|\b(gh[pousr]_|github_pat_|AKIA|xox[abp]-)[A-Za-z0-9_-]{16,}'
if [ -n "${PRIVATE_TERMS-}" ]; then
    # Names of files only: a private word does not belong in a public log either.
    terms=$(grep -IilE -e "$PRIVATE_TERMS" -- "${files[@]}" /dev/null || true)
    [ -z "$terms" ] || fail "private words" "$terms"
fi

for file in "${files[@]}"; do
    case $file in *.rs) ;; *) continue ;; esac
    lines=$(wc -l < "$file")
    [ "$lines" -le 500 ] || fail "$file has $((lines)) lines, the limit is 500"
done

for crate in crates/wtscope-core/src/lib.rs crates/wtscope-cli/src/main.rs; do
    grep -qxF -e '#![forbid(unsafe_code)]' -- "$crate" || fail "$crate must forbid unsafe code"
done

cmp -s -- crates/wtscope-cli/assets/v1.output.schema.json schemas/v1.output.schema.json ||
    fail "schemas/v1.output.schema.json differs from the schema that wtscope prints"

for crate in crates/*/; do
    for license in LICENSE-MIT LICENSE-APACHE; do
        cmp -s -- "$license" "$crate$license" || fail "$crate$license must be a copy of $license"
    done
done

[ "$failed" = 0 ] && echo "hygiene: ${#files[@]} files, all good"
exit "$failed"
