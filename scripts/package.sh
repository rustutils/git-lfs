#!/usr/bin/env bash
#
# Builds the release files into target/dist/.
#
#   scripts/package.sh all            everything this host can build, after
#                                     clearing target/dist
#   scripts/package.sh macos          the bundles for both macOS targets
#   scripts/package.sh source         the source tarball, with the man pages
#   scripts/package.sh target TRIPLE  the bundles for one target
#   scripts/package.sh checksums      SHA256SUMS for the files in target/dist
#
# The Linux and Windows targets are cross-compiled with cargo-zigbuild. The
# macOS targets link Apple's Security framework, so they're built on a Mac,
# with cargo alone. Linux and macOS get a tarball laid out under bin/ and
# share/, so it untars into ~/.local or /usr/local. Linux also gets a .deb
# and an .rpm. Windows gets a zip.
#
# Requires: zstd. For Linux and Windows also cargo-zigbuild, zig, zip,
# cargo-deb and cargo-generate-rpm. For macOS, Xcode's command line tools.

set -euo pipefail

CROSS_TARGETS=(
    x86_64-unknown-linux-musl aarch64-unknown-linux-musl
    x86_64-pc-windows-gnullvm aarch64-pc-windows-gnullvm
)
MACOS_TARGETS=(x86_64-apple-darwin aarch64-apple-darwin)
DIST=target/dist

cd "$(dirname "$0")/.."

usage() {
    sed -n '3,10s/^# \{0,1\}//p' "$0" >&2
    exit 2
}

# The man pages every bundle ships, in target/man.
man_pages() {
    cargo run -p xtask --release --locked -- gen-man target/man
}

source_tarball() {
    man_pages
    mkdir -p "$DIST"
    local version name out
    version=$(cargo pkgid --locked -p git-lfs | awk -F'@' '{print $NF}')
    name="git-lfs-rs-$version"
    out="$DIST/$name.tar"
    git archive --prefix="$name/" -o "$out" HEAD
    tar -rf "$out" --transform "s|^target/man|$name/man|" target/man/git-lfs*.1
    zstd --force --rm "$out"
}

bundle_unix() {
    local target=$1 arch=$2 os=$3
    local name="git-lfs-$arch-$os"
    local stage="$DIST/.stage-$name"
    rm -rf "$stage"
    mkdir -p "$stage/$name/bin" \
             "$stage/$name/share/man/man1" \
             "$stage/$name/share/doc/git-lfs"
    cp "target/$target/release/git-lfs" "$stage/$name/bin/"
    cp target/man/git-lfs*.1            "$stage/$name/share/man/man1/"
    cp LICENSE.md README.md             "$stage/$name/share/doc/git-lfs/"
    tar -C "$stage" -cf "$DIST/$name.tar" "$name"
    zstd --force --rm "$DIST/$name.tar"
    rm -rf "$stage"
}

bundle_windows() {
    local target=$1 arch=$2
    local name="git-lfs-$arch-windows"
    local stage="$DIST/.stage-$name"
    rm -rf "$stage" "$DIST/$name.zip"
    mkdir -p "$stage/$name"
    cp "target/$target/release/git-lfs.exe" "$stage/$name/"
    cp target/man/git-lfs*.1                "$stage/$name/"
    cp LICENSE.md README.md                 "$stage/$name/"
    (cd "$stage" && zip -qr "../$name.zip" "$name")
    rm -rf "$stage"
}

target() {
    local target=$1
    local arch=${target%%-*}
    case $target in
        *-linux-musl | *-apple-darwin | *-windows-gnullvm) ;;
        *)
            echo "no bundle for $target" >&2
            exit 1
            ;;
    esac

    man_pages
    mkdir -p "$DIST"
    rustup target add "$target"
    case $target in
        *-apple-darwin)
            if [ "$(uname -s)" != Darwin ]; then
                echo "$target needs a Mac:" \
                    "run scripts/package.sh macos there" >&2
                exit 1
            fi
            cargo build -p git-lfs --release --locked --target "$target"
            ;;
        *)
            cargo zigbuild -p git-lfs --release --locked --target "$target"
            ;;
    esac

    case $target in
        *-linux-musl)
            bundle_unix "$target" "$arch" linux
            # --no-strip: rustc already stripped (profile.release.strip=true),
            # and cargo-deb's strip uses the host binutils, which fails on
            # cross-arch.
            cargo deb -p git-lfs --target "$target" --no-build --no-strip \
                -o "$DIST/"
            # cargo-generate-rpm's "-p" flag takes a folder, not a package name.
            cargo generate-rpm -p cli --target "$target" -o "$DIST/"
            ;;
        *-apple-darwin)
            bundle_unix "$target" "$arch" darwin
            ;;
        *-windows-gnullvm)
            # gnullvm targets pair MinGW headers with the LLVM linker, which
            # zigbuild produces natively.
            bundle_windows "$target" "$arch"
            ;;
    esac
}

checksums() {
    cd "$DIST"
    rm -f SHA256SUMS
    # macOS has shasum, which writes the same format.
    if command -v sha256sum > /dev/null; then
        sha256sum -- * > SHA256SUMS
    else
        shasum -a 256 -- * > SHA256SUMS
    fi
}

case ${1:-} in
    all)
        [ $# -eq 1 ] || usage
        rm -rf "$DIST"
        if [ "$(uname -s)" = Darwin ]; then
            for t in "${MACOS_TARGETS[@]}"; do target "$t"; done
        else
            source_tarball
            for t in "${CROSS_TARGETS[@]}"; do target "$t"; done
            echo "The macOS bundles are missing: build them on a Mac with" \
                "scripts/package.sh macos, then run" \
                "scripts/package.sh checksums." >&2
        fi
        checksums
        ;;
    macos)
        [ $# -eq 1 ] || usage
        for t in "${MACOS_TARGETS[@]}"; do target "$t"; done
        ;;
    source)
        [ $# -eq 1 ] || usage
        source_tarball
        ;;
    target)
        [ $# -eq 2 ] || usage
        target "$2"
        ;;
    checksums)
        [ $# -eq 1 ] || usage
        checksums
        ;;
    *)
        usage
        ;;
esac
