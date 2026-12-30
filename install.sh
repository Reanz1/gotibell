#!/bin/sh
# Installs or removes Gotibell for KDE. Packages call it with --destdir.
set -eu

app_id=io.github.reanz1.gotibell
root=$(cd "$(dirname "$0")" && pwd)
prefix="${HOME:-}/.local"
destdir=
binary="$root/target/release/gotibell-kde"
action=install
dry_run=no

usage() {
    cat <<USAGE
Installs Gotibell for KDE. Build it first: cargo build --release

Usage: ./install.sh [OPTIONS]

Options:
  --prefix DIR   Install below DIR (default: ~/.local)
  --destdir DIR  Put DIR in front of every path, for building packages
  --binary FILE  Program to install (default: target/release/gotibell-kde)
  --uninstall    Remove the installed files; settings are kept
  --dry-run      Show what would happen without changing anything
  -h, --help     Show this help

Exit codes: 0 success, 1 error, 2 wrong usage
USAGE
}

fail() {
    echo "install.sh: $2" >&2
    exit "$1"
}

while [ $# -gt 0 ]; do
    case $1 in
        --prefix | --destdir | --binary)
            [ $# -ge 2 ] || fail 2 "$1 needs a value"
            case $1 in
                --prefix) prefix=$2 ;;
                --destdir) destdir=$2 ;;
                --binary) binary=$2 ;;
            esac
            shift
            ;;
        --uninstall) action=uninstall ;;
        --dry-run) dry_run=yes ;;
        -h | --help) usage; exit 0 ;;
        *) fail 2 "unknown option: $1 (see --help)" ;;
    esac
    shift
done

case $prefix in
    /*) ;;
    *) fail 2 "--prefix must be an absolute path" ;;
esac

run() {
    if [ "$dry_run" = yes ]; then
        echo "$*"
    else
        "$@"
    fi
}

# put MODE SOURCE TARGET: installs the file, or removes it with --uninstall.
put() {
    if [ "$action" = uninstall ]; then
        run rm -f "$destdir$prefix/$3"
    else
        run install -Dm"$1" "$2" "$destdir$prefix/$3"
    fi
}

if [ "$action" = install ] && [ "$dry_run" = no ] && [ ! -x "$binary" ]; then
    fail 1 "$binary not found; run: cargo build --release"
fi

icons=share/icons/hicolor
put 755 "$binary" bin/gotibell-kde
put 644 "$root/data/$app_id.desktop" "share/applications/$app_id.desktop"
for icon in "$root/data/icons/hicolor/scalable/apps/$app_id"*.svg; do
    put 644 "$icon" "$icons/scalable/apps/${icon##*/}"
done
put 644 "$root/data/$app_id.metainfo.xml" "share/metainfo/$app_id.metainfo.xml"
put 644 "$root/LICENSE" share/licenses/gotibell-kde/LICENSE
# Only the source archive made by packaging/build.sh has this file.
if [ "$action" = uninstall ] || [ -e "$root/THIRD-PARTY-LICENSES" ]; then
    put 644 "$root/THIRD-PARTY-LICENSES" share/licenses/gotibell-kde/THIRD-PARTY-LICENSES
fi

# Desktop sessions often lack ~/.local/bin in PATH, so name the full path there.
desktop_target="$destdir$prefix/share/applications/$app_id.desktop"
if [ "$action" = install ] && [ "$dry_run" = no ]; then
    case $prefix in
        /usr | /usr/local | /app) ;;
        *[!A-Za-z0-9/._-]*) echo "Note: add $prefix/bin to PATH so that the app menu entry works." >&2 ;;
        *) sed -i "s|^Exec=|Exec=$prefix/bin/|" "$desktop_target" ;;
    esac
fi

if [ "$dry_run" = no ]; then
    echo "$action: done in $destdir$prefix" >&2
fi
