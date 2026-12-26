#!/usr/bin/env bash
# Hands the windows that the tests compiled to the next run. Each part of the tests opens other ones, so a part packs those it used and
# starts with those of every part (rust.yml).
#   compiled_windows.sh unpack linux        from compiled-windows/linux-*.tar.zst, before the tests
#   compiled_windows.sh pack linux-1 FILE   the ones the tests of this part used
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
saved=rust/target/saved-windows
# Windows has a tar of its own that can't do this
tar=tar
[ -x /usr/bin/tar ] && tar=/usr/bin/tar
case "$1" in
  unpack)
    mkdir -p "$saved"
    for archive in compiled-windows/"$2"-*.tar.zst; do
      [ ! -f "$archive" ] || zstd -dc --long=28 "$archive" | "$tar" -xf - -C "$saved"
    done
    # Reading a window gives it today's date (saved.rs), which tells the ones the tests use from the rest
    find "$saved" -type f -exec touch -d 2020-01-01 {} +
    echo "$(find "$saved" -maxdepth 1 -type f | wc -l) windows were kept"
    ;;
  pack)
    [ -d "$saved" ] || exit 0
    mkdir -p "$(dirname "$3")"
    (cd "$saved" && find . -maxdepth 1 -type f -newermt 2021-01-01 -print0) | LC_ALL=C sort -z \
      | "$tar" -C "$saved" --mtime=2020-01-01 --null -T - -cf - | zstd -q -T0 -15 --long=28 -fo "$3"
    ls -lh "$3"
    # The kept build has no use for them
    rm -rf "$saved"
    ;;
esac
