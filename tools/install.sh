#!/usr/bin/env bash
set -e

dir="$HOME/Applications"
app="$dir/Telescope-x86_64.AppImage"
url="https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-x86_64.AppImage"

install() {
    mkdir -p "$dir"

    tmp=$(mktemp "$dir/.telescope-XXXXXX")
    trap 'rm -f "$tmp"' EXIT

    curl -fL "$url" -o "$tmp"
    chmod +x "$tmp"
    mv -f "$tmp" "$app"

    echo "Telescope installed. Launching..."
    nohup "$app" </dev/null >/dev/null 2>&1 &
}

uninstall() {
    local data="${XDG_DATA_HOME:-$HOME/.local/share}"
    local config="${XDG_CONFIG_HOME:-$HOME/.config}"

    rm -f "$app" \
        "$data/applications/telescope.desktop" \
        "$config/autostart/telescope.desktop" \
        "$data/icons/hicolor/256x256/apps/telescope.png"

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
