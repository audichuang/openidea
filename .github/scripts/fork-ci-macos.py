#!/usr/bin/env python3
"""Whether a PR touches what only the macOS job builds or runs: prints true or false, reasons on stderr.

Usage: fork-ci-macos.py <base> <head>, changed paths NUL-separated on stdin (fork-ci-scope.sh, which runs the
macOS job when this fails). Each path is read on both sides, so removing macOS code counts too. It judges by
content, a whole file at a time, and answers true when it cannot tell. It cannot see macOS code elsewhere that
breaks on a change to a shared signature: the develop push's run catches that.
"""
import posixpath
import re
import subprocess
import sys

# Linux counts: not(linux) or an else branch inside cfg(unix) is macOS only. So does the CPU: only that runner is arm64.
CFG = re.compile(r'target_(os|vendor|arch|env|abi)\s*=\s*"(?!windows|wasm|android|ios|sim)\w*"|consts::(OS|ARCH)\b')
WORDS = re.compile(r"macos|darwin|apple|xcrun|osascript|cocoa|appkit|objc", re.I)
ATTRS = r"((?:#\[(?:[^\[\]]|\[[^\]]*\])*\]\s*(?://[^\n]*\n\s*)*)+)"
MOD = re.compile(ATTRS + r"(?:pub(?:\([^)]*\))?\s+)?mod\s+(?:r#)?(\w+)\s*[;{]")
WORKFLOW = ".github/workflows/fork-ci.yml"


def git(*args):
    return subprocess.run(["git", *args], check=True, stdout=subprocess.PIPE).stdout


def read(rev, path):
    """The file's bytes at rev, None when it is not there."""
    if not git("ls-tree", rev, "--", ":(literal)" + path):
        return None
    return git("cat-file", "blob", f"{rev}:{path}")


def gated_modules(rev):
    """Paths (a directory ends in /) of modules a parent brings in under a cfg that CFG matches."""
    found = subprocess.run(
        ["git", "grep", "-lzE", "target_(os|vendor|arch|env|abi)", rev, "--", "*.rs"], stdout=subprocess.PIPE
    )
    if found.returncode not in (0, 1):  # 1 is no match; a killed git is negative
        raise RuntimeError("git grep failed")
    gated = set()
    for name in found.stdout.decode().split("\0")[:-1]:
        path = name.split(":", 1)[1]
        text = git("cat-file", "blob", name).decode(errors="replace")
        here, stem = posixpath.dirname(path), path[: -len(".rs")]
        if any(CFG.search(line) for line in re.findall(r"^#!\[cfg\(.*", text, re.M)):
            gated.add((here if posixpath.basename(stem) in ("lib", "main", "mod") else stem) + "/")
        for attrs, mod in MOD.findall(text):
            if not CFG.search(attrs):
                continue
            for parent in (here, stem):
                gated |= {f"{parent}/{mod}.rs", f"{parent}/{mod}/"}
            for target in re.findall(r'path\s*=\s*"([^"]+)"', attrs):
                file = posixpath.normpath(posixpath.join(here, target))
                gated |= {file, file.removesuffix(".rs") + "/"}
    return gated


def workflow_parts(rev):
    """fork-ci.yml's triggers and env, its scope job and its test job (the macOS leg)."""
    text = (read(rev, WORKFLOW) or b"").decode()
    head, _, jobs = text.partition("\njobs:\n")
    parts = dict(re.findall(r"^  ([\w-]+):\n((?:(?:    .*|  #.*|)\n)*)", jobs + "\n", re.M))
    return head, parts["scope"], parts["test"]


def why(path, revs, gated):
    if path == WORKFLOW:
        return "the workflow's macOS part" if workflow_parts(revs[0]) != workflow_parts(revs[1]) else None
    if path.startswith(".github/"):
        unit = "/".join(path.split("/")[:3]) if path.startswith(".github/actions/") else path
        return "used by the test job" if any(unit in workflow_parts(rev)[2] for rev in revs) else None
    if "/" not in path or path.startswith(".") or posixpath.basename(path) == "build.rs":
        return "cannot tell from its content"
    # An Icon Composer bundle (.icon) is macOS only; the SVGs in it do not say so.
    if WORDS.search(path) or ".icon/" in path:
        return "its name"
    for rev in revs:
        data = read(rev, path)
        if data is None:
            continue
        if b"\0" in data:
            return "binary"
        text = data.decode(errors="replace")
        code = re.sub(r"//.*", "", text) if path.endswith(".rs") else text
        if match := CFG.search(text) or WORDS.search(code):
            return f"contains {match.group()}"
    if any(path == g or (g.endswith("/") and path.startswith(g)) for g in gated):
        return "a module behind a parent's cfg"
    return None


def main():
    revs = sys.argv[1:3]
    gated = gated_modules(revs[0]) | gated_modules(revs[1])
    macos = False
    for path in sys.stdin.buffer.read().decode(errors="surrogateescape").split("\0")[:-1]:
        if reason := why(path, revs, gated):
            macos = True
            print(f"macOS: {path!a}: {reason}", file=sys.stderr)
    print("true" if macos else "false")


main()
