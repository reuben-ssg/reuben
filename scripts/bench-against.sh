#!/usr/bin/env bash
# Compares this checkout's `build` bench with a release's: saves the tag's numbers as a criterion baseline,
# then runs the bench here against it.
# Usage: scripts/bench-against.sh [--taxonomies <tags>,<categories>] <tag>   (for example v0.5.0)
# --taxonomies adds a 10,000-page site whose pages carry that many tags and categories, such as 500,20, to this
# checkout's run only: a release before 0.9 can't build it, so it runs with no baseline.
set -euo pipefail

usage() {
    echo "usage: $0 [--taxonomies <tags>,<categories>] <tag>" >&2
    exit 2
}
taxonomies=
if [ "${1:-}" = --taxonomies ]; then
    [ "$#" -ge 2 ] || usage
    taxonomies=$2
    shift 2
    if ! [[ $taxonomies =~ ^[0-9]+,[0-9]+$ ]]; then
        echo "error: --taxonomies takes <tags>,<categories>, such as 500,20" >&2
        exit 2
    fi
fi
[ "$#" -eq 1 ] || usage
tag=$1
here=$(git rev-parse --show-toplevel)
cd "$here"

if ! git rev-parse --verify --quiet "refs/tags/$tag^{commit}" >/dev/null; then
    echo "error: no tag named $tag" >&2
    exit 1
fi

cat >&2 <<'MSG'
Benchmark conditions: a dedicated Linux machine with no other heavy work or builds running,
and the CPU frequency governor set to performance for the run and back to powersave afterwards.
MSG

work=$(mktemp -d)
trap 'git worktree remove --force "$work/tag" >/dev/null 2>&1 || true; git worktree prune >/dev/null 2>&1 || true; rm -rf "$work"' EXIT

# The tag builds in its own target folder: an unreleased branch shares the tag's version number, so in one shared
# folder cargo would take the tag's build as up to date and bench the tag twice. Both runs share criterion's folder,
# which holds the baseline.
export CRITERION_HOME="$here/target/criterion"
git worktree add --detach "$work/tag" "$tag"
(cd "$work/tag" && env -u REUBEN_BENCH_TAXONOMIES CARGO_TARGET_DIR="$here/target/bench-$tag" cargo bench -p reuben-core --bench build -- --save-baseline "$tag")
git worktree remove --force "$work/tag"

if [ -n "$taxonomies" ]; then
    # Lenient, so the tagged case, which has no baseline, runs beside the compared ones.
    REUBEN_BENCH_TAXONOMIES=$taxonomies cargo bench -p reuben-core --bench build -- --baseline-lenient "$tag"
else
    env -u REUBEN_BENCH_TAXONOMIES cargo bench -p reuben-core --bench build -- --baseline "$tag"
fi
