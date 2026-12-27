#!/usr/bin/env python3
"""Random ClipCode round trips, judged by files and Git objects instead of by what ClipCode reports.

  cargo build -p ide-host --example clip_driver
  python3 clipcode-roundtrip.py branch   # copy a branch, restore it, compare (300 cases)
  python3 clipcode-roundtrip.py flow     # 200 flows of 30 steps against a model of two repositories

The seed fixes every case, so a failure repeats. Exits 1 when a result is wrong although ClipCode reported success.
"""
import argparse, collections, functools, hashlib, json, os, random, shutil, subprocess, sys, tempfile, zlib
from pathlib import Path

os.environ.update(GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0", LC_ALL="en_US.UTF-8")


class Driver:
    def __init__(self, path):
        self.process = subprocess.Popen([path], stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def __call__(self, repo, op, **fields):
        self.process.stdin.write(json.dumps({"repo": str(repo), "op": op, **fields}).encode() + b"\n")
        self.process.stdin.flush()
        line = self.process.stdout.readline()
        if not line:
            sys.exit(f"the driver exited during {op}")
        return json.loads(line)


def git(repo, *args, data=None):
    return subprocess.run(["git", *args], cwd=repo, input=data, capture_output=True, check=True).stdout


# ---- branch: one commit copied as a branch and restored


CONFIGS = ["", "format.subjectPrefix=TEAM", "format.signOff=true", "format.noprefix=true", "diff.noprefix=true",
           "diff.mnemonicPrefix=true", "diff.context=0", "core.autocrlf=true", "core.quotePath=false",
           "i18n.commitEncoding=UTF-8", "am.keepcr=true"]
FILES = "lf rename mode bin dir case name none attr crlf big5 blank space".split()
CONTENT = {"crlf": b"l1\r\nl2\r\n", "big5": bytes.fromhex("a4a4a4e50a"), "bin": b"\0\xff\n", "none": b"end",
           "blank": b"", "space": b"x \n", "lf": b"x\n"}
MESSAGES = ["subject", "[FIX] keep my tag", "title\n\nbefore\n---\nafter", "title\n\nbase-commit: 1234567890",
            "multi\nline\n\nbody", "", "title\n\ndiff --git a/x b/x\n+line", "title\n\nSigned-off-by: A <a@b.c>",
            "修正 😀", "Re: reply", "title\n\nFrom someone", "title\n\n> quote", "title\n\ntrailing  ",
            "title\n\n-- \nfooter", "title\n\n+++ example", "title\n\nIndex: abc", "title\n\nplain --- text"]
HISTORY = ["tree", "author", "email", "date", "message"]


def commit_all(repo, message):
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "--allow-empty-message", "--cleanup=verbatim", "-F", "-",
        data=(message + "\n").encode() if message else b"")


def history(repo, rev):
    return git(repo, "log", "--format=%T%x00%an%x00%ae%x00%ai%x00%B%x00", rev).split(b"\0")


def change(repo, kind):
    base = repo / "base"
    if kind == "rename":
        git(repo, "mv", "base", "new")
        (repo / "new").write_bytes(b"one\ntwo\nthree\nnew\n")
    elif kind == "mode":
        base.chmod(0o755)
    elif kind == "case":
        git(repo, "mv", "-f", "base", "Base")
    elif kind == "dir":
        base.unlink()
        base.mkdir()
        (base / "x").write_bytes(b"z")
    elif kind == "attr":
        (repo / ".gitattributes").write_text("a text eol=crlf\n")
        (repo / "a").write_bytes(b"abc\r\n")
    elif kind == "name":
        (repo / "中文 file 😀.txt").write_text("測試\n")
    else:
        (repo / "a").write_bytes(CONTENT[kind])


def branch_case(call, repo, config, kind, message, main):
    """What differs after the restore; None when ClipCode refused."""
    git(repo, "init", "-q", "-b", main)
    (repo / "base").write_text("one\ntwo\nthree\nfour\n")
    commit_all(repo, "root")
    git(repo, "switch", "-qc", "topic")
    if config:
        git(repo, "config", *config.split("=", 1))
    change(repo, kind)
    commit_all(repo, message)
    copied = call(repo, "copy_branch", branch="topic")
    git(repo, "switch", "-q", main)
    restored = call(repo, "paste_branch", text=copied.get("text", ""), branch="restored")
    if "error" in copied or "error" in restored:
        return None
    wrong = [] if copied["commits"] == restored["commits"] == 1 else ["count"]
    if git(repo, "status", "--porcelain", "-b") != b"## restored\n":
        wrong.append("state")
    source, result = history(repo, "topic"), history(repo, "HEAD")
    return wrong + [name for name, a, b in zip(HISTORY, source, result) if a != b]


def run_branch(call, scratch, seed, count):
    rng, totals = random.Random(seed), collections.Counter()
    for i in range(count):
        case = rng.choice(CONFIGS), rng.choice(FILES), rng.choice(MESSAGES), rng.choice(["main", "master", "develop"])
        repo = scratch / str(i)
        repo.mkdir()
        wrong = branch_case(call, repo, *case)
        kind = "refused" if wrong is None else "WRONG" if wrong else "same"
        totals[kind] += 1
        if kind != "same":
            print(i, kind, *(wrong or []), case)
        shutil.rmtree(repo)
    print(dict(totals))
    return totals["WRONG"]


# ---- flow: many steps in a source and a destination repository, each checked against a model


def blob(data):
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def blobs(files):
    return {path: blob(data) for path, data in files.items()}


@functools.lru_cache(1000)
def read_object(repo, sha):
    # Read directly: a git process per check would take most of the run.
    return zlib.decompress((repo / ".git/objects" / sha[:2] / sha[2:]).read_bytes()).split(b"\0", 1)[1]


def read_tree(repo, sha, prefix=""):
    data, out = read_object(repo, sha), {}
    while data:
        entry, data = data.split(b"\0", 1)
        mode, name = entry.decode().split(" ", 1)
        child, data = data[:20].hex(), data[20:]
        out.update(read_tree(repo, child, prefix + name + "/") if mode == "40000" else {prefix + name: child})
    return out


def commit_tree(repo, sha):
    return read_tree(repo, read_object(repo, sha).splitlines()[0].decode()[5:])


def read_index(repo):
    data = (repo / ".git/index").read_bytes()
    count, data, out = int.from_bytes(data[8:12], "big"), data[12:], {}
    for _ in range(count):
        end = data.index(0, 62)
        out[data[62:end].decode()] = data[40:60].hex()
        data = data[(end // 8 + 1) * 8:]
    return out


def read_files(repo):
    return {str(p.relative_to(repo)): p.read_bytes() for p in repo.rglob("*") if ".git" not in p.parts and p.is_file()}


class Repo:
    """A repository and what its files, index, HEAD tree and refs should be."""

    def __init__(self, scratch):
        self.path = Path(tempfile.mkdtemp(dir=scratch))
        self.files = {"base": b"base", "data/a": b"a", "data/b": b"b", "edit": b"0"}
        git(self.path, "init", "-qb", "main", "--object-format=sha1")
        git(self.path, "config", "user.name", "Sample")
        git(self.path, "config", "user.email", "test@example.org")
        for name, data in self.files.items():
            self.write(name, data)
        commit_all(self.path, "base")
        self.index, self.head, self.branch = self.files.copy(), self.files.copy(), "main"
        self.refs = {"heads/main": self.rev("HEAD")}
        self.stats = self.read_stats()

    def write(self, name, data):
        path = self.path / name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(data)

    def edit(self, data, stage=False):
        self.write("edit", data)
        self.files["edit"] = data
        if stage:
            git(self.path, "add", "edit")
            self.index["edit"] = data

    def rev(self, name):
        return git(self.path, "rev-parse", name).decode().strip()

    def read_stats(self):
        stats = {name: (self.path / name).stat() for name in read_files(self.path)}
        return {name: (s.st_mode, s.st_mtime_ns) for name, s in stats.items()}

    def commit(self, message):
        git(self.path, "commit", "--allow-empty", "-qm", message)
        self.refs["heads/" + self.branch] = self.rev("HEAD")
        self.head = self.index.copy()
        return self.refs["heads/" + self.branch]

    def check(self, touched):
        assert read_files(self.path) == self.files, "files"
        stats = self.read_stats()
        assert all(stats.get(n) == s for n, s in self.stats.items() if n not in touched), "untouched file rewritten"
        self.stats = stats
        assert read_index(self.path) == blobs(self.index), "index"
        root = self.path / ".git/refs"
        assert {str(p.relative_to(root)): p.read_text().strip() for p in root.rglob("*") if p.is_file()} == self.refs, "refs"
        assert (self.path / ".git/HEAD").read_text().strip() == "ref: refs/heads/" + self.branch, "HEAD"
        assert commit_tree(self.path, self.refs["heads/" + self.branch]) == blobs(self.head), "commit"


STEPS = ("edit add unstaged staged file folder preview cancel paste repeat delete rename commit switch stash commits "
         "replay").split()


def flow(call, scratch, seed, steps):
    source, target = Repo(scratch), Repo(scratch)
    try:
        clip, payload = {"data/a": b"a"}, call(source.path, "copy_files", paths=["data/a"])["text"]
        preview = commit = None
        for step, op in steps:
            touched_source, touched_target = set(), set()
            fresh = str(seed * 100 + step).encode()
            if op == "edit":
                source.edit(fresh)
                touched_source.add("edit")
            elif op == "add":
                source.edit(source.files["edit"], stage=True)
                touched_source.add("edit")
            elif op in ("unstaged", "staged"):
                staged = op == "staged"
                new, old = (source.index, source.head) if staged else (source.files, source.index)
                if new["edit"] == old["edit"]:
                    source.edit(fresh, stage=staged)
                    touched_source.add("edit")
                clip, preview = {"edit": new["edit"]}, None
                copied = call(source.path, "copy_" + op, paths=["edit"])
                assert copied.get("files") == 1, copied
                payload = copied["text"]
            elif op in ("file", "folder"):
                path = "data" if op == "folder" else "data/b"
                clip, preview = {n: d for n, d in source.files.items() if n.startswith(path)}, None
                copied = call(source.path, "copy_files", paths=[path])
                assert copied["files"] == len(clip), copied
                payload = copied["text"]
            elif op in ("preview", "cancel", "paste", "repeat"):
                for _ in range(2 if op == "repeat" else 1):
                    shown, preview = preview or call(target.path, "preview", text=payload), None
                    assert len(shown["files"]) == len(clip), shown
                    if op == "preview":
                        preview = shown
                    elif op != "cancel":
                        done = call(target.path, "apply", id=shown["id"], rows=len(clip))
                        existing = len(set(target.files) & set(clip))
                        counts = [done.get(k) for k in ("created", "overwritten", "skipped")]
                        assert counts == [len(clip) - existing, existing, 0], done
                        target.files.update(clip)
                        touched_target.update(clip)
            elif op in ("delete", "rename"):
                preview = None
                name = next((n for n in target.files if n != "base"), next(iter(target.files)))
                touched_target.add(name)
                data = target.files.pop(name)
                if op == "rename" or not target.files:
                    (target.path / name).rename(target.path / f"new{step}")
                    target.files[f"new{step}"] = data
                else:
                    (target.path / name).unlink()
            elif op == "commit":
                source.commit("save")
            elif op == "switch":
                tip, source.branch = source.refs["heads/" + source.branch], f"side{step}"
                git(source.path, "switch", "-qc", source.branch)
                source.refs["heads/" + source.branch] = tip
            elif op == "stash":
                if source.files == source.head == source.index:
                    source.edit(fresh)
                git(source.path, "stash", "push", "-q")
                source.refs["stash"] = source.rev("refs/stash")
                assert commit_tree(source.path, source.refs["stash"]) == blobs(source.files), "stash"
                source.files, source.index = source.head.copy(), source.head.copy()
                touched_source.add("edit")
            elif op == "commits" or not commit:
                source.edit(fresh, stage=True)
                touched_source.add("edit")
                copied = call(source.path, "copy_commit", rev=source.commit("send"))
                assert copied.get("commits") == 1, copied
                commit = copied["text"], fresh
            else:
                preview = None
                shown = call(target.path, "preview", text=commit[0])
                done = call(target.path, "apply", id=shown["id"], rows=len(shown["files"]))
                assert not done.get("errors") and len(done.get("commits", [])) == 1, done
                sha = done["commits"][0]
                parent = b"parent " + target.refs["heads/main"].encode()
                body = read_object(target.path, sha)
                assert body.splitlines()[1] == parent and body.endswith(b"\n\nsend\n"), "replayed commit"
                target.refs["heads/main"] = sha
                target.head["edit"] = target.index["edit"] = target.files["edit"] = commit[1]
                touched_target.add("edit")
            source.check(touched_source)
            target.check(touched_target)
    except (AssertionError, KeyError) as e:
        return f"step {step} {op}: {type(e).__name__} {str(e)[:200]}"
    finally:
        shutil.rmtree(source.path)
        shutil.rmtree(target.path)


def run_flow(call, scratch, seed, count):
    # The checker must notice a wrong file before its silence means anything.
    probe = Repo(scratch)
    probe.write("base", b"bad")
    try:
        probe.check(set())
    except AssertionError:
        pass
    else:
        sys.exit("the checker missed a changed file")
    rng, failed = random.Random(seed), 0
    for i in range(count):
        ops = STEPS + rng.choices(STEPS, k=13)
        rng.shuffle(ops)
        steps = list(enumerate(ops))
        if flow(call, scratch, i, steps):
            for step in steps[:]:
                shorter = [s for s in steps if s != step]
                if flow(call, scratch, i, shorter):
                    steps = shorter
            print(i, flow(call, scratch, i, steps), [op for _, op in steps])
            failed += 1
    print({"flows": count, "failed": failed})
    return failed


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("mode", choices=["branch", "flow"])
    parser.add_argument("--driver", default="target/debug/examples/clip_driver")
    parser.add_argument("--seed", type=int)
    parser.add_argument("--count", type=int)
    args = parser.parse_args()
    if args.mode == "branch":
        os.environ.update(GIT_AUTHOR_NAME="A. Writer", GIT_AUTHOR_EMAIL="a@example.org", GIT_COMMITTER_NAME="Editor",
                          GIT_COMMITTER_EMAIL="e@example.org", GIT_AUTHOR_DATE="1711111111 -0330",
                          GIT_COMMITTER_DATE="1722222222 +0545")
    run, seed, count = (run_branch, 1227, 300) if args.mode == "branch" else (run_flow, 122702, 200)
    with tempfile.TemporaryDirectory() as scratch:
        call = Driver(Path(args.driver).resolve())
        sys.exit(1 if run(call, Path(scratch).resolve(), args.seed or seed, args.count or count) else 0)


if __name__ == "__main__":
    main()
