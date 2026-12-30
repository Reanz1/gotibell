#!/bin/sh
# Builds the Gotibell packages in containers and puts them in dist/.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
dist="$root/dist"
engine=${ENGINE:-podman}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/crates/gotibell-kde/Cargo.toml")
source="gotibell-$version.tar.xz"

usage() {
    cat <<USAGE
Builds the Gotibell packages and puts them in dist/.

Usage: packaging/build.sh [TARGET...]

Targets (default: all of them):
  source   Source archive that includes the Rust dependencies
  rpm      Package for Fedora 44
  deb      Package for Debian 13 and later, and Ubuntu 26.04 and later
  arch     Package for Arch Linux
  flatpak  Bundle for any distribution

Every target uses the source archive and makes it when it is missing. Make it
again with the source target after you change the code.

rpm, deb and arch need Podman, or Docker with ENGINE=docker. flatpak needs
Flatpak with org.flatpak.Builder; it installs the KDE SDK from Flathub.

Set JOBS to limit the parallel jobs of the rpm, deb and arch builds.

Exit codes: 0 success, 1 error, 2 wrong usage
USAGE
}

fail() {
    echo "build.sh: $2" >&2
    exit "$1"
}

# expect FILE TEXT: stops when a recipe still names another version.
expect() {
    grep -qF -- "$2" "$root/$1" || fail 1 "$1 does not say '$2'"
}

check_versions() {
    expect packaging/rpm/gotibell-kde.spec "Version:        $version"
    expect packaging/debian/changelog "gotibell ($version-1)"
    expect packaging/arch/PKGBUILD "pkgver=$version"
    expect packaging/flatpak/io.github.reanz1.gotibell.yml "/$source"
    expect data/io.github.reanz1.gotibell.metainfo.xml "<release version=\"$version\""
}

# Collects the license texts of the libraries that end up in the program.
third_party_licenses() {
    cargo tree --locked -p gotibell-kde -e normal --prefix none \
        --target x86_64-unknown-linux-gnu --format '{p}|{l}' > "$1/tree.txt"
    sed 's/ (\*)$//; s/ (proc-macro)//' "$1/tree.txt" | sort -u |
        while IFS='|' read -r package license; do
            name=${package%% *}
            number=${package#* v}
            case $name in gotibell-*) continue ;; esac
            dir="$1/vendor/$name-$number"
            [ -d "$dir" ] || dir="$1/vendor/$name"
            printf '\n==== %s %s (%s) ====\n' "$name" "$number" "$license"
            files=$(find "$dir" -maxdepth 1 -type f \
                \( -iname 'licen[sc]e*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \) | sort)
            if [ -z "$files" ]; then
                printf '\nThis library ships no license file. The standard texts of the licenses are\n'
                printf 'part of other sections.\n'
                continue
            fi
            printf '%s\n' "$files" | while read -r file; do
                printf '\n-- %s --\n\n' "${file##*/}"
                cat "$file"
            done
        done
}

build_source() {
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    tree="$work/gotibell-$version"
    mkdir "$tree" "$tree/.cargo"
    (cd "$root" && cp -r Cargo.toml Cargo.lock LICENSE README.md install.sh crates data docs packaging "$tree")
    rm -f "$tree/crates/gotibell-kde/.qmlls.ini"
    (cd "$root" && cargo vendor --locked --quiet "$tree/vendor" >/dev/null)
    cat > "$tree/.cargo/config.toml" <<CONFIG
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
CONFIG
    (cd "$root" && third_party_licenses "$tree") > "$work/licenses"
    rm "$tree/tree.txt"
    mv "$work/licenses" "$tree/THIRD-PARTY-LICENSES"
    # Separate steps, because sh does not notice when the first part of a pipe fails.
    tar -C "$work" --owner=0 --group=0 --sort=name -cf "$work/source.tar" "gotibell-$version"
    xz -T0 -3 "$work/source.tar"
    mv "$work/source.tar.xz" "$dist/$source"
    rm -rf "$work"
    trap - EXIT
}

# in_container TARGET DIR COMMAND: runs COMMAND without network. It finds the
# source archive and recipe in /src and leaves the packages in /tmp/out.
in_container() {
    image="gotibell-build-$1"
    "$engine" build -q -t "$image" "$root/packaging/$2" >/dev/null
    # The packages come out through a pipe, so file ownership does not matter.
    # Building in memory is fast and keeps ACLs of the host's disk out of it.
    "$engine" run --rm --network=none --security-opt label=disable \
        --tmpfs /tmp:exec,mode=1777 \
        ${JOBS:+-e CARGO_BUILD_JOBS="$JOBS"} \
        -v "$dist/$source:/src/$source:ro" -v "$root/packaging/$2:/recipe:ro" \
        "$image" sh -euc "mkdir -p /tmp/out /tmp/work; cd /tmp/work; { $3
            } >&2; tar -C /tmp/out -cf - ." > "$dist/.$1.tar" || {
        rm -f "$dist/.$1.tar"
        fail 1 "the $1 build failed"
    }
    tar -C "$dist" --no-same-owner -xf "$dist/.$1.tar"
    rm "$dist/.$1.tar"
}

# shellcheck disable=SC2016 # The container's shell expands the variables.
build_rpm() {
    in_container rpm rpm '
        rpmbuild -bb --define "_topdir /tmp/work" --define "_sourcedir /src" \
            --define "_rpmdir /tmp/rpms" /recipe/gotibell-kde.spec
        cp /tmp/rpms/*/*.rpm /tmp/out'
}

build_deb() {
    in_container deb debian "
        tar -xf /src/$source
        cd gotibell-$version
        cp -r /recipe debian
        rm debian/Containerfile
        dpkg-buildpackage -b -uc -us
        cp ../gotibell-kde_*.deb /tmp/out"
}

build_arch() {
    in_container arch arch '
        cp /recipe/PKGBUILD /src/*.tar.xz .
        PKGDEST=/tmp/out makepkg'
}

build_flatpak() {
    state="$dist/.flatpak"
    # OSTree wants 3% of the disk free by default, which is a lot on a big disk.
    rm -rf "$state/repo"
    mkdir -p "$state/repo"
    ostree() {
        flatpak run --filesystem="$root" --command=ostree org.flatpak.Builder --repo="$state/repo" "$@"
    }
    ostree init --mode=archive-z2
    ostree config set core.min-free-space-size 500MB
    flatpak run --filesystem="$root" org.flatpak.Builder \
        --user --install-deps-from=flathub --force-clean --disable-rofiles-fuse \
        --state-dir="$state/state" --repo="$state/repo" "$state/build" \
        "$root/packaging/flatpak/io.github.reanz1.gotibell.yml"
    flatpak build-bundle "$state/repo" "$dist/gotibell-kde-$version.x86_64.flatpak" \
        io.github.reanz1.gotibell \
        --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo
    rm -rf "$state"
}

case ${1:-} in
    -h | --help) usage; exit 0 ;;
esac
[ $# -gt 0 ] || set -- source rpm deb arch flatpak
for target; do
    case $target in
        source | rpm | deb | arch | flatpak) ;;
        *) fail 2 "unknown target: $target (see --help)" ;;
    esac
done

check_versions
mkdir -p "$dist"
for target; do
    if [ "$target" = source ] || [ ! -e "$dist/$source" ]; then
        echo "== source" >&2
        build_source
    fi
    [ "$target" = source ] && continue
    echo "== $target" >&2
    "build_$target"
done
ls -lh "$dist" >&2
