#!/bin/sh
# Installs the packages from dist/ in clean containers and starts the program.
set -eu

dist=$(cd "$(dirname "$0")/.." && pwd)/dist
engine=${ENGINE:-podman}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$dist/../crates/gotibell-kde/Cargo.toml")

usage() {
    cat <<USAGE
Installs each package from dist/ in a clean system, starts the program without
a screen, and removes the package again. Needs network for the dependencies.

Usage: packaging/test.sh [SYSTEM...]

Systems (default: all of them): fedora debian ubuntu arch
Uses Podman, or Docker with ENGINE=docker.

Exit codes: 0 all passed, 1 a check failed, 2 wrong usage
USAGE
}

# Runs in the container after the install.
# shellcheck disable=SC2016 # The container's shell expands the variables.
check='
    gotibell-kde --version
    if ldd /usr/bin/gotibell-kde | grep "not found"; then exit 1; fi
    desktop-file-validate /usr/share/applications/io.github.reanz1.gotibell.desktop
    icons=/usr/share/icons/hicolor/scalable/apps/io.github.reanz1.gotibell
    test -s "$icons.svg"
    # Six shapes, each in colour or plain, with and without the unread mark.
    test "$(ls "$icons"-tray-*.svg | wc -l)" = 24
    # The first start opens the window. It must still run after 8 seconds and
    # must not report missing QML modules or QML errors.
    code=0
    QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 \
        dbus-run-session -- timeout 8 gotibell-kde > /tmp/log 2>&1 || code=$?
    if [ "$code" != 124 ] ||
        grep -E "qrc:|is not installed|QQmlApplicationEngine" /tmp/log; then
        echo "the program did not start correctly (exit $code):"
        cat /tmp/log
        exit 1
    fi
'
gone='test ! -e /usr/bin/gotibell-kde
    test ! -e /usr/share/applications/io.github.reanz1.gotibell.desktop
    echo "PASS"'

# try SYSTEM IMAGE INSTALL REMOVE
try() {
    log=$("$engine" run --rm --security-opt label=disable -v "$dist:/dist:ro" "$2" \
        sh -euc "{ $3
        } > /tmp/install 2>&1 || { tail -n 30 /tmp/install; exit 1; }
        $check
        $4 > /dev/null 2>&1
        $gone" 2>&1) && result=0 || result=1
    printf '== %s\n%s\n' "$1" "$log"
    return "$result"
}

test_fedora() {
    try fedora registry.fedoraproject.org/fedora:44 \
        "dnf -y --setopt=install_weak_deps=False install /dist/gotibell-kde-$version-*.rpm dbus-daemon desktop-file-utils" \
        'dnf -y remove gotibell-kde'
}

apt_install="export DEBIAN_FRONTEND=noninteractive
    touch /etc/inputrc
    apt-get update
    apt-get install -y --no-install-recommends /dist/gotibell-kde_$version-*.deb dbus desktop-file-utils"

test_debian() {
    try debian docker.io/library/debian:trixie "$apt_install" 'apt-get remove -y gotibell-kde'
}

test_ubuntu() {
    try ubuntu docker.io/library/ubuntu:26.04 "$apt_install" 'apt-get remove -y gotibell-kde'
}

test_arch() {
    try arch docker.io/library/archlinux:latest \
        "pacman -Syu --noconfirm --disable-download-timeout desktop-file-utils
        pacman -U --noconfirm --disable-download-timeout /dist/gotibell-kde-$version-*.pkg.tar.zst" \
        'pacman -R --noconfirm gotibell-kde'
}

case ${1:-} in
    -h | --help) usage; exit 0 ;;
esac
[ $# -gt 0 ] || set -- fedora debian ubuntu arch
for system; do
    case $system in
        fedora | debian | ubuntu | arch) ;;
        *) echo "test.sh: unknown system: $system (see --help)" >&2; exit 2 ;;
    esac
done
status=0
for system; do
    "test_$system" || { echo "FAIL"; status=1; }
done
exit $status
