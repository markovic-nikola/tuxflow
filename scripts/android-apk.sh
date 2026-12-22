#!/usr/bin/env bash
# Which APK a release carries: a new one, or the last one again.
#
#   scripts/android-apk.sh <version being released> < published APK versions
#
# Prints `build` when the phone app changed since its newest published APK
# older than this release (or none was published), else `reuse <version>`.
# The app then updates only for a release that changed it, while every release
# still carries an APK: the updater reads the latest release alone, and a
# device that skipped the one with the change must still find it there.
#
# An APK's version is the release it was BUILT in (the build reads the root
# Cargo.toml), so v<version> is the source it came from.
set -euo pipefail

VERSION="$1"
cd "$(dirname "$0")/.."

# Newest first, and older than this release: a re-run of an old release must
# not pick up an APK published after it.
LAST=$({ grep -xE '[0-9]+\.[0-9]+\.[0-9]+' || true; } | grep -vxF "$VERSION" \
    | while read -r v; do
        [ "$(printf '%s\n%s\n' "$v" "$VERSION" | sort -V | head -1)" = "$v" ] && echo "$v" || true
    done | sort -V | tail -1) || true
if [ -z "$LAST" ]; then
    echo build
    exit 0
fi

# What the app is made from: android/ without its unit tests, and the desktop
# files its Gradle build reads, taken from the "../<path>" literals there so
# a file added to the build is watched too. Cargo.toml is only the version.
BUILD=android/app/build.gradle.kts
mapfile -t SHARED < <(grep -oE '"\.\./[^"]+"' "$BUILD" | sed 's|^"\.\./||; s|"$||' | grep -vx 'Cargo.toml')
[ ${#SHARED[@]} -gt 0 ] || { echo "Error: no desktop files found in $BUILD" >&2; exit 1; }
for f in "${SHARED[@]}"; do
    [ -e "$f" ] || { echo "Error: $BUILD reads $f, which does not exist" >&2; exit 1; }
done

# CI's checkout is shallow, without the tag.
git rev-parse -q --verify "refs/tags/v$LAST" >/dev/null \
    || git fetch -q --depth=1 origin "refs/tags/v$LAST:refs/tags/v$LAST"

status=0
git diff --quiet "refs/tags/v$LAST" HEAD -- android ':(exclude,glob)android/*/src/test/**' "${SHARED[@]}" || status=$?
case $status in
    0) echo "reuse $LAST" ;;
    1) echo build ;;
    *) exit "$status" ;;
esac
