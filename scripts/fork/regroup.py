#!/usr/bin/env python3
"""Regroup the fork's history into one commit per topic, by path; the final tree equals <tip>'s.

Usage: regroup.py <base> <tip> [--map FILE]
       regroup.py --self-test

Every path that differs between <base> and <tip> goes to the first topic in the map
(scripts/fork/regroup-map.toml by default) whose glob matches it (fnmatch, so * also matches
"/"). Unmatched paths share a temporary topic and are listed on stderr for the next map update.
Starting from <base>, each topic in map order becomes one commit that sets its paths to <tip>'s content
(deletions included); topics with "last = true" are matched in map order like the rest but
committed after all others, so shared wiring files (locales, lib.rs, bindings) can sit at the
top of the map and still win their paths. Commits are built with read-tree/update-index/
commit-tree (no hooks), authored and committed by the repository's user.email (it must be a
noreply address), dated with <tip>'s committer date so the same input gives the same SHAs.
Prints the new tip SHA; no ref is touched. Intermediate commits need not build.
"""
import fnmatch
import os
import pathlib
import subprocess
import sys
import tempfile
import tomllib

ZERO = "0" * 40


def git(*args, env=None, inp=None):
    r = subprocess.run(["git", *args], capture_output=True, input=inp, env=env)
    if r.returncode:
        sys.exit(f"git {' '.join(args)}: {r.stderr.decode().strip()}")
    return r.stdout.decode()


def changes(base, tip):
    """{path: (mode, sha)} for every differing path; mode "0" means deleted at tip."""
    out = {}
    raw = git("diff-tree", "-r", "-z", "--raw", "--no-renames", base, tip).split("\0")
    for meta, path in zip(raw[0:-1:2], raw[1::2]):
        _, new_mode, _, new_sha, status = meta.lstrip(":").split(" ")
        out[path] = ("0", ZERO) if status == "D" else (new_mode, new_sha)
    return out


def assign(paths, topics):
    groups, unmatched = {t["name"]: [] for t in topics}, []
    for p in sorted(paths):
        t = next((t for t in topics if any(fnmatch.fnmatchcase(p, g) for g in t["globs"])), None)
        (groups[t["name"]] if t else unmatched).append(p)
    return groups, unmatched


def regroup(base, tip, map_file):
    topics = tomllib.loads(pathlib.Path(map_file).read_text())["topic"]
    base, tip = git("rev-parse", base + "^{commit}").strip(), git("rev-parse", tip + "^{commit}").strip()
    if subprocess.run(["git", "merge-base", "--is-ancestor", base, tip]).returncode:
        sys.exit(f"{base} is not an ancestor of {tip}: the regrouped history would revert upstream commits")
    diff = changes(base, tip)
    groups, unmatched = assign(diff, topics)
    if unmatched:
        print("paths no topic matches (add them to the map):\n  " + "\n  ".join(unmatched), file=sys.stderr)
        topics.append({"name": "未歸類"})
        groups["未歸類"] = unmatched
    email = git("config", "user.email").strip()
    if not email.endswith("@users.noreply.github.com"):
        sys.exit(f"user.email {email} is not a GitHub noreply address")
    name, date = git("config", "user.name").strip(), git("log", "-1", "--format=%cI", tip).strip()
    order = [t for t in topics if not t.get("last")] + [t for t in topics if t.get("last")]
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ, GIT_INDEX_FILE=os.path.join(tmp, "index"),
                   GIT_AUTHOR_NAME=name, GIT_AUTHOR_EMAIL=email, GIT_AUTHOR_DATE=date,
                   GIT_COMMITTER_NAME=name, GIT_COMMITTER_EMAIL=email, GIT_COMMITTER_DATE=date)
        git("read-tree", base, env=env)
        head, made = base, []
        for t in order:
            paths = groups[t["name"]]
            if not paths:
                continue
            # Deletions first: a path can turn from a file into a directory or back.
            paths = sorted(paths, key=lambda p: diff[p][0] != "0")
            info = "".join(f"{diff[p][0]} {diff[p][1]}\t{p}\0" for p in paths)
            git("update-index", "-z", "--index-info", env=env, inp=info.encode())
            tree = git("write-tree", env=env).strip()
            msg = f"fork: {t['name']}（{len(paths)} 個路徑）\n\n{t.get('about', '').strip()}\n".rstrip() + "\n"
            head = git("commit-tree", tree, "-p", head, env=env, inp=msg.encode()).strip()
            made.append((head, paths))
    if git("rev-parse", head + "^{tree}").strip() != git("rev-parse", tip + "^{tree}").strip():
        sys.exit(f"regrouped tree {head} differs from {tip}'s")
    seen = []
    for sha, _ in made:
        seen += git("diff-tree", "-r", "-z", "--no-commit-id", "--name-only", "--no-renames", sha).split("\0")[:-1]
    if len(seen) != len(set(seen)) or set(seen) != set(diff):
        sys.exit("some path is not changed by exactly one regrouped commit")
    for (sha, paths), t in zip(made, [t for t in order if groups[t["name"]]]):
        print(f"{sha[:10]} {len(paths):4} {t['name']}", file=sys.stderr)
    return head


def self_test():
    with tempfile.TemporaryDirectory() as repo:
        def run(*a, inp=None):
            return subprocess.run(a, cwd=repo, check=True, capture_output=True, text=True, input=inp).stdout.strip()

        def write(path, text):
            p = pathlib.Path(repo, path)
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text)

        run("git", "init", "-q")
        run("git", "config", "user.name", "t")
        run("git", "config", "user.email", "1+t@users.noreply.github.com")
        for f in ("a/one.txt", "a/gone.txt", "b/two.txt", "lib.rs", "x"):
            write(f, f + "\n")
        run("git", "add", "-A")
        run("git", "commit", "-qm", "base")
        base = run("git", "rev-parse", "HEAD")
        write("a/one.txt", "changed\n")
        os.remove(pathlib.Path(repo, "a/gone.txt"))
        os.chmod(pathlib.Path(repo, "b/two.txt"), 0o755)
        write("b/new.txt", "new\n")
        write("lib.rs", "wired\n")
        os.symlink("a/one.txt", pathlib.Path(repo, "link"))
        os.remove(pathlib.Path(repo, "x"))
        write("x/inside.txt", "file became a directory\n")
        run("git", "add", "-A")
        run("git", "commit", "-qm", "tip1")
        run("git", "commit", "-q", "--allow-empty", "-m", "fixup! tip1")
        tip = run("git", "rev-parse", "HEAD")
        good = pathlib.Path(repo, "map.toml")
        short = ('[[topic]]\nname = "wiring"\nlast = true\nglobs = ["*lib.rs"]\n'
                 '[[topic]]\nname = "A"\nglobs = ["a/*", "link", "x*"]\n')
        good.write_text(short + '[[topic]]\nname = "B"\nglobs = ["b/*", "*.rs"]\n')
        cwd = os.getcwd()
        os.chdir(repo)
        try:
            head = regroup(base, tip, good)
            log = run("git", "log", "--format=%s", f"{base}..{head}").split("\n")
            assert log == ["fork: wiring（1 個路徑）", "fork: B（2 個路徑）", "fork: A（5 個路徑）"], log
            assert run("git", "diff-tree", "-r", "--name-only", "--no-commit-id", head) == "lib.rs"
            assert regroup(base, tip, good) == head, "same input must give the same SHA"
            try:
                regroup(tip, base, good)
                raise AssertionError("a base that is not an ancestor must fail")
            except SystemExit as e:
                assert "not an ancestor" in str(e), e
            pathlib.Path("short.toml").write_text(short)
            result = subprocess.run([sys.executable, __file__, base, tip, "--map", "short.toml"],
                                    capture_output=True, text=True)
            assert result.returncode == 0, result.stderr
            folded = result.stdout.strip()
            reported = [line.strip() for line in result.stderr.splitlines() if line.startswith("  ")]
            assert reported == ["b/new.txt", "b/two.txt"], result.stderr
            assert run("git", "rev-parse", f"{folded}^{{tree}}") == run("git", "rev-parse", f"{tip}^{{tree}}")
            log = run("git", "log", "--format=%s", f"{base}..{folded}").splitlines()
            assert log == ["fork: wiring（1 個路徑）", "fork: 未歸類（2 個路徑）", "fork: A（5 個路徑）"], log
            assert run("git", "diff", "--name-only", folded + "^^", folded + "^").splitlines() == [
                "b/new.txt", "b/two.txt"]
        finally:
            os.chdir(cwd)
    print("self-test ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit(0)
    args = sys.argv[1:]
    map_file = pathlib.Path(__file__).with_name("regroup-map.toml")
    if "--map" in args:
        i = args.index("--map")
        map_file = args[i + 1]
        del args[i:i + 2]
    if len(args) != 2:
        sys.exit(__doc__)
    print(regroup(args[0], args[1], map_file))
