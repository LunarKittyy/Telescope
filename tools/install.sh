#!/usr/bin/env bash
set -e

dir="$HOME/Applications"
app="$dir/Telescope-x86_64.AppImage"
url="https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-x86_64.AppImage"

install() {
    mkdir -p "$dir"

    # --list-actions only succeeds while a copy is running
    local running=
    [ -x "$app" ] && "$app" --list-actions >/dev/null 2>&1 && running=1

    tmp=$(mktemp "$dir/.telescope-XXXXXX")
    trap 'rm -f "$tmp"' EXIT

    curl -fL "$url" -o "$tmp"
    chmod +x "$tmp"
    mv -f "$tmp" "$app"

    if [ -n "$running" ]; then
        # A new launch would only raise the old window and exit
        echo "Telescope is updated, but the old version is still running."
        echo "Quit it from the tray icon and open Telescope again to use the new one."
        return
    fi

    echo "Telescope installed. Launching..."
    launch
}

# Start the app, and if it dies straight away retry without FUSE, then show the error
launch() {
    local log pid
    log=$(mktemp)
    nohup "$app" </dev/null >"$log" 2>&1 &
    pid=$!
    sleep 3
    if kill -0 "$pid" 2>/dev/null; then
        rm -f "$log"
        return
    fi

    # The AppImage can't mount itself without fusermount or /dev/fuse
    APPIMAGE_EXTRACT_AND_RUN=1 nohup "$app" </dev/null >"$log" 2>&1 &
    pid=$!
    sleep 3
    if kill -0 "$pid" 2>/dev/null; then
        rm -f "$log"
        echo "Telescope can't mount itself here, so it runs unpacked and starts a bit slower."
        echo "Install fuse3 (or fuse) to fix that."
        return
    fi

    echo "Telescope didn't start. Its error:"
    head -n 10 "$log"
    rm -f "$log"
    echo "Run $app to try again."
    return 1
}

uninstall() {
    local data="${XDG_DATA_HOME:-$HOME/.local/share}"
    local config="${XDG_CONFIG_HOME:-$HOME/.config}"

    local menu="$data/applications/telescope.desktop"
    local autostart="$config/autostart/telescope.desktop"

    # Shortcuts that point at another copy (a tarball install) stay
    local f
    for f in "$menu" "$autostart"; do
        if grep -qF "$app" "$f" 2>/dev/null; then
            rm -f "$f"
            [ "$f" = "$menu" ] && rm -f "$data/icons/hicolor/256x256/apps/telescope.png"
        fi
    done
    rm -f "$app"

    echo "Telescope uninstalled"
}

case "${1:-}" in
    --install) install ;;
    --uninstall) uninstall ;;
    "")
        echo "Telescope Installer"
        echo
        echo "1) Install / Reinstall"
        echo "2) Uninstall"
        echo "3) Exit"
        echo

        read -rp "Pick option: " choice </dev/tty

        case "$choice" in
            1) install ;;
            2) uninstall ;;
            3) exit 0 ;;
            *) echo "Invalid option."; exit 1 ;;
        esac
        ;;
    *)
        echo "Usage: $0 [--install|--uninstall]"
        exit 1
        ;;
esac
