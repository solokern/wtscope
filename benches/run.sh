#!/usr/bin/env bash
# Measures wtscope against a script that asks Git the same questions one after the other.
# Prints Markdown. Takes about a minute, needs perl and no network. See benches/README.md.
#
#   benches/run.sh                  build a release binary and measure it
#   WTSCOPE=/path/to/wtscope ...    measure this one instead
#   RUNS=50 FILES=20000 ...         more rounds (30), a larger repository (2000 files)
#
# If `wt` (worktrunk) or `git-gtr` (git-worktree-runner) are in PATH, their lists are timed too.
set -euo pipefail
export LC_ALL=C
case ${WTSCOPE-} in '' | /*) ;; *) WTSCOPE=$PWD/$WTSCOPE ;; esac
cd "$(dirname "$0")/.."

runs=${RUNS:-30}
files=${FILES:-2000}
if [ -z "${WTSCOPE-}" ]; then
    cargo build --release --locked --quiet
    WTSCOPE=$PWD/target/release/wtscope
fi
sequential=$PWD/benches/sequential.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/wtscope-bench.XXXXXX")
trap 'rm -rf "$out"' EXIT

# Nobody's own settings, and commits that are the same on every machine.
export HOME=$out GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=$out/gitconfig
unset XDG_CONFIG_HOME GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
git config --file "$out/gitconfig" user.name bench
git config --file "$out/gitconfig" user.email bench@example.com
git config --file "$out/gitconfig" init.defaultBranch main

# repository <folder> <worktrees>: each linked worktree has a commit and an edit, and one file
# that all of them have changed in their own way.
repository() {
    local i worktree
    mkdir -p "$1/main"
    git -C "$1/main" init -q
    (cd "$1/main" && perl -e 'for my $i (0 .. $ARGV[0] - 1) {
        my $dir = "src/" . int($i / 20);
        mkdir "src"; mkdir $dir;
        open my $file, ">", "$dir/$i.txt" or die $!;
        print $file "line $_ of file $i\n" for 1 .. 40;
    }' "$files")
    git -C "$1/main" add .
    git -C "$1/main" commit -q -m first
    for ((i = 1; i < $2; i++)); do
        worktree=$1/task-$i
        git -C "$1/main" worktree add -q -b "task-$i" "$worktree"
        echo "task $i" > "$worktree/src/0/$i.txt"
        echo "task $i" > "$worktree/src/0/0.txt"
        git -C "$worktree" commit -q -a -m "task $i"
        echo "edit $i" >> "$worktree/src/0/19.txt"
    done
}

# Git reads every file again that is as young as its index, so let them age and tell it.
settle() {
    local worktree
    sleep 1.1
    for worktree in "$out"/*/*/; do
        touch "$(git -C "$worktree" rev-parse --path-format=absolute --git-path index)"
        git -C "$worktree" status > "$out/ignored-output"
    done
}

# times <command>...: the median and the best time of each in ms. They take turns, so that a busy
# moment does not hit only one of them.
times() {
    perl -MTime::HiRes=time -MPOSIX=dup2 -e '
        my ($runs, @commands) = @ARGV;
        my @times;
        for my $round (0 .. $runs) {
            for my $i (0 .. $#commands) {
                my $start = time;
                my $pid = fork // die $!;
                if (!$pid) {
                    open my $null, ">", "/dev/null" or die $!;
                    dup2(fileno $null, 1);
                    dup2(fileno $null, 2);
                    exec split / /, $commands[$i] or die $!;
                }
                waitpid $pid, 0;
                die "failed: $commands[$i]\n" if $?;
                # The first round only fills the caches.
                push @{ $times[$i] }, 1000 * (time - $start) if $round;
            }
        }
        for (@times) {
            my @sorted = sort { $a <=> $b } @$_;
            printf "%.1f %.1f\n", $sorted[@sorted / 2], $sorted[0];
        }' "$runs" "$@"
}

peak_rss() {
    case $(uname) in
    Darwin) /usr/bin/time -l "$@" 2>&1 > /dev/null | awk '/maximum resident/ { printf "%.1f MB", $1 / 1048576 }' ;;
    *) if [ -x /usr/bin/time ]; then
        /usr/bin/time -f 'rss %M' "$@" 2>&1 > /dev/null | awk '/^rss/ { printf "%.1f MB", $2 / 1024 }'
    else printf 'not measured'; fi ;;
    esac
}

sizes=(1 4 12)
for n in "${sizes[@]}"; do repository "$out/$n" "$n"; done
settle

names=("Sequential \`git\` script" "\`wtscope overview\`" "\`wtscope overlaps\`" "\`wtscope stale\`")
commands=("sh $sequential" "$WTSCOPE overview" "$WTSCOPE overlaps" "$WTSCOPE stale")
if command -v wt > /dev/null; then
    names+=("\`wt list\` ($(wt --version))")
    commands+=("$(command -v wt) list")
fi
if command -v git-gtr > /dev/null; then
    names+=("\`git gtr list\` ($(git-gtr version | tail -1))")
    commands+=("$(command -v git-gtr) list --porcelain")
fi

for n in "${sizes[@]}"; do
    (cd "$out/$n/main" && times "${commands[@]}") > "$out/times-$n"
done

echo "| Median (best) of $runs runs | 1 worktree | 4 worktrees | 12 worktrees | Speed at 12 |"
echo "| --- | ---: | ---: | ---: | ---: |"
# By the best times, because other programs on the machine disturb them least.
script=$(awk 'NR == 1 { print $2 }' "$out/times-12")
for i in "${!names[@]}"; do
    printf '| %s |' "${names[$i]}"
    for n in "${sizes[@]}"; do
        awk -v i="$i" 'NR == i + 1 { printf " %s ms (%s) |", $1, $2 }' "$out/times-$n"
    done
    awk -v i="$i" -v script="$script" 'NR == i + 1 { printf " %.1fx |\n", script / $2 }' "$out/times-12"
done
echo
cd "$out/12/main"
echo "- Repository: $files files. Each linked worktree has one commit, one edit and one file that all have changed."
echo "- Largest process of \`wtscope overview\` with 12 worktrees, \`git\` included: $(peak_rss "$WTSCOPE" overview)"
echo "- Binary: $(wc -c < "$WTSCOPE" | awk '{ printf "%.0f KB", $1 / 1024 }'), $("$WTSCOPE" --version), $(git --version), $(uname -sm)"
