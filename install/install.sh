#!/bin/sh
# Installs graftwood-diff from GitHub Releases on Linux and macOS.
#
#   curl -fsSL https://raw.githubusercontent.com/HasH007/graftwood/main/install/install.sh | sh
#
# Environment variables:
#   GRAFTWOOD_VERSION      release tag to install, such as v0.1.0 (default: newest,
#                          pre-releases included)
#   GRAFTWOOD_INSTALL_DIR  where to put the binary (default: ~/.local/bin)
#   GRAFTWOOD_REPO         GitHub repository (default: HasH007/graftwood)

set -eu

repo="${GRAFTWOOD_REPO:-HasH007/graftwood}"
install_dir="${GRAFTWOOD_INSTALL_DIR:-$HOME/.local/bin}"

fail() {
    echo "install.sh: $*" >&2
    exit 1
}

need() {
    command -v "$1" > /dev/null 2>&1 || fail "needs '$1', which is not installed"
}

need curl
need tar
need uname

case "$(uname -s)" in
    Linux) os=unknown-linux-gnu ;;
    Darwin) os=apple-darwin ;;
    *) fail "unsupported OS $(uname -s); on Windows use install.ps1" ;;
esac

case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    arm64 | aarch64) arch=aarch64 ;;
    *) fail "unsupported CPU $(uname -m)" ;;
esac

# An x86_64 shell under Rosetta on Apple Silicon: install the native build.
if [ "$os" = apple-darwin ] && [ "$arch" = x86_64 ] &&
    [ "$(sysctl -n sysctl.proc_translated 2> /dev/null || echo 0)" = 1 ]; then
    arch=aarch64
fi

target="$arch-$os"

version="${GRAFTWOOD_VERSION:-}"
if [ -z "$version" ]; then
    # /releases/latest skips pre-releases, so read the newest release.
    version=$(curl -fsSL "https://api.github.com/repos/$repo/releases?per_page=1" |
        sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
    [ -n "$version" ] || fail "could not find a release of $repo"
fi

name="graftwood-diff-$version-$target"
url="https://github.com/$repo/releases/download/$version/$name.tar.gz"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM

echo "Downloading graftwood-diff $version for $target"
curl -fsSL "$url" -o "$tmp/$name.tar.gz" || fail "download failed: $url"
curl -fsSL "$url.sha256" -o "$tmp/$name.tar.gz.sha256" || fail "download failed: $url.sha256"

expected=$(cut -d ' ' -f 1 < "$tmp/$name.tar.gz.sha256")
if command -v sha256sum > /dev/null 2>&1; then
    actual=$(sha256sum "$tmp/$name.tar.gz" | cut -d ' ' -f 1)
elif command -v shasum > /dev/null 2>&1; then
    actual=$(shasum -a 256 "$tmp/$name.tar.gz" | cut -d ' ' -f 1)
else
    fail "needs sha256sum or shasum to verify the download"
fi
[ "$expected" = "$actual" ] || fail "checksum mismatch for $name.tar.gz"

tar xzf "$tmp/$name.tar.gz" -C "$tmp"
mkdir -p "$install_dir"
cp "$tmp/$name/graftwood-diff" "$install_dir/graftwood-diff"
chmod +x "$install_dir/graftwood-diff"

echo "Installed $install_dir/graftwood-diff"
case ":$PATH:" in
    *":$install_dir:"*) ;;
    *) echo "Add $install_dir to your PATH to run graftwood-diff." ;;
esac
