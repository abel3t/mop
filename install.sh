#!/bin/sh
# Installs mop without Homebrew:
#   curl -fsSL https://raw.githubusercontent.com/abel3t/mop/main/install.sh | sh
# Downloads the latest release, checks its SHA-256, and puts `mop` in ~/.local/bin (or
# $MOP_INSTALL_DIR). Run it again to update; to uninstall, delete that one file.

set -eu

# Everything is in a function called on the last line: a download cut short runs nothing.
main() {
    if [ "$(uname -s)" != Darwin ]; then
        echo "mop runs on macOS only." >&2
        exit 1
    fi
    dir="${MOP_INSTALL_DIR:-$HOME/.local/bin}"
    url="https://github.com/abel3t/mop/releases/latest/download"
    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT

    echo "Downloading mop…"
    curl -fsSL "$url/mop-macos.tar.gz" -o "$tmp/mop-macos.tar.gz"
    curl -fsSL "$url/mop-macos.tar.gz.sha256" -o "$tmp/mop-macos.tar.gz.sha256"
    if ! (cd "$tmp" && shasum -a 256 -c mop-macos.tar.gz.sha256 >/dev/null); then
        echo "The download does not match its checksum: nothing was installed." >&2
        exit 1
    fi
    tar -xzf "$tmp/mop-macos.tar.gz" -C "$tmp"

    mkdir -p "$dir"
    # Copied beside, then renamed over: a mop that is running keeps working.
    cp "$tmp/mop" "$dir/.mop.new"
    chmod 755 "$dir/.mop.new"
    mv -f "$dir/.mop.new" "$dir/mop"
    echo "Installed $("$dir/mop" --version) to $dir/mop"

    case ":$PATH:" in
        *":$dir:"*) ;;
        *)
            echo
            echo "$dir is not in your PATH. Add it, then open a new terminal:"
            echo "  echo 'export PATH=\"$dir:\$PATH\"' >> ~/.zshrc"
            ;;
    esac
    other="$(command -v mop || true)"
    if [ -n "$other" ] && [ "$other" != "$dir/mop" ]; then
        echo
        echo "Another mop comes first in your PATH: $other"
        echo "(installed with Homebrew? remove one: brew uninstall mop)"
    fi
}

main "$@"
