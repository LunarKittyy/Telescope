#!/usr/bin/env bash
set -e

dir="$HOME/Applications"
name="Telescope-x86_64.AppImage"
app="$dir/$name"
# The path the running app has for itself where the home folder is behind a link
real="$(readlink -f "$dir" 2>/dev/null || echo "$dir")/$name"
url="https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-x86_64.AppImage"

# Forget an update that never finished: the app's next start would put the version before it back
forget_update() {
    local f
    if grep -qE "\"appimage\": *\"$name\"" "$dir/.update.json" 2>/dev/null; then
        rm -f "$dir/.update.json"
    fi
    # Another AppImage in this folder can have an update of its own
    for f in "$dir/.update-staging" "$dir/.previous"; do
        if [ -e "$f/$name" ] || [ -e "$f/$name.partial" ]; then
            rm -f "$f/$name" "$f/$name.partial"
            rmdir "$f" 2>/dev/null || true
        fi
    done
    if [ ! -e "$dir/.update.json" ]; then
        rm -f "$dir/.update-failed"
    fi
}

install() {
    mkdir -p "$dir"

    # --list-actions only succeeds while a copy is running
    local running=
    [ -x "$app" ] && "$app" --list-actions >/dev/null 2>&1 && running=1

    tmp=$(mktemp "$dir/.telescope-XXXXXX")
    trap 'rm -f "$tmp"' EXIT

    curl -fL "$url" -o "$tmp"
    chmod +x "$tmp"
    forget_update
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

# A start that ends straight away without an error handed over to a copy that was already open
handed_over() {
    wait "$1" || return 1
    echo "Another copy of Telescope is already open, so the new one didn't start."
    echo "Quit it from the tray icon, then open Telescope from your apps or run $app."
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
    if handed_over "$pid"; then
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
    if handed_over "$pid"; then
        rm -f "$log"
        return
    fi

    echo "Telescope didn't start. Its error:"
    head -n 10 "$log"
    rm -f "$log"
    echo "Run $app to try again."
    return 1
}

# Stop Telescope's own processes: the AppImage and the app it unpacks, never anything else that carries its environment
stop_running() {
    local p exe pids=() waited=0
    for p in /proc/[0-9]*; do
        p=${p#/proc/}
        [ "$p" = "$$" ] && continue
        exe=$(readlink "/proc/$p/exe" 2>/dev/null) || continue
        exe=${exe% (deleted)}
        if [ "$exe" = "$app" ] || [ "$exe" = "$real" ] || { [ "${exe##*/}" = telescope-rs ] && tr '\0' '\n' <"/proc/$p/environ" 2>/dev/null | grep -qxF -e "APPIMAGE=$app" -e "APPIMAGE=$real"; }; then
            pids+=("$p")
        fi
    done
    [ ${#pids[@]} -eq 0 ] && return
    echo "Stopping Telescope..."
    kill "${pids[@]}" 2>/dev/null || true
    while [ $waited -lt 50 ] && kill -0 "${pids[@]}" 2>/dev/null; do
        sleep 0.1
        waited=$((waited + 1))
    done
    kill -9 "${pids[@]}" 2>/dev/null || true
}

# Remove the files the app's setup wrote under /etc, with the same route it uses: pkexec, then sudo, else say what to run
remove_system_files() {
    local files=() f
    for f in /etc/modprobe.d/99-telescope-v4l2loopback.conf /etc/modules-load.d/99-telescope-v4l2loopback.conf /etc/dracut.conf.d/99-telescope-v4l2loopback.conf /etc/udev/rules.d/70-telescope-aoa.rules; do
        [ -e "$f" ] && files+=("$f")
    done
    [ ${#files[@]} -eq 0 ] && return

    local script="rm -f ${files[*]}; if command -v udevadm >/dev/null 2>&1; then udevadm control --reload-rules; fi"
    # An initramfs built with the camera's files (Telescope up to 5.4.0) would go on loading it, so build each kernel's again like the app does
    if [ -d /etc/dracut.conf.d ] && [[ ${files[*]} == *v4l2loopback* ]]; then
        script="$script; systemd-run --collect --no-block sh -c \"exec 9>/run/telescope-initramfs; flock 9; cd /usr/lib/modules && for k in *; do lsinitrd -k \\\$k | grep -q v4l2loopback.ko && dracut --force --kver \\\$k; done\" >/dev/null 2>&1 || true"
    fi
    if command -v pkexec >/dev/null 2>&1 && pkexec sh -c "$script"; then
        return
    elif command -v sudo >/dev/null 2>&1 && { [ -t 0 ] && sudo sh -c "$script" || sudo -n sh -c "$script" 2>/dev/null; }; then
        return
    fi
    echo "Telescope's system files are still there. To remove them, run:"
    echo "  sudo sh -c '$script'"
}

# Ask before deleting settings and paired phones. Anything but a terminal to ask on keeps them
ask_remove_config() {
    local answer=
    if [ -t 1 ] && { : </dev/tty; } 2>/dev/null; then
        read -rp "Also remove your settings and paired phones ($1)? [y/N] " answer </dev/tty || answer=
    fi
    case "$answer" in
        [yY]*) rm -rf "$1" ;;
        *) echo "Kept $1. Delete it to remove your settings and paired phones." ;;
    esac
}

# Copies this script didn't put there stay: running ones, AppImages in the usual places and shortcuts to another copy
other_copies() {
    local p exe from f
    for p in /proc/[0-9]*; do
        exe=$(readlink "$p/exe" 2>/dev/null) || continue
        exe=${exe% (deleted)}
        [ "${exe##*/}" = telescope-rs ] || continue
        from=$(tr '\0' '\n' 2>/dev/null <"$p/environ" | sed -n 's/^APPIMAGE=//p') || from=
        echo "${from:-$exe}"
    done
    for f in "$dir"/[Tt]elescope*.AppImage "$HOME"/[Tt]elescope*.AppImage "$HOME"/Downloads/[Tt]elescope*.AppImage "$@"; do
        [ -e "$f" ] && echo "$f"
    done
}

uninstall() {
    local data="${XDG_DATA_HOME:-$HOME/.local/share}"
    local config="${XDG_CONFIG_HOME:-$HOME/.config}"
    local cache="${XDG_CACHE_HOME:-$HOME/.cache}"

    local menu="$data/applications/telescope.desktop"
    local autostart="$config/autostart/telescope.desktop"
    # A hidden one that GNOME's shortcuts need
    local shortcuts="$data/applications/io.github.LunarKittyy.telescope.desktop"

    stop_running

    # Shortcuts that point at another copy (a tarball install) stay
    local f
    for f in "$menu" "$autostart" "$shortcuts"; do
        if grep -qF -e "$app" -e "$real" "$f" 2>/dev/null; then
            rm -f "$f"
            [ "$f" = "$menu" ] && rm -f "$data/icons/hicolor/256x256/apps/telescope.png"
        fi
    done
    rm -f "$app"
    forget_update
    rm -rf "$cache/telescope"

    remove_system_files
    [ -d "$config/telescope" ] && ask_remove_config "$config/telescope"

    local others
    others=$(other_copies "$menu" "$autostart" "$shortcuts" | sort -u) || true
    if [ -z "$others" ]; then
        # The downloads for backgrounds and cutouts, which another copy would still use
        rm -rf "$data/telescope/vision" "$data/telescope/matting"
        rmdir "$data/telescope" 2>/dev/null || true
        echo "Telescope uninstalled"
        return
    fi
    echo "Telescope uninstalled, but this script didn't put these there, so they're still here:"
    sed 's/^/  /' <<<"$others"
    echo "Quit Telescope and delete them to remove it completely."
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
