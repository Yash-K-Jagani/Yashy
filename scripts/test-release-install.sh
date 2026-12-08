#!/usr/bin/env sh
# Install a published (or dry-release) archive the way a user does: the archive
# carries its own installer, so this test runs that installer rather than the
# checkout's. That is what makes it stable across releases: a later checkout may
# rename the binary or change the prefix layout, and the published release still
# has to install with the installer it shipped.
#
# This is the Install matrix's test. The current installer's own behaviour
# (checksum failures, PATH edits, uninstall) stays with scripts/test-install.sh,
# which ci.yml and the release dry run drive.
#
# Usage:
#   sh scripts/test-release-install.sh --archive <archive> [--checksums <file>]

set -eu

die() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

ok() {
    printf 'ok - %s\n' "$*"
}

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
archive=""
checksums=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --archive)
            [ "$#" -ge 2 ] || die "--archive needs a value"
            archive=$2
            shift 2
            ;;
        --checksums)
            [ "$#" -ge 2 ] || die "--checksums needs a value"
            checksums=$2
            shift 2
            ;;
        -h|--help)
            printf '%s\n' "usage: sh scripts/test-release-install.sh --archive <archive> [--checksums <file>]"
            exit 0
            ;;
        *)
            die "unknown argument: $1"
            ;;
    esac
done

[ -n "$archive" ] || die "--archive is required"
[ -f "$archive" ] || die "no archive at $archive"

tmp=$(mktemp -d "${TMPDIR:-/tmp}/yashy-release-install.XXXXXX")
cleanup() {
    rm -rf "$tmp"
}
trap cleanup 0 1 2 15

# The archive is a published artifact, so its checksum is worth checking first:
# a corrupted download must not be diagnosed as a broken installer.
if [ -n "$checksums" ]; then
    [ -f "$checksums" ] || die "no checksum file at $checksums"
    name=$(basename -- "$archive")
    expected=$(tr -d '\r' < "$checksums" |
        awk -v name="$name" '$2 == name { print $1; exit }' |
        tr 'A-F' 'a-f')
    [ -n "$expected" ] || die "no checksum for $name in $checksums"
    if command -v sha256sum >/dev/null 2>&1; then
        actual=$(sha256sum "$archive" | awk '{ print $1 }')
    else
        actual=$(shasum -a 256 "$archive" | awk '{ print $1 }')
    fi
    [ "$expected" = "$actual" ] ||
        die "checksum mismatch for $name: expected $expected, got $actual"
    ok "the archive matches its published checksum"
fi

extract="$tmp/extract"
mkdir -p "$extract"
case "$archive" in
    *.zip) unzip -q "$archive" -d "$extract" || die "cannot extract $archive" ;;
    *) tar -xzf "$archive" -C "$extract" || die "cannot extract $archive" ;;
esac

stage=""
for candidate in "$extract"/*; do
    if [ -d "$candidate" ] && [ -f "$candidate/install.sh" ]; then
        stage=$candidate
        break
    fi
done
[ -n "$stage" ] || die "the archive has no package directory with an install.sh"

home="$tmp/home"
prefix="$tmp/prefix"
mkdir -p "$home"

# --no-doctor keeps this test of installation independent of the toolchain
# probe: doctor is asserted below, with the prefix on PATH, where it belongs.
HOME="$home" sh "$stage/install.sh" --prefix "$prefix" --no-path --no-doctor \
    >"$tmp/install.log" 2>&1 || {
    cat "$tmp/install.log" >&2
    die "the release's installer failed"
}
grep -q "Installed Yashy" "$tmp/install.log" ||
    die "the release's installer did not report success"

# Releases before the compiler was renamed ship `bin/yashy`; current ones ship
# `bin/yashyc`. The test asks the prefix, not a constant, so it does not need a
# new script for every rename.
compiler=""
for candidate in "$prefix/bin/yashyc" "$prefix/bin/yashy"; do
    if [ -x "$candidate" ]; then
        compiler=$candidate
        break
    fi
done
[ -n "$compiler" ] ||
    die "the installer created no compiler under $prefix/bin"
ok "the release's installer wrote $compiler"

PATH="$(dirname -- "$compiler"):$PATH" "$compiler" doctor >/dev/null ||
    die "doctor failed after a release install"
ok "doctor passes after a release install"

demo="$tmp/demo"
"$compiler" init "$demo" >/dev/null || die "init failed"
(
    cd "$demo" &&
        "$compiler" run main.ya >/dev/null &&
        "$compiler" test >/dev/null
) || die "the installed compiler could not build and test the first project"
ok "the installed compiler builds and tests the first project"

HOME="$home" sh "$stage/install.sh" --uninstall --prefix "$prefix" --no-path \
    >"$tmp/uninstall.log" 2>&1 || {
    cat "$tmp/uninstall.log" >&2
    die "the release's installer could not uninstall"
}
[ ! -e "$prefix/bin/yashyc" ] && [ ! -e "$prefix/bin/yashy" ] ||
    die "uninstall left the compiler binary behind"
ok "the release's installer uninstalls"

printf '\nall release installer tests passed\n'
