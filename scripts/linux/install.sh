#!/usr/bin/env bash
# Builds Lucent Obsidian and puts it in the applications menu, for this user only (no sudo).
# Run it again to update; --uninstall takes it away and keeps the settings.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin/lucent-obsidian"
entry="$data/applications/lucent-obsidian.desktop"
icons="$data/icons/hicolor"

# KWin lets a program see the windows only when its entry in the menu says so: it reads the entries anew here.
refresh() {
    if command -v kbuildsycoca6 >/dev/null; then kbuildsycoca6 >/dev/null 2>&1 || true; fi
}

# Only the installed program, never another one with the same name.
running() {
    local p
    for p in $(pgrep -x lucent-obsidian || true); do
        # Its guardian leaves by itself, after giving Plasma's panels back.
        if tr '\0' ' ' <"/proc/$p/cmdline" 2>/dev/null | grep -q -- --lucent-guardian; then continue; fi
        case "$(readlink "/proc/$p/exe" || true)" in "$bin" | "$bin (deleted)") echo "$p" ;; esac
    done
}

stop() {
    local p
    for p in $(running); do kill "$p" 2>/dev/null || true; done
    for _ in $(seq 50); do
        [ -z "$(running)" ] && return
        sleep 0.1
    done
}

if [ "${1:-}" = "--uninstall" ]; then
    stop
    rm -f "$bin" "$entry" "$icons/48x48/apps/lucent-obsidian.png" "$icons/256x256/apps/lucent-obsidian.png" \
        "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/lucent-obsidian.desktop"
    refresh
    echo "Lucent Obsidian is gone. Its settings stay in $data/lucent-obsidian."
    exit 0
fi

command -v cargo >/dev/null || { echo "Rust is missing. On Arch or CachyOS: sudo pacman -S --needed rustup base-devel clang && rustup default stable" >&2; exit 1; }

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/lucent-obsidian-target}"
cargo build --release -p lucent-app --manifest-path "$here/../../Cargo.toml"

stop
install -Dm755 "$CARGO_TARGET_DIR/release/lucent-obsidian" "$bin"
install -Dm644 "$here/lucent-obsidian-48.png" "$icons/48x48/apps/lucent-obsidian.png"
install -Dm644 "$here/lucent-obsidian-256.png" "$icons/256x256/apps/lucent-obsidian.png"
mkdir -p "$(dirname "$entry")"
sed "s|@BIN@|$bin|" "$here/lucent-obsidian.desktop" >"$entry"
refresh
echo "Installed. Open « Lucent Obsidian » from the applications menu."
