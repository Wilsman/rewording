#!/usr/bin/env bash
# Builds the Apple Silicon macOS release zip, or uploads it to the release for
# Cargo.toml's version (tag vX.Y.Z). Windows remains the main release; this
# adds rewording-macos-arm64.zip to it.
#
#   ./scripts/release-macos.sh            # build, test and package into dist/
#   ./scripts/release-macos.sh --upload   # also upload to the release for the tag
#
# --upload needs a clean checkout at the tag and an existing GitHub release
# (or draft), created by the Windows release flow.
set -euo pipefail
cd "$(dirname "$0")/.."

upload=false
for arg in "$@"; do
    case "$arg" in
        --upload) upload=true ;;
        -h|--help) sed -n '2,11p' "$0"; exit 0 ;;
        *) echo "Unknown option: $arg" >&2; exit 2 ;;
    esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "release-macos.sh must run on macOS." >&2
    exit 1
fi
arch=$(uname -m)
if [[ "$arch" != "arm64" ]]; then
    echo "release-macos.sh builds the Apple Silicon (arm64) release; this Mac is $arch." >&2
    exit 1
fi

version=$(sed -nE 's/^version = "([^"]+)"$/\1/p' Cargo.toml | head -n 1)
if [[ -z "$version" ]]; then
    echo "Couldn't read the version from Cargo.toml." >&2
    exit 1
fi
tag="v$version"

if $upload; then
    if [[ -n "$(git status --porcelain)" ]]; then
        echo "Commit your changes first: the release is built from the tagged commit." >&2
        exit 1
    fi
    git fetch --quiet origin "refs/tags/$tag:refs/tags/$tag" 2>/dev/null || true
    if ! git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
        echo "Tag $tag doesn't exist yet. Publish the release first, then upload its macOS build." >&2
        exit 1
    fi
    if [[ "$(git rev-parse HEAD)" != "$(git rev-parse "$tag^{commit}")" ]]; then
        echo "HEAD isn't at $tag. Check out $tag before uploading its macOS build." >&2
        exit 1
    fi
    if ! gh release view "$tag" >/dev/null 2>&1; then
        echo "GitHub has no release for $tag yet. Publish the release first, then run --upload." >&2
        exit 1
    fi
fi

# Like Windows' release.ps1, build in target/macos-dist with neutral paths so
# nothing that names this Mac or user goes into what's released.
dist="$PWD/dist"
target="$PWD/target/macos-dist"
mkdir -p "$dist" "$target"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
sysroot=$(rustc --print sysroot)
export CARGO_TARGET_DIR="$target"
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PWD=rewording --remap-path-prefix=$cargo_home=cargo --remap-path-prefix=$sysroot=rust --remap-path-prefix=$HOME=home"
export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$PWD=rewording -ffile-prefix-map=$HOME=home"
export CXXFLAGS="${CXXFLAGS:-} -ffile-prefix-map=$PWD=rewording -ffile-prefix-map=$HOME=home"

# Tests can't use panic=abort dependencies and would build them all again, so
# dependencies are built to unwind and only the exe gets Cargo.toml's abort.
export CARGO_PROFILE_RELEASE_PANIC=unwind
time cargo rustc --release --bin rewording -- -C panic=abort
cargo test --release --quiet

exe="$target/release/rewording"
if [[ ! -f "$exe" ]]; then
    echo "The release build didn't produce $exe." >&2
    exit 1
fi

# Ad-hoc sign so Apple Silicon accepts it and keep it valid through zip.
codesign --force --sign - "$exe" >/dev/null
codesign --verify --strict "$exe"

# Nothing that names this Mac or its user goes out in what's released.
email=$(git config user.email 2>/dev/null || true)
assert_nothing_personal() {
    local file="$1" needle
    for needle in "${USER:-}" "$HOME" "$PWD" "$(hostname -s)" "$email"; do
        [[ -n "$needle" ]] || continue
        if LC_ALL=C grep -aFqi -- "$needle" "$file"; then
            echo "$(basename "$file") contains '$needle'. Find where it comes from before releasing." >&2
            exit 1
        fi
    done
}
assert_nothing_personal "$exe"

stage=$(mktemp -d "${TMPDIR:-/tmp}/rewording-macos.XXXXXX")
trap 'rm -rf "$stage"' EXIT
cp "$exe" "$stage/rewording"
cp README.md LICENSE "$stage/"
zip_name="rewording-macos-$arch.zip"
zip_path="$dist/$zip_name"
rm -f "$zip_path"
(cd "$stage" && zip -q -X "$zip_path" rewording README.md LICENSE)

size=$(du -h "$zip_path" | cut -f1 | tr -d ' ')
hash=$(shasum -a 256 "$zip_path" | awk '{print $1}')
echo "Built $zip_name for $tag ($size, sha256 $hash)"

if $upload; then
    gh release upload "$tag" "$zip_path" --clobber
    echo "Uploaded $zip_name to $tag."
fi
