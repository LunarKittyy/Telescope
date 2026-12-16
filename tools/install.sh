#!/usr/bin/env bash
set -e

dir="$HOME/Applications"
app="$dir/Telescope-x86_64.AppImage"
url="https://github.com/LunarKittyy/Telescope/releases/download/latest/Telescope-x86_64.AppImage"

mkdir -p "$dir"

tmp=$(mktemp "$dir/.telescope-XXXXXX")
trap 'rm -f "$tmp"' EXIT

curl -fL "$url" -o "$tmp"
chmod +x "$tmp"
mv -f "$tmp" "$app"

echo "Telescope installed successfully. Launching..."
nohup "$app" >/dev/null 2>&1 &
