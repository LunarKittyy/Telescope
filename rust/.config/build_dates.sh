#!/usr/bin/env bash
# Cargo rebuilds what is newer than its last build, and a checkout makes every file new. This gives the files and folders that are
# exactly what a kept rust/target was built from an old date, so only what changed is built again.
#   build_dates.sh note    writes down what rust/target was built from, before it's cached
#   build_dates.sh apply   after the cache is back
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
note=rust/target/built-from.txt
# One line per file and folder with the hash of what's in it
git diff --quiet HEAD || { echo "::error::build_dates.sh is for a clean checkout: an edited file would look unchanged"; exit 1; }
tree() { git -c core.quotePath=off ls-tree -r -t HEAD | LC_ALL=C sort; }
case "$1" in
  note) tree > "$note" ;;
  apply)
    # With nothing kept every file gets the old date as well: Cargo writes some dates down and compares them the next time
    if [ -f "$note" ]; then kept=$(cat "$note"); else kept=$(tree); fi
    # Everything is made new first: a file that differs must never look older than the build
    tree | cut -f2 | tr '\n' '\0' | xargs -0 touch
    differs=rust/
    [ ! -f "$note" ] || differs=$(tree | LC_ALL=C comm -3 - <(echo "$kept") | sed 's/^\t//' | cut -f2 | sort -u)
    # Other features or dependencies build next to the kept build, which then holds outputs older than its note. Going back to them
    # would run old code, so with such a change nothing counts as unchanged
    if [ -f "$note" ] && grep -qE '(^|/)Cargo\.(toml|lock)$|/\.cargo/|^\.github/workflows/rust\.yml$' <<< "$differs"; then
      echo "Cargo's settings changed, so all of Telescope's crates are built again"
    else
      tree | LC_ALL=C comm -12 - <(echo "$kept") | cut -f2 | tr '\n' '\0' | xargs -0 touch -d 2020-01-01
    fi
    echo "Different from the kept build:"
    echo "$differs"
    # Whether this build is worth keeping in its place
    if grep -qE '^(rust/|\.github/workflows/rust\.yml$)' <<< "$differs"; then echo "stale=true" >> "${GITHUB_OUTPUT:-/dev/null}"; fi
    ;;
esac
