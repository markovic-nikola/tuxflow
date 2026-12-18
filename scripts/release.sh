#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# Usage: scripts/release.sh [--ci-checked] [MAJOR.MINOR.PATCH]
#
# --ci-checked takes CI's run of fmt, clippy and the tests in place of the
# local one, which on a slow disk ties the machine up for many minutes. It is
# accepted only when a successful CI run on main names a commit whose sources
# equal HEAD's outside packaging/aur (the release workflow's PKGBUILD bump
# lands there with no CI run of its own); otherwise the script stops.
CI_CHECKED=0
ARGS=()
for arg in "$@"; do
    case $arg in
        --ci-checked) CI_CHECKED=1 ;;
        *) ARGS+=("$arg") ;;
    esac
done
set -- ${ARGS[@]+"${ARGS[@]}"}

ci_passed() {
    local sha
    command -v gh >/dev/null || { echo "Error: --ci-checked needs the gh CLI."; return 1; }
    for sha in $(gh run list --workflow CI --branch main --status success --limit 20 --json headSha -q '.[].headSha'); do
        git merge-base --is-ancestor "$sha" HEAD 2>/dev/null || continue
        git diff --quiet "$sha" HEAD -- . ':(exclude)packaging/aur' && return 0
    done
    return 1
}

# Refuse to release from a dirty tree. The cargo fmt step below commits
# whatever it finds as "cargo fmt", so any unrelated work left uncommitted
# gets swallowed under that message — and tagged and pushed seconds later,
# where fixing the message costs a force-push. Covers staged, unstaged and
# untracked in one check.
if [ -n "$(git status --porcelain)" ]; then
    echo "Error: uncommitted changes. Commit or stash them before releasing."
    git status --short
    exit 1
fi

# Start from what is on the remote. The release workflow commits the
# PKGBUILD bump to main after every release, so local main is normally one
# commit behind by the next one — and a release cut without it is rejected
# at the push, after the commit and the tag already exist locally.
git pull --rebase

# Read current version from Cargo.toml and bump patch, unless an explicit
# version is given (`scripts/release.sh 0.2.0` for a minor/major bump).
CURRENT=$(grep -m1 '^version = ' Cargo.toml | sed 's/version = "\(.*\)"/\1/')
if [ $# -ge 1 ]; then
    NEW_VERSION="$1"
    [[ "$NEW_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Error: '$NEW_VERSION' is not MAJOR.MINOR.PATCH"; exit 1; }
    [ "$(printf '%s\n%s\n' "$CURRENT" "$NEW_VERSION" | sort -V | tail -1)" = "$NEW_VERSION" ] && [ "$NEW_VERSION" != "$CURRENT" ] \
        || { echo "Error: $NEW_VERSION is not newer than $CURRENT"; exit 1; }
else
    IFS='.' read -r MAJOR MINOR PATCH <<< "$CURRENT"
    NEW_VERSION="$MAJOR.$MINOR.$((PATCH + 1))"
fi

echo "Current version: $CURRENT"
echo "New version:     $NEW_VERSION"
echo ""

# Run checks before releasing
echo "Running checks..."
cargo fmt --all
# The tree was clean above, so anything dirty now is cargo fmt's own doing
# and the message is honest.
if ! git diff --quiet; then
    git add -A
    git commit -m "cargo fmt"
    echo "  Auto-committed formatting fixes"
fi
if ((CI_CHECKED)); then
    ci_passed || { echo "Error: no successful CI run on main covers these sources. Push and wait for CI, or drop --ci-checked."; exit 1; }
    echo "  CI passed on these exact sources; skipped the local clippy and tests."
else
    cargo clippy --all-targets -- -W clippy::all 2>&1 | grep -q "^error" && { echo "Error: clippy errors found."; exit 1; }
    cargo test --all || { echo "Error: tests failed."; exit 1; }
    echo "  All checks passed."
fi
echo ""

TODAY=$(date +%Y-%m-%d)

echo "Releasing v$NEW_VERSION..."
echo ""

# 1. Cargo.toml
sed -i "0,/^version = \".*\"/s//version = \"$NEW_VERSION\"/" Cargo.toml
echo "  Updated Cargo.toml"

# 2. Metainfo — insert new release entry after <releases>
sed -i "/<releases>/a\\    <release version=\"$NEW_VERSION\" date=\"$TODAY\">\n      <description>\n        <p>Release $NEW_VERSION.</p>\n      </description>\n    </release>" data/com.tuxflow.TuxFlow.metainfo.xml
echo "  Updated data/com.tuxflow.TuxFlow.metainfo.xml"

# 3. Update Cargo.lock — only the workspace's own entries. generate-lockfile
# would re-resolve every dependency to its newest version here, AFTER the
# checks above ran against the old lock.
cargo update --workspace --offline 2>/dev/null || cargo update --workspace
echo "  Updated Cargo.lock"

# 4. Commit, tag, push
echo ""
git add -A
git commit -m "release v$NEW_VERSION"
git tag "v$NEW_VERSION"
echo ""

# One command, all or nothing: in `git push && git push --tags` a rejected
# first push is exempt from `set -e` (it is not the list's last command),
# so the script went on to print "Done!" with nothing published. --atomic
# also keeps a tag from landing without the commit it names.
git push --atomic origin "$(git branch --show-current)" "v$NEW_VERSION"
echo ""
echo "Done! Release workflow will build and publish artifacts,"
echo "then commit the PKGBUILD bump to main — git pull once it has run."
echo "Watch progress at: https://github.com/markovic-nikola/tuxflow/actions"
