#!/bin/sh
# Install or update harn from GitHub Releases (Linux x86_64).
#
#   curl -fsSL https://raw.githubusercontent.com/psouranis/harnesser/main/install.sh | sh
#
# Environment overrides:
#   HARNESSER_VERSION       tag to install, default latest
#   HARNESSER_INSTALL_DIR   default ~/.local/bin
set -eu

repo=psouranis/harnesser
target=x86_64-unknown-linux-musl
version=${HARNESSER_VERSION:-latest}
dest=${HARNESSER_INSTALL_DIR:-"$HOME/.local/bin"}

os=$(uname -s 2>/dev/null || echo unknown)
arch=$(uname -m 2>/dev/null || echo unknown)
case "$os:$arch" in
    Linux:x86_64|Linux:amd64) ;;
    *) echo "harn: this installer supports Linux x86_64 only (got $os $arch)" >&2; exit 1 ;;
esac
for tool in curl tar sha256sum; do
    command -v "$tool" >/dev/null 2>&1 || { echo "harn: missing $tool" >&2; exit 1; }
done

if [ "$version" = latest ]; then
    tag=$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/$repo/releases/latest" | sed 's#.*/tag/##')
    [ -n "$tag" ] || { echo "harn: could not resolve the latest release" >&2; exit 1; }
else
    case "$version" in
        v*) tag=$version ;;
        *) tag=v$version ;;
    esac
fi

archive="harn-$target.tar.gz"
base="https://github.com/$repo/releases/download/$tag"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/harn-install.XXXXXX")
trap 'rm -rf "$tmp"' EXIT INT TERM

curl -fsSL "$base/$archive" -o "$tmp/$archive"
curl -fsSL "$base/$archive.sha256" -o "$tmp/$archive.sha256"
(cd "$tmp" && sha256sum -c "$archive.sha256" >/dev/null)
tar -xzf "$tmp/$archive" -C "$tmp"

mkdir -p "$dest"
install -m 0755 "$tmp/harn" "$dest/harn"

profiles="$HOME/.config/harnesser/profiles"
if [ ! -e "$profiles" ]; then
    mkdir -p "$HOME/.config/harnesser"
    cp -R "$tmp/profiles" "$profiles"
    echo "harn: seeded default profiles in $profiles"
fi

echo "harn: installed $("$dest/harn" version) to $dest/harn"
case ":$PATH:" in
    *":$dest:"*) ;;
    *) echo "harn: note: $dest is not in PATH" ;;
esac
