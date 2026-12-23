"""joint.py against a real git repository and a stand-in for GitHub."""

import json
import os
import re
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path

import joint

ME = {k: v for who in ("AUTHOR", "COMMITTER") for k, v in ((f"GIT_{who}_NAME", "Test"), (f"GIT_{who}_EMAIL", "test@example.com"))}


def git(*args, cwd):
    return subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, text=True, check=True).stdout.strip()


class GitHub:
    """Answers what joint.py asks `gh`. A commit is red when it has a file called bad."""

    def __init__(self, bare):
        self.bare, self.prs, self.cancelled, self.pending, self.missing = bare, {}, [], False, False

    def add(self, n, branch, draft=True, repo="me/app"):
        self.prs[n] = dict(number=n, title=f"Change {n}", state="open", draft=draft, body="", html_url=f"https://example.com/{n}", base=dict(ref="master", repo=dict(full_name="me/app")), head=dict(ref=branch, label=f"me:{branch}", repo=dict(full_name=repo)))

    def pr(self, n):
        pr = self.prs[n]
        ref = f"refs/heads/{pr['head']['ref']}"
        if subprocess.run(["git", "-C", self.bare, "rev-parse", "-q", "--verify", ref], capture_output=True).returncode == 0:
            pr["head"]["sha"] = git("rev-parse", ref, cwd=self.bare)
            git("update-ref", f"refs/pull/{n}/head", ref, cwd=self.bare)
        # GitHub's "indirect merge"
        if pr["state"] == "open" and subprocess.run(["git", "-C", self.bare, "merge-base", "--is-ancestor", pr["head"]["sha"], "master"]).returncode == 0:
            pr["state"] = "merged"
        return pr

    def __call__(self, *args):
        if args[0] == "pr":
            return self.change(*args[1:])
        path = args[1].removeprefix("repos/{owner}/{repo}/")
        if m := re.fullmatch(r"pulls/(\d+)", path):
            return json.dumps(self.pr(int(m[1])))
        if path.startswith("pulls?"):
            return json.dumps([x for x in map(self.pr, list(self.prs)) if x["state"] == "open"])
        if path.startswith("rules/"):
            return json.dumps([dict(type="required_status_checks", parameters=dict(required_status_checks=[dict(context=c) for c in ("linux", "windows")]))])
        if m := re.match(r"commits/(\w+)/check-runs", path):
            red = "bad" in git("ls-tree", "--name-only", m[1], cwd=self.bare).split()
            checks = [dict(name="linux", status="completed", conclusion="failure" if red else "success")]
            if not self.missing:
                checks.append(dict(name="windows", status="in_progress" if self.pending else "completed", conclusion=None if self.pending else "success"))
            return json.dumps(dict(check_runs=checks))
        return json.dumps(dict(workflow_runs=[]))

    def change(self, what, *args):
        if what == "ready":
            self.prs[int(args[0])]["draft"] = False
        elif what == "close":
            self.prs[int(args[0])]["state"] = "closed"
            git("update-ref", "-d", f"refs/heads/{self.prs[int(args[0])]['head']['ref']}", cwd=self.bare)
        else:
            n = max(self.prs) + 1
            self.add(n, args[args.index("--head") + 1], draft=False)
            self.prs[n]["body"] = args[args.index("--body") + 1]
        return ""


class Joint(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, os.getcwd())
        os.environ.update(ME)
        self.bare, self.work = f"{tmp.name}/bare", Path(tmp.name, "work")
        subprocess.run(["git", "init", "-q", "--bare", "-b", "master", self.bare], check=True)
        subprocess.run(["git", "clone", "-q", self.bare, self.work], check=True, capture_output=True)
        os.chdir(self.work)
        git("checkout", "-q", "-B", "master", cwd=self.work)
        self.commit("start", "line\n")
        self.hub = GitHub(self.bare)
        old, joint.gh = joint.gh, self.hub
        self.addCleanup(setattr, joint, "gh", old)

    def commit(self, file, text, branch="master"):
        (self.work / file).write_text(text)
        git("add", file, cwd=self.work)
        git("commit", "-qm", file, cwd=self.work)
        git("push", "-q", "origin", f"HEAD:refs/heads/{branch}", cwd=self.work)

    def change(self, n, file=None, text="x\n", **kw):
        git("checkout", "-q", "--detach", "origin/master", cwd=self.work)
        self.commit(file or f"file{n}", text, f"change-{n}")
        self.hub.add(n, f"change-{n}", **kw)
        self.hub.pr(n)

    def go(self, *args):
        out = StringIO()
        with redirect_stdout(out):
            joint.main([str(a) for a in args])
        return out.getvalue()

    def merged(self):
        return [n for n in self.hub.prs if self.hub.pr(n)["state"] == "merged" and not self.hub.prs[n]["head"]["ref"].startswith("joint/")]

    def finish(self, step, limit=12):
        """Go on until no run is open and return how many runs it took."""
        runs = 1
        while any(x["state"] == "open" and x["head"]["ref"].startswith("joint/") for x in map(self.hub.pr, list(self.hub.prs))):
            before = len(self.hub.prs)
            if "red" in self.go():
                self.go(*step)
            runs += len(self.hub.prs) - before
            self.assertLess(runs, limit)
        return runs

    def test_green_lands_each_with_its_own_merge_commit(self):
        for n in (1, 2, 3):
            self.change(n)
        self.go(1, 2, 3)
        self.go()
        self.assertEqual(self.merged(), [1, 2, 3])
        log = git("log", "--first-parent", "--format=%s|%b", "-3", "master", cwd=self.bare).split("\n")
        self.assertEqual([x for x in log if x], [f"Merge pull request #{n} from me/change-{n}|Change {n}" for n in (3, 2, 1)])

    def test_what_lands_is_the_tested_commit(self):
        self.change(1)
        self.go(1)
        tested = self.hub.pr(2)["head"]["sha"]
        self.go()
        self.assertEqual(git("rev-parse", "master", cwd=self.bare), tested)

    def test_nothing_lands_while_a_required_check_runs_or_is_missing(self):
        self.change(1)
        self.go(1)
        for state in ("pending", "missing"):
            setattr(self.hub, state, True)
            self.assertIn("running windows", self.go())
            setattr(self.hub, state, False)
        self.assertEqual(self.merged(), [])

    def test_master_moving_starts_a_new_run(self):
        self.change(1)
        self.go(1)
        git("checkout", "-q", "--detach", "origin/master", cwd=self.work)
        self.commit("other", "x\n")
        self.assertIn("master moved", self.go())
        self.assertEqual(self.merged(), [])
        self.go()
        self.assertEqual(self.merged(), [1])
        self.assertIn("other", git("ls-tree", "--name-only", "master", cwd=self.bare))

    def test_master_moving_at_the_last_moment_is_refused_by_git(self):
        self.change(1)
        self.change(2)
        self.go(1, 2)
        real = self.hub.change

        def race(what, *args):
            if what == "ready" and not self.merged():
                git("checkout", "-q", "--detach", "origin/master", cwd=self.work)
                self.commit(f"late{args[0]}", "x\n")
            return real(what, *args)

        self.hub.change = race
        self.assertIn("master moved", self.go())
        self.assertEqual(self.merged(), [])

    def test_a_new_push_to_one_of_them_starts_a_new_run(self):
        self.change(1)
        self.go(1)
        git("checkout", "-q", "--detach", "origin/change-1", cwd=self.work)
        self.commit("more", "x\n", "change-1")
        before = git("rev-parse", "master", cwd=self.bare)
        self.assertIn("#1 changed", self.go())
        self.assertEqual(git("rev-parse", "master", cwd=self.bare), before)

    def test_a_conflict_stays_out_and_says_with_what(self):
        self.change(1, "start", "one\n")
        self.change(2, "start", "two\n")
        self.change(3)
        self.change(4)
        git("checkout", "-q", "--detach", "origin/master", cwd=self.work)
        self.assertIn("#2 stays out: it conflicts with #1 in start", self.go(1, 2, 3))
        self.go()
        self.assertEqual(self.merged(), [1, 3])
        self.assertIn("#2 stays out: it conflicts with master in start", self.go(2, 4))

    def test_a_fork_stays_out(self):
        self.change(1, repo="stranger/app")
        self.assertIn("#1 stays out: it comes from a fork", self.go(1))
        self.assertEqual(len(self.hub.prs), 1)

    def test_splitting_finds_the_red_one_wherever_it_is(self):
        for bad in range(1, 11):
            with self.subTest(bad=bad):
                self.setUp()
                for n in range(1, 11):
                    self.change(n, "bad" if n == bad else None)
                self.go(*range(1, 11))
                self.assertLessEqual(self.finish(["--split"]), 6)
                self.assertEqual(self.merged(), [n for n in range(1, 11) if n != bad])

    def test_two_red_ones(self):
        for n in range(1, 7):
            self.change(n, "bad" if n in (2, 5) else None, text=f"{n}\n" if n not in (2, 5) else "same\n")
        self.go(*range(1, 7))
        self.finish(["--split"])
        self.assertEqual(self.merged(), [1, 3, 4, 6])

    def test_without_takes_one_more_run(self):
        for n in range(1, 6):
            self.change(n, "bad" if n == 3 else None)
        self.go(*range(1, 6))
        self.assertEqual(self.finish(["--without", 3]), 2)
        self.assertEqual(self.merged(), [1, 2, 4, 5])

    def test_the_bisect_hint_finds_the_red_one(self):
        for n in range(1, 6):
            self.change(n, "bad" if n == 4 else None)
        self.go(*range(1, 6))
        start = re.search(r"git fetch.*", self.go())[0]
        subprocess.run(start, shell=True, check=True, capture_output=True)
        out = git("bisect", "run", "sh", "-c", "! test -e bad", cwd=self.work)
        self.assertRegex(out, r"(?s)first (?:'bad'|bad) commit.*pull request #4 ")


if __name__ == "__main__":
    unittest.main()
