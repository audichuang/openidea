//! Reads many commits with a fixed number of Git processes instead of several per commit.
//!
//! Starting a process costs more than the work it does here: copying 100 commits one at a time
//! ran 600 Git processes. Every reader answers `None` (or leaves an entry out) when it cannot
//! vouch for the whole batch: an unknown revision, output over `max_stdout`, a timeout, a shallow boundary.
//! The caller then reads commit by commit, which reports the exact error for the exact commit.
//! Cancellation and cleanup failures are returned as errors.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::gitrun::RunOptions;
use crate::gitsrc::{Git, GitError};

/// Commits per batch: bounds the metadata held at once and the argument list (Windows: 32 KiB).
pub(crate) const BATCH: usize = 256;

fn is_full_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn run(git: &Git, args: &[&str], input: Option<&str>, opts: &RunOptions) -> Result<Option<Vec<u8>>, GitError> {
    let mut cmd = git.command();
    cmd.args(args);
    match git.exec(cmd, &args.join(" "), input.map(str::as_bytes), opts) {
        Ok(out) if !out.truncated => Ok(Some(out.stdout)),
        // The deadline covers a whole process: a batch that ran out of it (rename detection fetching
        // blobs in a partial clone) may still finish commit by commit.
        Ok(_) | Err(GitError::Failed { .. } | GitError::OutputLimit { .. } | GitError::Timeout { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

fn lines(oids: &[String]) -> String {
    oids.iter().map(|oid| format!("{oid}\n")).collect()
}

/// The commit each full object id in `revs` names (a tag is peeled). Other spellings are left out,
/// and so is everything when one id does not resolve.
pub(crate) fn resolve_commits<'a>(
    git: &Git,
    revs: impl IntoIterator<Item = &'a str>,
    opts: &RunOptions,
) -> Result<HashMap<String, String>, GitError> {
    let mut seen = HashSet::new();
    let revs: Vec<&str> = revs.into_iter().filter(|r| is_full_oid(r) && seen.insert(*r)).collect();
    let mut resolved = HashMap::new();
    if revs.len() < 2 {
        return Ok(resolved);
    }
    for chunk in revs.chunks(BATCH) {
        let specs: Vec<String> = chunk.iter().map(|r| format!("{r}^{{commit}}")).collect();
        let mut args = vec!["rev-parse"];
        args.extend(specs.iter().map(String::as_str));
        let Some(out) = run(git, &args, None, opts)? else { return Ok(HashMap::new()) };
        let out = String::from_utf8_lossy(&out);
        let oids: Vec<&str> = out.lines().collect();
        if oids.len() != chunk.len() || !oids.iter().all(|o| is_full_oid(o)) {
            return Ok(HashMap::new());
        }
        resolved.extend(chunk.iter().zip(oids).map(|(rev, oid)| (rev.to_string(), oid.to_string())));
    }
    Ok(resolved)
}

fn parse_parents(out: &[u8]) -> Vec<(String, Vec<String>)> {
    String::from_utf8_lossy(out)
        .lines()
        .filter_map(|line| {
            let mut ids = line.split_ascii_whitespace().map(str::to_string);
            Some((ids.next()?, ids.collect()))
        })
        .collect()
}

/// Parents of each commit in `oids` (as [`Git::parents_with`] lists them).
pub(crate) fn parents(git: &Git, oids: &[String], opts: &RunOptions) -> Result<HashMap<String, Vec<String>>, GitError> {
    let mut found = HashMap::new();
    if oids.len() < 2 {
        return Ok(found);
    }
    for chunk in oids.chunks(BATCH) {
        let args = ["rev-list", "--no-walk=unsorted", "--parents", "--stdin"];
        let Some(out) = run(git, &args, Some(&lines(chunk)), opts)? else { return Ok(HashMap::new()) };
        found.extend(parse_parents(&out));
    }
    Ok(found)
}

/// Parents of the first `count` commits on `tip`'s first-parent chain, `tip` included.
pub(crate) fn chain_parents(
    git: &Git,
    tip: &str,
    count: usize,
    opts: &RunOptions,
) -> Result<HashMap<String, Vec<String>>, GitError> {
    let count = count.to_string();
    let args = ["rev-list", "--first-parent", "--parents", "-n", &count, tip];
    Ok(run(git, &args, None, opts)?.map(|out| parse_parents(&out).into_iter().collect()).unwrap_or_default())
}

/// `--raw -z` records of several commits, one slice per requested diff.
pub(crate) struct RawDiffs {
    out: Vec<u8>,
    ranges: Vec<Range<usize>>,
}

impl RawDiffs {
    pub(crate) fn get(&self, i: usize) -> &[u8] {
        &self.out[self.ranges[i].clone()]
    }
}

/// The diff of each commit against the given parent; `None` diffs a root commit against nothing.
fn raw_diffs(git: &Git, pairs: &[(&str, Option<&str>)], opts: &RunOptions) -> Result<Option<RawDiffs>, GitError> {
    // Shallow boundary commits look parentless; diffed like a root they would be the whole tree.
    if pairs.iter().any(|(_, parent)| parent.is_none()) && git.is_shallow_with(opts)? {
        return Ok(None);
    }
    let input: String = pairs
        .iter()
        .map(|(sha, parent)| match parent {
            Some(parent) => format!("{sha} {parent}\n"),
            None => format!("{sha}\n"),
        })
        .collect();
    // --always names a commit whose diff is empty too, so the answers stay one per request.
    let args = ["diff-tree", "--stdin", "--root", "--always", "-r", "-z", "--raw", "--no-abbrev", "-M"];
    let Some(out) = run(git, &args, Some(&input), opts)? else { return Ok(None) };
    Ok(split_diffs(&out, pairs.iter().map(|(sha, _)| *sha)).map(|ranges| RawDiffs { out, ranges }))
}

/// Splits `<commit>\0(<record>\0<path>\0[<path>\0])*` for each of `shas`, in order. Only a record
/// starts with `:` where one may start; paths are skipped by position, so any path is safe.
fn split_diffs<'a>(out: &[u8], shas: impl Iterator<Item = &'a str>) -> Option<Vec<Range<usize>>> {
    fn field<'o>(out: &'o [u8], at: &mut usize) -> Option<&'o [u8]> {
        let rest = &out[*at..];
        let len = rest.iter().position(|&b| b == 0)?;
        *at += len + 1;
        Some(&rest[..len])
    }
    let mut at = 0;
    let mut ranges = Vec::new();
    for sha in shas {
        if field(out, &mut at)? != sha.as_bytes() {
            return None;
        }
        let start = at;
        while out.get(at) == Some(&b':') {
            let record = field(out, &mut at)?;
            let status = record.rsplit(|&b| b == b' ').next()?;
            field(out, &mut at)?;
            if matches!(status.first(), Some(b'R' | b'C')) {
                field(out, &mut at)?;
            }
        }
        ranges.push(start..at);
    }
    (at == out.len()).then_some(ranges)
}

/// Author, message and first-parent diff of several commits.
pub(crate) struct CommitBatch {
    log: Vec<u8>,
    metas: Vec<Range<usize>>,
    diffs: RawDiffs,
}

impl CommitBatch {
    /// `None` for a single commit: nothing to batch.
    pub(crate) fn read(git: &Git, shas: &[String], opts: &RunOptions) -> Result<Option<Self>, GitError> {
        if shas.len() < 2 || !shas.iter().all(|s| is_full_oid(s)) {
            return Ok(None);
        }
        // The metadata fields match `read_commit_meta_stdout`; see there for the config overrides.
        let args = [
            "log",
            "--no-walk=unsorted",
            "--stdin",
            "-z",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%H%x00%P%x00%an%x00%ae%x00%aI%x00%B",
        ];
        let Some(log) = run(git, &args, Some(&lines(shas)), opts)? else { return Ok(None) };
        let Some((metas, parents)) = split_log(&log, shas) else { return Ok(None) };
        let pairs: Vec<_> = shas.iter().map(String::as_str).zip(parents.iter().map(Option::as_deref)).collect();
        let Some(diffs) = raw_diffs(git, &pairs, opts)? else { return Ok(None) };
        Ok(Some(Self { log, metas, diffs }))
    }

    /// `<name>\0<email>\0<date>\0<message>` of commit `i`.
    pub(crate) fn meta(&self, i: usize) -> &[u8] {
        &self.log[self.metas[i].clone()]
    }

    pub(crate) fn diff(&self, i: usize) -> &[u8] {
        self.diffs.get(i)
    }
}

type SplitLog = (Vec<Range<usize>>, Vec<Option<String>>);

/// Metadata range and first parent of each commit, when `log` holds exactly `shas` in order.
fn split_log(log: &[u8], shas: &[String]) -> Option<SplitLog> {
    // Git ends a message at its first NUL, so every record is exactly six fields.
    let mut ends = log.iter().enumerate().filter(|(_, b)| **b == 0).map(|(i, _)| i);
    let (mut metas, mut parents) = (Vec::new(), Vec::new());
    let mut start = 0;
    for sha in shas {
        let id_end = ends.next()?;
        let parents_end = ends.next()?;
        let end = ends.nth(3)?;
        if &log[start..id_end] != sha.as_bytes() {
            return None;
        }
        let ids = std::str::from_utf8(&log[id_end + 1..parents_end]).ok()?;
        parents.push(ids.split_ascii_whitespace().next().map(str::to_string));
        metas.push(parents_end + 1..end);
        start = end + 1;
    }
    (start == log.len()).then_some((metas, parents))
}

/// Calls `each` with every commit of `revs` in order: its full id and its diff against each parent,
/// in parent order. `false` when the batch cannot answer; what `each` collected is then incomplete.
pub(crate) fn for_each_parent_diffs(
    git: &Git,
    revs: &[String],
    opts: &RunOptions,
    mut each: impl FnMut(&str, &[&[u8]]) -> Result<(), GitError>,
) -> Result<bool, GitError> {
    let resolved = resolve_commits(git, revs.iter().map(String::as_str), opts)?;
    let Some(oids) = revs.iter().map(|r| resolved.get(r).cloned()).collect::<Option<Vec<_>>>() else {
        return Ok(false);
    };
    let parents = parents(git, &oids, opts)?;
    for chunk in oids.chunks(BATCH) {
        let mut pairs: Vec<(&str, Option<&str>)> = Vec::new();
        for oid in chunk {
            match parents.get(oid) {
                Some(p) if p.is_empty() => pairs.push((oid, None)),
                Some(p) => pairs.extend(p.iter().map(|p| (oid.as_str(), Some(p.as_str())))),
                None => return Ok(false),
            }
        }
        let Some(diffs) = raw_diffs(git, &pairs, opts)? else { return Ok(false) };
        let mut next = 0;
        for oid in chunk {
            let count = parents[oid].len().max(1);
            let raw: Vec<&[u8]> = (next..next + count).map(|i| diffs.get(i)).collect();
            each(oid, &raw)?;
            next += count;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    use super::*;
    use crate::commits::{CommitError, copy_commits, copy_commits_with};
    use crate::gitrun::{CancelToken, PROCESS_COUNTS};
    use crate::gitsrc::GitSource;
    use crate::transfer::{
        CanonicalRootId, TransferError, changed_items, changed_items_of_commits, plan_commit_export_exact,
    };

    struct Repo {
        dir: tempfile::TempDir,
    }

    impl Repo {
        fn new() -> Self {
            let repo = Self { dir: tempfile::tempdir().unwrap() };
            std::fs::create_dir(repo.path()).unwrap();
            repo.git(&["init", "-q", "-b", "main"], b"");
            repo
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join("repo")
        }

        fn git(&self, args: &[&str], input: &[u8]) -> String {
            let mut child = Command::new("git")
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "commit.gpgsign=false"])
                .args(["-c", "core.autocrlf=false"])
                .args(args)
                .current_dir(self.path())
                .env("GIT_CONFIG_GLOBAL", self.dir.path().join("none"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }

        /// A commit of exactly `files` (mode, bytes, content); paths need not exist on this filesystem.
        fn commit(&self, files: &[(&str, &[u8], &[u8])], parents: &[&str], message: &str) -> String {
            let mut index = Vec::new();
            for (mode, path, content) in files {
                let oid = match *mode {
                    "160000" => "1".repeat(40),
                    _ => self.git(&["hash-object", "-w", "--stdin"], content),
                };
                index.extend_from_slice(format!("{mode} {oid}\t").as_bytes());
                index.extend_from_slice(path);
                index.push(0);
            }
            self.git(&["read-tree", "--empty"], b"");
            self.git(&["update-index", "-z", "--index-info"], &index);
            let tree = self.git(&["write-tree"], b"");
            let mut args = vec!["commit-tree", &tree];
            args.extend(parents.iter().flat_map(|p| ["-p", *p]));
            self.git(&args, message.as_bytes())
        }

        fn open(&self) -> Git {
            Git::open(&self.path()).unwrap()
        }
    }

    const LONG: &[u8] = b"one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";

    /// Oldest first: root, rename and delete, empty diff, odd names, merge, revert to one file.
    fn history(repo: &Repo) -> Vec<String> {
        let f = "100644";
        let root = repo.commit(&[(f, b"a.txt", LONG), (f, b"gone.txt", b"bye\n")], &[], "root\n\nbody \"quoted\"\n");
        let renamed = repo.commit(&[(f, b"dir/b.txt", LONG), (f, b"bin", b"x\0y")], &[&root], "");
        let empty = repo.commit(&[(f, b"dir/b.txt", LONG), (f, b"bin", b"x\0y")], &[&renamed], "no change\n\n\n");
        let odd: &[(&str, &[u8], &[u8])] = &[
            (f, b":100644 x", b"colon\n"),
            (f, b"dir/b.txt", LONG),
            (f, b"latin", b"\xff\xfe"),
            ("120000", b"link", b"dir/b.txt"),
            (f, b"new\nline", b"newline\n"),
            (f, "中文 名.txt".as_bytes(), "內容\n".as_bytes()),
            ("160000", b"sub", b""),
            (f, b"weird-\xff", b"bytes\n"),
        ];
        let named = repo.commit(odd, &[&empty], "odd names\n");
        let side = repo.commit(&[(f, b"dir/b.txt", LONG), (f, b"side.txt", b"side\n")], &[&renamed], "side\n");
        let mut both = odd.to_vec();
        both.insert(5, (f, b"side.txt", b"side\n"));
        let merge = repo.commit(&both, &[&named, &side], "merge\n");
        let last = repo.commit(&[(f, b"a.txt", LONG)], &[&merge], "last\n");
        vec![root, renamed, empty, named, merge, last]
    }

    fn spawns(work: impl FnOnce()) -> usize {
        PROCESS_COUNTS.set(Default::default());
        work();
        PROCESS_COUNTS.get().spawns
    }

    #[test]
    fn a_batch_exports_what_each_commit_exports_alone() {
        let repo = Repo::new();
        let shas = history(&repo);
        let git = repo.open();
        let batch = CommitBatch::read(&git, &shas, &RunOptions::default()).unwrap();
        assert!(batch.is_some(), "the batch must answer, or this compares the slow path with itself");

        let together = copy_commits(&git, &shas).unwrap().commits;
        let alone: Vec<_> =
            shas.iter().flat_map(|s| copy_commits(&git, std::slice::from_ref(s)).unwrap().commits).collect();
        assert_eq!(together, alone);
        assert!(together[2].files.is_empty());
        assert_eq!(together[4].files.len(), 1, "a merge is its diff against the first parent");
    }

    #[test]
    fn listed_commits_match_each_commit_listed_alone() {
        let repo = Repo::new();
        let mut revs = history(&repo);
        revs.push(revs[1].clone());
        let git = repo.open();
        let (id, opts) = (CanonicalRootId::new(git.root()).unwrap(), RunOptions::default());
        assert!(for_each_parent_diffs(&git, &revs, &opts, |_, _| Ok(())).unwrap());

        let together = changed_items_of_commits(&id, &git, &revs, &opts).unwrap();
        let alone: Vec<_> =
            revs.iter().map(|r| changed_items(&id, &git, &GitSource::Commit(r.clone()), &opts).unwrap()).collect();
        assert_eq!(together, alone);
    }

    #[test]
    fn process_count_does_not_grow_with_the_selection() {
        let repo = Repo::new();
        let mut shas: Vec<String> = Vec::new();
        for i in 0..40 {
            let parent: Vec<&str> = shas.last().map(String::as_str).into_iter().collect();
            shas.push(repo.commit(&[("100644", b"a.txt", format!("{i}\n").as_bytes())], &parent, "m\n"));
        }
        let git = repo.open();
        let id = CanonicalRootId::new(git.root()).unwrap();
        let tip = shas.last().unwrap();
        let export = |n: usize| {
            spawns(|| assert_eq!(plan_commit_export_exact(&git, tip, &shas[40 - n..]).unwrap().commits.len(), n))
        };
        assert_eq!(export(5), export(39));
        assert!(export(39) <= 5, "{} processes", export(39));
        let list = |n: usize| {
            spawns(|| {
                assert_eq!(
                    changed_items_of_commits(&id, &git, &shas[40 - n..], &RunOptions::default()).unwrap().len(),
                    n
                )
            })
        };
        assert_eq!(list(5), list(39));

        // A gap is refused as quickly, naming the commit it stops at.
        let mut gap = shas.clone();
        let missing = gap.remove(20);
        let count = spawns(|| match plan_commit_export_exact(&git, tip, &gap).unwrap_err() {
            TransferError::DiscontinuousCommits { at, first_parent, .. } => {
                assert_eq!((at, first_parent), (missing, Some(shas[19].clone())));
            }
            other => panic!("{other}"),
        });
        assert!(count <= 3, "{count} processes");
    }

    #[test]
    fn what_a_batch_cannot_answer_keeps_its_exact_error() {
        let repo = Repo::new();
        let shas = history(&repo);
        let git = repo.open();
        let mut unknown = shas.clone();
        unknown.push("f".repeat(40));
        assert!(matches!(copy_commits(&git, &unknown), Err(CommitError::Git(GitError::Failed { .. }))));
        assert!(matches!(
            plan_commit_export_exact(&git, &shas[5], &unknown),
            Err(TransferError::Git(GitError::InvalidRevision(rev))) if rev == "f".repeat(40)
        ));

        let cancel = CancelToken::new();
        cancel.cancel();
        let opts = RunOptions { cancel: Some(cancel), ..RunOptions::default() };
        let cancelled = copy_commits_with(&git, &shas, &opts, usize::MAX);
        assert!(matches!(cancelled, Err(CommitError::Git(GitError::Cancelled { .. }))));

        // The oldest commit of a shallow clone has a parent this clone does not hold.
        std::fs::write(repo.path().join(".git/shallow"), format!("{}\n", shas[1])).unwrap();
        let shallow = copy_commits(&git, &shas[1..]);
        assert!(matches!(shallow, Err(CommitError::Git(GitError::Shallow(sha))) if sha == shas[1]));
    }
}
