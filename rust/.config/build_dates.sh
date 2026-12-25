#!/usr/bin/env bash
# Cargo rebuilds what is newer than its last build, and a checkout makes every file new. This gives the files and folders that are
# exactly what a kept rust/target was built from an old date, so only what changed is built again.
#   build_dates.sh note                 writes down what rust/target was built from, before it's cached
#   build_dates.sh apply                after the cache is back
#   build_dates.sh prune [cargo-args]   removes stale test binaries and temp files before packing
#   build_dates.sh pack ARCHIVE         packs rust/target with long-range zstd deduplication
#   build_dates.sh unpack ARCHIVE       unpacks ARCHIVE into rust/target and deletes ARCHIVE
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
note=rust/target/built-from.txt
tree() { git -c core.quotePath=off ls-tree -r -t HEAD | LC_ALL=C sort; }
case "$1" in
  note)
    git diff --quiet HEAD || { echo "::error::build_dates.sh is for a clean checkout: an edited file would look unchanged"; exit 1; }
    tree > "$note"
    ;;
  apply)
    git diff --quiet HEAD || { echo "::error::build_dates.sh is for a clean checkout: an edited file would look unchanged"; exit 1; }
    # With nothing kept every file gets the old date as well: Cargo writes some dates down and compares them the next time
    if [ -f "$note" ]; then kept=$(cat "$note"); else kept=$(tree); fi
    # Everything is made new first: a file that differs must never look older than the build
    tree | cut -f2 | tr '\n' '\0' | xargs -0 touch
    differs=rust/
    [ ! -f "$note" ] || differs=$(tree | LC_ALL=C comm -3 - <(echo "$kept") | awk -F'\t' '{print $NF}' | sort -u)
    # Other features or dependencies build next to the kept build, which then holds outputs older than its note. Going back to them
    # would run old code, so with such a change nothing counts as unchanged
    if [ -f "$note" ] && grep -qE '(^|/)Cargo\.(toml|lock)$|/\.cargo/|^\.github/workflows/rust\.yml$' <<< "$differs"; then
      echo "Cargo's settings changed, so all of Telescope's crates are built again"
    else
      tree | LC_ALL=C comm -12 - <(echo "$kept") | cut -f2 | tr '\n' '\0' | xargs -0 touch -t 202001010000
    fi
    echo "Different from the kept build:"
    echo "$differs"
    # Whether this build is worth keeping in its place
    if grep -qE '^(rust/|\.github/workflows/rust(-macos)?\.yml$)' <<< "$differs"; then echo "stale=true" >> "${GITHUB_OUTPUT:-/dev/null}"; fi
    ;;
  prune)
    shift
    rm -rf rust/target/nextest rust/target/debug/incremental rust/target/debug/examples
    if [ -d rust/target/saved-windows ]; then
      (cd rust/target/saved-windows && ls -1t | tail -n +251 | xargs rm -f 2>/dev/null || true)
    fi
    # Drop orphaned build directories and test binaries left behind by older Cargo.lock or Cargo.toml hashes.
    # Use --lib --bins --tests (matching cargo nextest --no-run) so examples and doc-tests are not compiled here.
    python3 - "$@" <<'PY'
import json, os, shutil, subprocess, sys
raw = sys.argv[1:]
run_clippy = True
extra = []
for arg in raw:
    if arg == "--no-clippy":
        run_clippy = False
    else:
        extra.append(arg)
active_files = set()
active_build_dirs = set()
cmds = [
    ["cargo", "test", "--workspace", "--locked", "--lib", "--bins", "--tests", "--no-run", "--message-format=json", *extra],
]
if run_clippy:
    cmds.append(["cargo", "clippy", "--workspace", "--locked", "--all-targets", "--message-format=json", *extra, "--", "-D", "warnings"])
for cmd in cmds:
    proc = subprocess.run(cmd, cwd="rust", stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        tail = [line.strip() for line in proc.stderr.splitlines() if line.strip()][-10:]
        detail = " | ".join(tail) if tail else f"exit code {proc.returncode}"
        print(f"::warning::build_dates.sh prune skipped ({' '.join(cmd[:2])} exited {proc.returncode}): {detail}", flush=True)
        sys.exit(0)
    for line in proc.stdout.splitlines():
        if not line.startswith("{"):
            continue
        msg = json.loads(line)
        paths = []
        if msg.get("reason") == "compiler-artifact":
            paths.extend(msg.get("filenames") or [])
            if msg.get("executable"):
                paths.append(msg["executable"])
        elif msg.get("reason") == "build-script-executed":
            if msg.get("out_dir"):
                paths.append(msg["out_dir"])
        for p in paths:
            norm = p.replace("\\", "/")
            active_files.add(os.path.basename(norm))
            marker = "/target/debug/build/"
            if marker in norm:
                rel = norm.split(marker, 1)[1].split("/")
                if len(rel) >= 2:
                    active_build_dirs.add((rel[0], rel[1]))

# Cargo 1.100+ build/<crate>/<hash> layout
build_root = "rust/target/debug/build"
if os.path.isdir(build_root) and len(active_build_dirs) > 100:
    removed_dirs = 0
    for crate in os.listdir(build_root):
        cpath = os.path.join(build_root, crate)
        if not os.path.isdir(cpath):
            continue
        for h in os.listdir(cpath):
            hpath = os.path.join(cpath, h)
            if os.path.isdir(hpath) and (crate, h) not in active_build_dirs:
                shutil.rmtree(hpath, ignore_errors=True)
                removed_dirs += 1
    if removed_dirs:
        print(f"Pruned {removed_dirs} stale build/<crate>/<hash> directories")

# Legacy target/debug/deps layout fallback
deps = "rust/target/debug/deps"
if os.path.isdir(deps):
    keep_ext = (".rlib", ".rmeta", ".so", ".dll", ".dylib", ".lib", ".a", ".d", ".exp", ".ilk")
    removed = 0
    saved = 0
    for name in os.listdir(deps):
        if name in active_files or name.startswith("build_script_") or name.endswith(keep_ext):
            continue
        path = os.path.join(deps, name)
        if os.path.isfile(path) and os.path.getsize(path) > 5 * 1024 * 1024:
            saved += os.path.getsize(path)
            os.remove(path)
            removed += 1
    if removed:
        print(f"Pruned {removed} stale binaries ({saved / (1024*1024):.1f} MB)")
PY
    find rust/target/debug -name '*.pdb' -delete 2>/dev/null || true
    du -sh rust/target/debug/* 2>/dev/null || true
    ;;
  pack)
    archive="$2"
    mkdir -p "$(dirname "$archive")"
    tar_bin=tar
    [ -x /usr/bin/tar ] && tar_bin=/usr/bin/tar
    du -sh rust/target 2>/dev/null || true
    "$tar_bin" -cf - rust/target | zstd -T0 -3 --long=28 -o "$archive"
    ls -lh "$archive"
    ;;
  unpack)
    archive="$2"
    if [ -f "$archive" ]; then
      tar_bin=tar
      [ -x /usr/bin/tar ] && tar_bin=/usr/bin/tar
      ls -lh "$archive"
      zstd -d --long=28 -c "$archive" | "$tar_bin" -xf -
      rm -f "$archive"
    fi
    ;;
esac
