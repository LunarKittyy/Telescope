#!/usr/bin/env python3
"""Test several finished pull requests in one run and land them together.

Merges them one after another onto the current master and opens one ready pull request for the result. Once its checks are
green, master moves to exactly that commit and GitHub marks each pull request in it as merged. Your checkout isn't touched.
The state is in the joint pull request's text and any computer can go on with it.

Usage: joint.py 12 15 18        start a run with these pull requests (drafts are fine)
       joint.py                 show how the run is doing and land it when it's green
       joint.py --again         red from a flaky test: run the failed jobs again
       joint.py --without 15    leave this one out and run the others again
       joint.py --split         search on GitHub: run the first half and narrow it down from there
       joint.py --dry-run 12 15 only try the merges
"""

import argparse
import json
import re
import subprocess
import sys

STATE = re.compile(r"<!-- joint (\{.*?\}) -->")
OK = ("success", "skipped", "neutral")


def run(*cmd, check=True):
    done = subprocess.run(cmd, capture_output=True, text=True)
    if check and done.returncode:
        sys.exit(f"{' '.join(cmd[:4])} failed: {done.stderr.strip() or done.stdout.strip()}")
    return done


def git(*args):
    return run("git", *args).stdout.strip()


def gh(*args):
    return run("gh", *args).stdout.strip()


def api(path):
    return json.loads(gh("api", f"repos/{{owner}}/{{repo}}/{path}"))


def names(prs):
    return ", ".join(f"#{n}" for n in prs) or "none"


def ours(pr):
    """A fork's code would run with this repository's secrets and rights."""
    return (pr["head"]["repo"] or {}).get("full_name") == pr["base"]["repo"]["full_name"]


def fetch(prs):
    git("fetch", "-q", "origin", "+refs/heads/master:refs/remotes/origin/master", *(f"+refs/pull/{n}/head:refs/joint/{n}" for n in prs))


def build(prs):
    """Merge each pull request onto master in turn: the last commit, the ones that are in, the ones that aren't and why."""
    fetch(prs)
    tip = git("rev-parse", "origin/master")
    taken, out = [], []
    for n in prs:
        pr, head = api(f"pulls/{n}"), git("rev-parse", f"refs/joint/{n}")
        if pr["state"] != "open" or pr["base"]["ref"] != "master":
            out.append((n, "it isn't open for master"))
            continue
        if not ours(pr):
            out.append((n, "it comes from a fork, merge that one on its own"))
            continue
        merged = run("git", "merge-tree", "--write-tree", "--name-only", "--no-messages", tip, head, check=False)
        if merged.returncode > 1:
            sys.exit(f"git merge-tree failed: {merged.stderr.strip()}")
        tree, *files = merged.stdout.splitlines()
        if merged.returncode:
            alone = run("git", "merge-tree", "--write-tree", "origin/master", head, check=False).returncode == 0
            more = f" and {len(files) - 3} more" if len(files) > 3 else ""
            out.append((n, f"it conflicts with {names(taken) if alone else 'master'} in {', '.join(files[:3])}{more}"))
            continue
        title = f"Merge pull request #{n} from {pr['head']['label'].replace(':', '/')}"
        tip = git("commit-tree", tree, "-p", tip, "-p", head, "-m", title, "-m", pr["title"])
        taken.append(n)
    return tip, taken, out


def start(test, suspects=(), rest=(), dry=False):
    """Open a joint pull request for `test`. When suspects are given, master + test + suspects is known to be red."""
    tip, taken, out = build(test)
    for n, why in out:
        print(f"#{n} stays out: {why}")
    if not taken:
        return start([*suspects, *rest], dry=dry) if suspects or rest else print("Nothing to run")
    if dry:
        return print(f"{names(taken)} would go into one run")
    for n in taken:
        stop_own_checks(git("rev-parse", f"refs/joint/{n}"))
    branch = f"joint/{tip[:9]}"
    git("push", "-q", "origin", f"{tip}:refs/heads/{branch}")
    state = json.dumps({"test": taken, "suspects": list(suspects), "rest": list(rest)})
    text = f"<!-- joint {state} -->\nTests {names(taken)} together. Next: {names([*suspects, *rest])}.\n\n`tools/joint.py` lands them when every check is green. A merge before that makes it start again."
    print(gh("pr", "create", "--base", "master", "--head", branch, "--title", f"Joint run of {names(taken)}", "--body", text))


def stop_own_checks(sha):
    """The joint run tests the same changes. The checks of the single pull request would only take its machines."""
    for r in api(f"actions/runs?head_sha={sha}&event=pull_request&per_page=100")["workflow_runs"]:
        if r["status"] != "completed":
            run("gh", "api", "-X", "POST", f"repos/{{owner}}/{{repo}}/actions/runs/{r['id']}/cancel", check=False)


def result(sha):
    """How a commit is doing (running, green or red), its runs and the names of the checks that aren't green."""
    runs = api(f"actions/runs?head_sha={sha}&event=pull_request&per_page=100")["workflow_runs"]
    checks = api(f"commits/{sha}/check-runs?per_page=100")["check_runs"]
    bad = [c["name"] for c in checks if c["status"] == "completed" and c["conclusion"] not in OK]
    if bad:
        return "red", runs, bad
    rules = [r for r in api("rules/branches/master") if r["type"] == "required_status_checks"]
    needed = {c["context"] for r in rules for c in r["parameters"]["required_status_checks"]}
    if not needed:
        sys.exit("master has no required checks, nothing says when a run is done")
    # A check that isn't there yet counts as running
    missing = needed - {c["name"] for c in checks if c["status"] == "completed"}
    if missing or any(x["status"] != "completed" for x in [*runs, *checks]):
        return "running", runs, sorted(missing)
    return "green", runs, []


def land(pr, state):
    sha = pr["head"]["sha"]
    fetch(state["test"])
    git("fetch", "-q", "origin", sha)
    inside = git("rev-list", f"origin/master..{sha}").split()
    moved = run("git", "merge-base", "--is-ancestor", "origin/master", sha, check=False).returncode
    prs = {n: api(f"pulls/{n}") for n in state["test"]}
    changed = [n for n, x in prs.items() if x["state"] != "open" or git("rev-parse", f"refs/joint/{n}") not in inside]
    if not moved and not changed:
        for n in [n for n, x in prs.items() if x["draft"]]:
            gh("pr", "ready", str(n))
        # Without force, git refuses this when master moved in the meantime
        moved = run("git", "push", "-q", "origin", f"{sha}:refs/heads/master", check=False).returncode
    if moved or changed:
        print(f"Not landed: {'master moved' if moved else names(changed) + ' changed'} since the run started. Running again")
        close(pr)
        return start(**state)
    print(f"Landed {names(state['test'])}")
    git("push", "-q", "origin", "--delete", pr["head"]["ref"])
    suspects, rest = state["suspects"], state["rest"]
    if len(suspects) == 1:
        print(f"#{suspects[0]} is the red one")
        suspects = []
    if suspects:
        half = (len(suspects) + 1) // 2
        start(suspects[:half], suspects[half:], rest)
    elif rest:
        start(rest)


def close(pr):
    gh("pr", "close", str(pr["number"]), "--delete-branch")


def split(pr, state):
    test, later = state["test"], [*state["suspects"], *state["rest"]]
    close(pr)
    if len(test) == 1:
        print(f"#{test[0]} is the red one")
        return start(later) if later else None
    half = (len(test) + 1) // 2
    start(test[:half], test[half:], later)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("prs", nargs="*", type=int)
    p.add_argument("--without", nargs="+", type=int, default=[], metavar="PR")
    for flag in ("again", "split", "dry-run"):
        p.add_argument(f"--{flag}", action="store_true")
    a = p.parse_args(argv)
    if a.dry_run:
        return start(a.prs, dry=True)
    going = [x for x in api("pulls?state=open&per_page=100") if x["head"]["ref"].startswith("joint/") and ours(x)]
    if not going:
        return start(a.prs) if a.prs else p.print_help()
    pr = going[0]
    state = json.loads(STATE.search(pr["body"])[1])
    if a.prs:
        sys.exit(f"A run is going already, finish that one first: {pr['html_url']}")
    if a.without:
        close(pr)
        return start([n for n in [*state["test"], *state["suspects"], *state["rest"]] if n not in a.without])
    how, runs, which = result(pr["head"]["sha"])
    print(f"{names(state['test'])}: {how} {', '.join(which)}\n{pr['html_url']}")
    if how == "green":
        land(pr, state)
    elif how == "red" and a.again:
        failed = [r for r in runs if r["status"] == "completed" and r["conclusion"] not in OK]
        for r in failed:
            gh("run", "rerun", str(r["id"]), "--failed")
        print("Running the failed jobs again" if failed else "The rest of that run has to finish first")
    elif how == "red" and a.split:
        split(pr, state)
    elif how == "red":
        print(f"""Find the red one on this computer with the test that failed:
  git fetch origin master {pr['head']['ref']} && git bisect start --first-parent {pr['head']['sha'][:9]} origin/master
  git bisect run cargo nextest run --manifest-path rust/Cargo.toml --workspace --no-tests=pass -E 'test(NAME)'
Then joint.py --without NUMBER. If the test passes here, joint.py --again. If it only fails on GitHub, joint.py --split""")


if __name__ == "__main__":
    main()
