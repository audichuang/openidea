//! A branch's commits as `git format-patch` text, and back as a new branch (ClipCode for VS Code's Copy and
//! Paste Branch Commits). The text is a plain mbox any `git am` reads.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::branch_mail::{self as mail, Commit, Mail, Written};
use crate::gitrun::{RunOptions, RunOutput};
use crate::gitsrc::{Git, GitError, path_from_git_bytes};

const SCRATCH_PREFIX: &str = "openidea-restore-";

/// Settings of the user's that would change the text and have no option of their own.
const COPY_CONFIG: [&str; 12] = [
    "-c",
    // A blank line in a patch is never an empty one.
    "diff.suppressBlankEmpty=false",
    "-c",
    // A path that is not UTF-8 stays readable text.
    "core.quotePath=true",
    "-c",
    "i18n.logOutputEncoding=UTF-8",
    "-c",
    "format.encodeEmailHeaders=true",
    "-c",
    "format.mboxrd=false",
    "-c",
    "format.useAutoBase=false",
];
const COPY_OPTIONS: [&str; 27] = [
    "format-patch",
    "--stdout",
    "--always",
    "--keep-subject",
    "--no-numbered",
    "--no-cover-letter",
    "--no-signoff",
    "--no-attach",
    "--no-thread",
    "--no-from",
    "--no-to",
    "--no-cc",
    "--no-add-header",
    "--no-notes",
    // Keeps a blank last line of the last patch when an application trims the text.
    "--signature=ClipCode",
    "--binary",
    "--full-index",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "-M",
    "-U3",
    "--inter-hunk-context=0",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--submodule=short",
    "--ignore-submodules=none",
];

/// Settings of the user's that would change what a restore commits, start a background process on the
/// scratch folder, or write to the repository.
const RESTORE_CONFIG: [&str; 34] = [
    "-c",
    "i18n.commitEncoding=UTF-8",
    "-c",
    "i18n.logOutputEncoding=UTF-8",
    "-c",
    "core.autocrlf=false",
    "-c",
    "core.safecrlf=false",
    "-c",
    "core.fsmonitor=",
    "-c",
    "core.sparseCheckout=false",
    "-c",
    // The scratch folder's path can be longer than the repository's.
    "core.longPaths=true",
    "-c",
    "apply.ignoreWhitespace=no",
    "-c",
    "rerere.enabled=false",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "-c",
    "am.messageId=false",
    "-c",
    "mailinfo.quotedCr=nowarn",
    "-c",
    "submodule.recurse=false",
    "-c",
    "merge.renames=true",
    "-c",
    "merge.default=text",
    "-c",
    // `git am` writes the whole index for every patch: two thirds of its time on 60,000 files.
    "index.skipHash=true",
];

/// What a branch switch would cancel or fail halfway through.
const IN_PROGRESS: [(&str, &str); 7] = [
    ("rebase-apply", "git am or rebase"),
    ("rebase-merge", "rebase"),
    ("MERGE_HEAD", "merge"),
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
    ("BISECT_LOG", "bisect"),
    ("HEAD.lock", "Git command"),
];

/// What Git said, without its advice: that names commands for a state the user is not in.
pub(crate) fn message(e: GitError) -> String {
    match &e {
        GitError::Failed { stderr, .. } => {
            let said: Vec<&str> = stderr.lines().filter(|l| !l.starts_with("hint:")).collect();
            if said.is_empty() { e.to_string() } else { said.join("\n") }
        }
        _ => e.to_string(),
    }
}

/// Applying a long series can take minutes, and a killed checkout would leave half of its files.
pub(crate) fn options() -> RunOptions {
    RunOptions { timeout: Duration::from_secs(3600), max_stdout: usize::MAX, ..RunOptions::default() }
}

pub(crate) fn run(git: &Git, args: &[&str], input: Option<&[u8]>) -> Result<RunOutput, GitError> {
    let mut cmd = git.command();
    // Set when a Git hook or alias started the application: it names another repository's index.
    cmd.args(args).env_remove("GIT_INDEX_FILE");
    git.exec(cmd, args[0], input, &options())
}

pub(crate) fn out(git: &Git, args: &[&str]) -> Result<String, String> {
    let out = run(git, args, None).map_err(message)?;
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// A branch's commits as text, and what a reader of the text should know.
pub struct Copied {
    pub text: String,
    pub commits: u32,
    /// The commit the series applies onto; none for an entire history.
    pub base: Option<String>,
    /// Commits whose message other tools cut at a line such as `---`.
    pub cut: Vec<String>,
    /// Commits whose message is not UTF-8 text.
    pub lossy: Vec<String>,
    /// The commits had merges among them; the text restores as a straight line that ends in the same files.
    pub flattened: bool,
    /// The commits do not apply in a row, so each merge became one commit with everything it merged.
    pub squashed: bool,
}

/// Runs a Git command, with input, on the user's repository or on a scratch folder.
type Runner<'a> = &'a dyn Fn(&[&str], Option<&[u8]>) -> Result<Vec<u8>, String>;

/// A commit of the range that is copied.
struct Entry {
    id: String,
    parents: Vec<String>,
    message: Vec<u8>,
}

fn entries(run: Runner, options: &[&str], range: &[&str]) -> Result<Vec<Entry>, String> {
    let mut args = vec!["-c", "i18n.logOutputEncoding=UTF-8", "log", "-z", "--topo-order", "--no-show-signature"];
    args.push("--format=%H%x00%P%x00%B");
    args.extend(options);
    args.extend(range);
    args.push("--");
    let found = run(&args, None)?;
    let mut fields = found.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let (Some(id), Some(parents), Some(message)) = (fields.next(), fields.next(), fields.next()) {
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let parents = text(parents).split_whitespace().map(str::to_string).collect();
        entries.push(Entry { id: text(id), parents, message: message.to_vec() });
    }
    Ok(entries)
}

/// `git format-patch` for the commits of `range`, as mails without their number.
struct Mails {
    parts: Vec<Written>,
    cut: Vec<String>,
    lossy: Vec<String>,
}

fn write_mails(
    git: &Git,
    run: Runner,
    extra: &[&str],
    range: &[&str],
    entries: &[Entry],
    base: Option<&str>,
) -> Result<Mails, String> {
    let mut args = COPY_CONFIG.to_vec();
    args.extend(COPY_OPTIONS);
    args.extend(extra);
    args.extend(range);
    let raw = run(&args, None)?;
    let mut messages: HashMap<&[u8], &Entry> = entries.iter().map(|e| (e.id.as_bytes(), e)).collect();
    // A message may quote a mail, so only a commit of the range starts one, once.
    let (mut at, mut starts) = (0, Vec::new());
    for line in raw.split_inclusive(|&b| b == b'\n') {
        let start = line.starts_with(b"From ") && std::str::from_utf8(line).is_ok_and(mail::is_mail_start);
        let id = line.get(5..).and_then(|l| l.split(|&b| b == b' ').next()).unwrap_or_default();
        if let Some(entry) = start.then(|| messages.remove(id)).flatten() {
            starts.push((at, entry));
        }
        at += line.len();
    }
    if !messages.is_empty() {
        return Err("unexpected git output: a commit without a patch".into());
    }

    let mut found = Vec::with_capacity(starts.len());
    for (i, &(start, entry)) in starts.iter().enumerate() {
        let one = &raw[start..starts.get(i + 1).map_or(raw.len(), |&(next, _)| next)];
        let blank =
            one.windows(2).position(|w| w == b"\n\n").ok_or("unexpected git output: a patch without a header")?;
        let (headers, text) = (&one[..=blank], &one[blank + 2..]);
        let message = String::from_utf8_lossy(&entry.message);
        let signature = text.windows(4).rposition(|w| w == b"\n-- ").map_or(text.len(), |n| n + 1);
        let mut patch = mail::patch_start(text).map_or(&[][..], |n| &text[n..signature.max(n)]);
        // The message quotes a patch: ask Git whether the commit has one of its own.
        if message.contains("\ndiff --git ") && !changes_files(run, &entry.id)? {
            patch = &[];
        }
        if patch.is_empty() && entry.parents.len() > 1 {
            continue; // A merge that changed nothing; `git am` stops at an empty patch.
        }
        found.push((entry, headers, message, patch));
    }

    // Text cannot hold a file that is not UTF-8: carry it as Git carries an image. One at a time, since a small
    // change needs the whole file.
    let mut blobs = None;
    let mut content = |id: &str| -> Result<Vec<u8>, String> {
        if id.bytes().all(|b| b == b'0') {
            return Ok(Vec::new()); // The file is deleted.
        }
        let blobs = match &mut blobs {
            Some(blobs) => blobs,
            none => none.insert(git.cat_file_with(options()).map_err(message)?),
        };
        blobs.read(id).map_err(message)?.ok_or_else(|| format!("The file content {id} is not in this repository"))
    };
    let mut mails = Mails { parts: Vec::with_capacity(found.len()), cut: Vec::new(), lossy: Vec::new() };
    for (i, (entry, headers, message, patch)) in found.into_iter().enumerate() {
        let short = || entry.id[..8].to_string();
        let files = mail::files(patch);
        let summary = patch.len() - files.iter().map(|f| f.len()).sum::<usize>();
        let mut text = String::from_utf8_lossy(&patch[..summary]).into_owned();
        for file in files {
            match mail::index_line(file).filter(|_| !mail::is_text(file)) {
                Some((head, id)) => {
                    text.push_str(head);
                    text.push_str(&mail::binary_patch(&content(id)?).map_err(|e| e.to_string())?);
                }
                None => text.push_str(&String::from_utf8_lossy(file)),
            }
        }
        let headers = String::from_utf8_lossy(headers);
        let commit = Commit { headers: &headers, message: &message, patch: &text, base: base.filter(|_| i == 0) };
        let part = commit.write(i == 0).ok_or_else(|| {
            format!("The message of commit {} quotes a patch in a way that cannot be copied", short())
        })?;
        mails.parts.push(part);
        if mail::is_cut(mail::split_message(&message.replace("\r\n", "\n")).1) {
            mails.cut.push(short());
        }
        if std::str::from_utf8(&entry.message).is_err() {
            mails.lossy.push(short());
        }
    }
    Ok(mails)
}

fn changes_files(run: Runner, commit: &str) -> Result<bool, String> {
    let args = ["diff-tree", "--root", "-r", "--name-only", "--no-commit-id", "--diff-merges=first-parent", commit];
    Ok(!run(&args, None)?.is_empty())
}

/// Numbers and joins mails. Git numbers them only when it also joins a title's lines into one.
fn join(parts: &[Written]) -> String {
    let (count, width) = (parts.len(), parts.len().to_string().len());
    let mut text = String::with_capacity(parts.iter().map(|p| p.head.len() + p.rest.len() + 24).sum());
    for (i, Written { head, rest, .. }) in parts.iter().enumerate() {
        let number = if count > 1 { format!(" {:0width$}/{count}", i + 1) } else { String::new() };
        text.push_str(&format!("{head} [PATCH{number}] {rest}"));
    }
    text
}

const DEFAULT_BASES: [&str; 5] = ["main", "master", "develop", "dev", "trunk"];

/// The commit a branch name stands for: the branch, also when a tag has its name.
fn branch_tip(git: &Git, name: &str) -> Option<String> {
    ["refs/heads/", "refs/remotes/", ""].into_iter().find_map(|kind| {
        let commit = format!("{kind}{name}^{{commit}}");
        out(git, &["rev-parse", "--verify", "--quiet", "--end-of-options", &commit]).ok()
    })
}

/// The branches a default base is looked for in, and `branch`, with their commits.
fn branches(git: &Git, branch: &str) -> Result<HashMap<String, String>, String> {
    let names: Vec<String> = DEFAULT_BASES.iter().chain([&branch]).map(|b| format!("refs/heads/{b}")).collect();
    let mut args = vec!["for-each-ref", "--format=%(refname) %(objectname)"];
    args.extend(names.iter().map(String::as_str));
    let found = out(git, &args)?;
    let found = found.lines().filter_map(|l| l.strip_prefix("refs/heads/")?.split_once(' '));
    Ok(found.map(|(name, id)| (name.to_string(), id.to_string())).collect())
}

pub(crate) const SHALLOW: &str = "; this clone is shallow, so fetch more history first (git fetch --unshallow)";

fn fork_point(git: &Git, branch: &str, tip: &str, base: &str, base_tip: &str) -> Result<String, String> {
    match run(git, &["merge-base", base_tip, tip], None) {
        Ok(found) => Ok(String::from_utf8_lossy(&found.stdout).trim().to_string()),
        Err(GitError::Failed { code: Some(1), .. }) => {
            let shallow = git.is_shallow_with(&options()).map_err(message)?;
            let why = if shallow { SHALLOW } else { "" };
            Err(format!("{branch} and {base} have no common commit{why}"))
        }
        Err(e) => Err(message(e)),
    }
}

/// The commit of `branch`, and the one where it left `base` (default: main / master / develop / dev / trunk);
/// none for its entire history (`full`).
pub(crate) fn tip_and_fork(
    git: &Git,
    branch: &str,
    base: Option<&str>,
    full: bool,
) -> Result<(String, Option<String>), String> {
    // One process for the usual case.
    let known = branches(git, branch)?;
    let tip = |name: &str| {
        let tip = known.get(name).cloned().or_else(|| branch_tip(git, name));
        tip.ok_or_else(|| format!("{name} has no commits"))
    };
    let branch_name = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    let default_base = || DEFAULT_BASES.into_iter().find(|&b| b != branch_name && known.contains_key(b));
    let (tip, tip_of) = (tip(branch)?, tip);
    if full {
        return Ok((tip, None));
    }
    let base =
        base.or_else(default_base).ok_or("No main, master, develop, dev or trunk branch to copy the commits since")?;
    let base_tip = tip_of(base)?;
    let fork = fork_point(git, branch, &tip, base, &base_tip)?;
    if fork == tip {
        return Err(format!("{branch} has no commits that {base} does not have (already merged)"));
    }
    Ok((tip, Some(fork)))
}

/// The commits of `branch` since it left `base` (default: main / master / develop / dev / trunk), or its entire
/// history (`full`).
pub fn copy(git: &Git, branch: &str, base: Option<&str>, full: bool) -> Result<Copied, String> {
    let on_repo = |args: &[&str], input: Option<&[u8]>| Ok(run(git, args, input).map_err(message)?.stdout);
    let (tip, mut start) = tip_and_fork(git, branch, base, full)?;
    let range: Vec<String> = std::iter::once(tip.clone()).chain(start.iter().map(|fork| format!("^{fork}"))).collect();
    let range: Vec<&str> = range.iter().map(String::as_str).chain(full.then_some("--root")).collect();
    let revs = &range[..range.len() - usize::from(full)];

    let (merges, plain): (Vec<_>, Vec<_>) =
        entries(&on_repo, &[], revs)?.into_iter().partition(|e| e.parents.len() > 1);
    let mut mails = write_mails(git, &on_repo, &[], &range, &plain, start.as_deref())?;
    // A shallow clone shows the commits at its edge as if nothing came before them.
    let at_edge = |entries: &[Entry]| -> Result<(), String> {
        let mut roots = entries.iter().filter(|e| !full && e.parents.is_empty()).peekable();
        if roots.peek().is_none() {
            return Ok(());
        }
        let edge = fs::read_to_string(git_dirs(git)?.1.join("shallow")).unwrap_or_default();
        if roots.any(|e| edge.lines().any(|id| id == e.id)) {
            return Err(format!("This clone lacks a part of the history of {branch}{SHALLOW}"));
        }
        Ok(())
    };
    at_edge(&plain)?;
    let mut squashed = false;
    if let Some(merge) = merges.first() {
        // Patches leave out what the merges themselves changed: compare what they give with the branch.
        let rest = what_merges_changed(git, &mails.parts, start.as_deref(), &tip, merge);
        match rest {
            Ok(Some(rest)) => {
                mails.parts.extend(rest.parts);
                mails.cut.extend(rest.cut);
                mails.lossy.extend(rest.lossy);
            }
            Ok(None) => {}
            Err(_) => {
                // They do not apply in a row. Each step along the branch itself does.
                squashed = true;
                let steps = entries(&on_repo, &["--first-parent"], revs)?;
                at_edge(&steps)?;
                start = steps.last().and_then(|e| e.parents.first().cloned());
                let options = ["--first-parent", "--no-max-parents", "--diff-merges=first-parent"];
                mails = write_mails(git, &on_repo, &options, &range, &steps, start.as_deref())?;
            }
        }
    }
    if mails.parts.is_empty() {
        return Err(format!("The commits of {branch} change nothing"));
    }
    Ok(Copied {
        text: join(&mails.parts),
        commits: mails.parts.len() as u32,
        base: start,
        cut: mails.cut,
        lossy: mails.lossy,
        flattened: !merges.is_empty(),
        squashed,
    })
}

/// Restores `text` out of the repository's sight and returns the difference to `tip` as one more mail with the
/// message and author of `merge`.
fn what_merges_changed(
    git: &Git,
    parts: &[Written],
    start: Option<&str>,
    tip: &str,
    merge: &Entry,
) -> Result<Option<Mails>, String> {
    // The commit is thrown away, so nobody has to sign it or be known to Git.
    let config = ["-c", "user.name=ClipCode", "-c", "user.email=clipcode@localhost", "-c", "commit.gpgSign=false"];
    let config: Vec<String> = config.map(str::to_string).to_vec();
    let scratch = Scratch::create(git, &git_dirs(git)?.1, start, &config, true)?;
    if start.is_some() {
        scratch.run(git, &["read-tree", "HEAD"], None)?;
    }
    // One process applies every patch after the other, as `git am` does, but writes the index once and makes no
    // commits. No merge of files: that needs their earlier versions, which are at hand here and may not be where
    // the copy is pasted.
    let mut names = Vec::new();
    for (i, part) in parts.iter().enumerate().filter(|(_, p)| p.rest[p.patch..].contains("diff --git ")) {
        fs::write(scratch.dir.path().join("tree").join(i.to_string()), &part.rest[part.patch..])
            .map_err(|e| e.to_string())?;
        names.push(i.to_string());
    }
    // A command line on Windows holds 32,767 characters.
    for names in names.chunks(4000) {
        let mut args = vec!["apply", "--cached", "--whitespace=nowarn"];
        args.extend(names.iter().map(String::as_str));
        scratch.run(git, &args, None)?;
    }
    if scratch.run(git, &["diff-index", "--cached", "--quiet", "--ignore-submodules=none", tip, "--"], None).is_ok() {
        return Ok(None);
    }
    let tree = scratch.run(git, &["write-tree"], None)?;
    let made = scratch.run(git, &["commit-tree", &tree], Some(b"patches"))?;
    let last = commit_info(git, &scratch, &["-1", &merge.id])?.pop().ok_or("unexpected git output: no merge")?;
    let last = Made { tree: format!("{tip}^{{tree}}"), ..last };
    let id = last.write(git, &scratch, Some(&made), &String::from_utf8_lossy(&merge.message), false)?;
    let run = |args: &[&str], input: Option<&[u8]>| scratch.output(git, args, input, &[]);
    let entry = Entry { id: id.clone(), parents: Vec::new(), message: merge.message.clone() };
    let base = start.filter(|_| parts.is_empty());
    let mut mails = write_mails(git, &run, &[], &["-1", &id], &[entry], base)?;
    // The commit is only in the scratch folder: name the merge.
    for named in mails.cut.iter_mut().chain(&mut mails.lossy) {
        *named = merge.id[..8].to_string();
    }
    Ok(Some(mails))
}

/// The message and the author (name, address) of a copied commit.
struct Exact {
    message: String,
    author: Option<(String, String)>,
}

impl Exact {
    fn is(&self, made: &Made) -> bool {
        let author = self.author.as_ref().is_none_or(|(name, email)| (name, email) == (&made.name, &made.email));
        author && made.message == self.message.as_bytes()
    }
}

/// A series to restore.
struct Series {
    /// The text to feed `git am --keep`.
    mbox: String,
    count: usize,
    any_empty: bool,
    base: Option<String>,
    /// What `git am` may change, when this application wrote the text.
    exact: Vec<Exact>,
    unverified: Unverified,
}

/// What a text does not say about itself. It is restored all the same, and the user is told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unverified {
    /// Commits that may be missing: the numbers start above 1, as with `--start-number`.
    pub before: u32,
    /// Nothing marks where the last commit ends, so a cut there does not show.
    pub end: bool,
    /// The commits are not numbered.
    pub count: bool,
}

/// The one place that says whether a text is whole, from the number of each mail and whether a signature ends it.
/// `fixed`: this application wrote it, and always numbers from 1. A claim that does not hold is an error.
fn check(numbers: &[Option<(u32, u32)>], signed: &[bool], fixed: bool, has_base: bool) -> Result<Unverified, String> {
    let held = numbers.len();
    let lost = |all: u32| Err(format!("The text holds {held} of {all} commits; copy the branch commits again"));
    let follows = |a: Option<(u32, u32)>, b: Option<(u32, u32)>| {
        a.zip(b).is_some_and(|((a, of), (b, all))| a.checked_add(1) == Some(b) && of == all)
    };
    // Run by run: a text may join what several commands wrote.
    let mut before = 0;
    for (i, &number) in numbers.iter().enumerate() {
        let Some((n, all)) = number else { continue };
        if n != all && !numbers.get(i + 1).is_some_and(|&next| follows(number, next)) {
            return lost(all);
        }
        // Git writes the base on the first mail of its output, whatever its number.
        let first = i == 0 || !follows(numbers[i - 1], number);
        if first && n > 1 && !(i == 0 && has_base) {
            if fixed {
                return lost(all);
            }
            before += n - 1;
        }
    }
    let end = signed.last() == Some(&false);
    if let ([.., a, b], [.., true, false]) = (numbers, signed) {
        if follows(*a, *b) {
            return Err("The text ends in the middle of a commit; copy the branch commits again".into());
        }
    }
    Ok(Unverified { before, end, count: !fixed && numbers.contains(&None) })
}

impl Series {
    fn parse(text: &str) -> Result<Self, String> {
        let mut text = text.to_string();
        // An application turned every line end into CRLF; a CRLF of a file is `\r\r\n` then.
        if text.split('\n').next().is_some_and(|l| l.ends_with('\r')) {
            text = text.replace("\r\n", "\n");
        }
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let ours = mail::is_ours(&text)?;
        let mails = mail::mails(&text, ours);
        let mut series = Self {
            mbox: String::with_capacity(text.len()),
            count: 0,
            any_empty: false,
            base: mails.first().and_then(|m| mail::base(m)).map(str::to_string),
            exact: Vec::new(),
            unverified: Unverified::default(),
        };
        let (mut numbers, mut signed) = (Vec::new(), Vec::new());
        for text in mails {
            let subject = mail::split_subject(text).map(|(head, rest)| (head, mail::split_number(rest)));
            let number = subject.and_then(|(_, (number, _))| number);
            if ours {
                let mail = Mail::parse(text, series.count == 0)
                    .ok_or("A commit of the text cannot be read; copy the branch commits again")?;
                series.any_empty |= mail.patch.is_empty();
                signed.push(true);
                series.mbox.push_str(&mail.for_am());
                series.exact.push(Exact { message: mail.message, author: mail.author });
            } else {
                let empty = !text.contains("\ndiff --git ");
                if empty && number.is_some_and(|(n, _)| n == 0) {
                    continue; // A cover letter: `[PATCH 0/m]`.
                }
                series.any_empty |= empty;
                signed.push(mail::is_signed(text));
                // Without a patch, the text after the message would become part of it.
                let text = if empty { without_trailer(text) } else { text };
                match mail::split_subject(text) {
                    Some((head, rest)) => {
                        series.mbox.push_str(head);
                        series.mbox.push(' ');
                        series.mbox.push_str(mail::split_number(rest).1);
                    }
                    None => series.mbox.push_str(text),
                }
                if empty {
                    series.mbox.push_str("\n\n");
                }
            }
            series.count += 1;
            numbers.push(number);
        }
        let fixed = ours || mail::is_legacy(&text);
        series.unverified = check(&numbers, &signed, fixed, series.base.is_some())?;
        Ok(series)
    }
}

/// A mail without the `base-commit:` lines and the signature that end it.
fn without_trailer(mail: &str) -> &str {
    let mut mail = mail.trim_end();
    match mail.rsplit_once("\n-- \n") {
        Some((rest, signature)) if !signature.contains('\n') => mail = rest.trim_end(),
        // An empty signature, its blank gone with the end of the text.
        _ => mail = mail.strip_suffix("\n--").unwrap_or(mail).trim_end(),
    }
    loop {
        match mail.rsplit_once('\n') {
            Some((rest, last)) if last.starts_with("base-commit: ") || last.starts_with("prerequisite-patch-id: ") => {
                mail = rest.trim_end();
            }
            _ => return mail,
        }
    }
}

/// A Git folder and a working folder of its own on the repository's objects, where a series is applied out
/// of the user's sight. Not `git worktree add`: that would list it in the repository, also after a crash.
pub(crate) struct Scratch {
    // Before `dir`: Windows cannot delete a folder holding an open file.
    _lock: File,
    pub(crate) dir: tempfile::TempDir,
    /// The repository's own `-c` settings: those it includes for its folder do not reach the scratch folder.
    config: Vec<String>,
    /// The repository's objects, when new ones must stay in the scratch folder.
    borrowed: Option<PathBuf>,
}

impl Scratch {
    pub(crate) fn create_in(folder: &Path) -> std::io::Result<Self> {
        let dir = tempfile::Builder::new().prefix(SCRATCH_PREFIX).tempdir_in(folder)?;
        let lock = File::create(dir.path().join("lock"))?;
        lock.lock()?;
        Ok(Self { _lock: lock, dir, config: Vec::new(), borrowed: None })
    }

    /// On the commit `start`, or on a ref only this Git folder has, which does not exist yet.
    fn create(
        git: &Git,
        common_dir: &Path,
        start: Option<&str>,
        config: &[String],
        isolated: bool,
    ) -> Result<Self, String> {
        let io = |e: std::io::Error| e.to_string();
        let mut scratch = Self::create_in(&std::env::temp_dir()).map_err(io)?;
        scratch.config = config.to_vec();
        scratch.borrowed = isolated.then(|| common_dir.join("objects"));
        let at = |p: &str| scratch.dir.path().join(p);
        for p in ["tree", "hooks", "git/refs", "objects"] {
            fs::create_dir_all(at(p)).map_err(io)?;
        }
        fs::write(at("git/commondir"), common_dir.as_os_str().as_encoded_bytes()).map_err(io)?;
        let head = start.map_or("ref: refs/worktree/restore\n".to_string(), |id| format!("{id}\n"));
        fs::write(at("git/HEAD"), head).map_err(io)?;
        if common_dir.join("reftable").is_dir() {
            // There HEAD is a record of the table, and the file only marks a Git folder.
            fs::create_dir_all(at("git/reftable")).map_err(io)?;
            fs::write(at("git/reftable/tables.list"), "").map_err(io)?;
            fs::write(at("git/HEAD"), "ref: refs/heads/.invalid\n").map_err(io)?;
            match start {
                Some(id) => scratch.run(git, &["update-ref", "--no-deref", "HEAD", id], None)?,
                None => scratch.run(git, &["symbolic-ref", "HEAD", "refs/worktree/restore"], None)?,
            };
        }
        Ok(scratch)
    }

    fn run(&self, git: &Git, args: &[&str], input: Option<&[u8]>) -> Result<String, String> {
        let out = self.output(git, args, input, &[])?;
        Ok(String::from_utf8_lossy(&out).trim_end().to_string())
    }

    fn output(&self, git: &Git, args: &[&str], input: Option<&[u8]>, env: &[(&str, &str)]) -> Result<Vec<u8>, String> {
        let at = |p: &str| self.dir.path().join(p);
        let mut hooks = std::ffi::OsString::from("core.hooksPath=");
        hooks.push(at("hooks"));
        let mut cmd = git.command();
        cmd.current_dir(at("tree")).env("GIT_DIR", at("git")).env("GIT_WORK_TREE", at("tree"));
        cmd.env_remove("GIT_COMMON_DIR").env_remove("GIT_INDEX_FILE");
        if let Some(objects) = &self.borrowed {
            cmd.env("GIT_OBJECT_DIRECTORY", at("objects")).env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects);
        }
        cmd.envs(env.iter().copied());
        cmd.args(&self.config).args(RESTORE_CONFIG).arg("-c").arg(hooks).args(args);
        Ok(git.exec(cmd, args[0], input, &options()).map_err(message)?.stdout)
    }
}

/// Deletes the scratch folders of restores that were cut short (the application was killed).
pub fn sweep_scratch() {
    sweep(&std::env::temp_dir());
}

fn sweep(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with(SCRATCH_PREFIX) {
            continue;
        }
        // A restore that still runs, in any window or application, holds its lock.
        let free = File::open(entry.path().join("lock")).is_ok_and(|lock| lock.try_lock().is_ok());
        if free {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// The repository's settings on who commits and how a commit is signed, as `-c` options.
fn identity(git: &Git) -> Result<Vec<String>, String> {
    let args = ["config", "-z", "--get-regexp", r"^(user|author|committer|commit|gpg)\."];
    let found = match run(git, &args, None) {
        Ok(found) => found.stdout,
        Err(GitError::Failed { code: Some(1), .. }) => Vec::new(), // none
        Err(e) => return Err(message(e)),
    };
    let found = String::from_utf8_lossy(&found);
    // `key\nvalue`, or only `key` for a setting written without a value (true).
    let entries = found.split_terminator('\0').map(|entry| entry.replacen('\n', "=", 1));
    Ok(entries.flat_map(|entry| ["-c".to_string(), entry]).collect())
}

/// Applies `mbox` on `start` out of the user's sight; the new commit.
///
/// The index alone is enough for patches that apply as they are: `git am` writes the files it changes. A
/// patch that has to be merged reads them from the folder, so `full` writes every file first.
fn apply(
    git: &Git,
    scratch: &Scratch,
    start: Option<&str>,
    am: &[&str],
    mbox: &str,
    full: bool,
) -> Result<String, String> {
    if start.is_some() {
        let read: &[&str] = if full { &["read-tree", "--reset", "-u", "HEAD"] } else { &["read-tree", "HEAD"] };
        scratch.run(git, read, None)?;
    }
    scratch.run(git, am, Some(mbox.as_bytes())).map_err(|e| {
        if e.contains("unknown option `empty") {
            return "One of the commits changes no file; restoring it needs Git 2.35 or later".to_string();
        }
        format!("The commits did not apply; nothing was restored: {e}")
    })?;
    scratch.run(git, &["rev-parse", "HEAD"], None)
}

/// A commit of a scratch folder.
struct Made {
    id: String,
    tree: String,
    name: String,
    email: String,
    date: String,
    message: Vec<u8>,
}

/// The commits `git log` lists for `revs`, newest first.
fn commit_info(git: &Git, scratch: &Scratch, revs: &[&str]) -> Result<Vec<Made>, String> {
    let mut args =
        vec!["log", "-z", "--date=raw", "--no-show-signature", "--format=%H%x00%T%x00%an%x00%ae%x00%ad%x00%B"];
    args.extend(revs);
    let found = scratch.output(git, &args, None, &[])?;
    let mut fields = found.split(|&b| b == 0);
    let mut commits = Vec::new();
    while let Some(id) = fields.next().filter(|id| !id.is_empty()) {
        let mut field = || fields.next().ok_or("unexpected git output: a commit is cut");
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        commits.push(Made {
            id: text(id),
            tree: text(field()?),
            name: text(field()?),
            email: text(field()?),
            date: text(field()?),
            message: field()?.to_vec(),
        });
    }
    Ok(commits)
}

impl Made {
    /// This commit again, with `message` byte for byte and on `parent`.
    fn write(
        &self,
        git: &Git,
        scratch: &Scratch,
        parent: Option<&str>,
        message: &str,
        sign: bool,
    ) -> Result<String, String> {
        let date = format!("@{}", self.date);
        let env = [("GIT_AUTHOR_NAME", &*self.name), ("GIT_AUTHOR_EMAIL", &*self.email), ("GIT_AUTHOR_DATE", &*date)];
        let mut args = vec!["commit-tree", &self.tree];
        args.extend(parent.iter().flat_map(|p| ["-p", p]));
        if sign {
            args.push("-S");
        }
        let id = scratch.output(git, &args, Some(message.as_bytes()), &env)?;
        Ok(String::from_utf8_lossy(&id).trim().to_string())
    }
}

/// Applies `series` on `start` in a scratch folder; the new commit.
fn replay(
    git: &Git,
    common_dir: &Path,
    start: Option<&str>,
    config: &[String],
    series: &Series,
) -> Result<(Scratch, String), String> {
    let mut am =
        vec!["am", "--quiet", "--3way", "--keep", "--keep-cr", "--whitespace=nowarn", "--no-scissors", "--no-signoff"];
    if series.any_empty {
        am.push("--empty=keep");
    }
    let attempt = |full| -> Result<_, String> {
        let scratch = Scratch::create(git, common_dir, start, config, false)?;
        let tip = apply(git, &scratch, start, &am, &series.mbox, full)?;
        Ok((scratch, tip))
    };
    let (scratch, tip) = match attempt(false) {
        Err(_) if start.is_some() => attempt(true)?,
        done => done?,
    };

    // `git am` leaves out a patch whose changes are already there, and still succeeds.
    let not_start = start.map(|s| format!("^{s}"));
    let revs: Vec<&str> = std::iter::once(tip.as_str()).chain(not_start.as_deref()).collect();
    let mut made = commit_info(git, &scratch, &revs)?;
    let count = series.count;
    if made.len() != count {
        return Err(format!(
            "Only {} of {count} commits applied; the changes of the others are already there. Nothing was restored",
            made.len()
        ));
    }
    // It also strips blanks from messages, got a stand-in for those it would cut, and misreads some authors.
    made.reverse();
    let kept = made.iter().zip(&series.exact).take_while(|(made, exact)| exact.is(made)).count();
    if kept == series.exact.len() {
        return Ok((scratch, tip));
    }
    let sign = scratch.run(git, &["config", "--type=bool", "--get", "commit.gpgSign"], None).is_ok_and(|v| v == "true");
    let mut parent = if kept == 0 { start.map(str::to_string) } else { Some(made[kept - 1].id.clone()) };
    for (mut commit, exact) in made.into_iter().zip(&series.exact).skip(kept) {
        if let Some((name, email)) = &exact.author {
            (commit.name, commit.email) = (name.clone(), email.clone());
        }
        parent = Some(commit.write(git, &scratch, parent.as_deref(), &exact.message, sign)?);
    }
    Ok((scratch, parent.unwrap_or(tip)))
}

/// The Git folder of the worktree, and the one all worktrees share.
pub(crate) fn git_dirs(git: &Git) -> Result<(PathBuf, PathBuf), String> {
    let dirs = run(git, &["rev-parse", "--git-dir", "--git-common-dir"], None).map_err(message)?.stdout;
    let mut dirs = dirs
        .split(|&b| b == b'\n')
        .map(|d| Ok::<PathBuf, String>(git.root().join(path_from_git_bytes(d).map_err(message)?)));
    Ok((dirs.next().ok_or("no git dir")??, dirs.next().ok_or("no common git dir")??))
}

/// Whether a branch can be switched to without cancelling an operation or carrying changes along.
pub(crate) fn ready(git: &Git, git_dir: &Path) -> Result<(), String> {
    if let Some((_, what)) = IN_PROGRESS.iter().find(|(f, _)| git_dir.join(f).exists()) {
        return Err(format!("Finish or abort the {what} in progress before restoring branch commits"));
    }
    if !out(git, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err("Commit or stash your changes before restoring branch commits".into());
    }
    Ok(())
}

/// A path that differs between the user's commit and the restored one.
struct Touched {
    path: Vec<u8>,
    /// Not in the user's commit.
    added: bool,
    was_submodule: bool,
    becomes_file: bool,
}

fn touched(git: &Git, from: &str, tip: &str) -> Result<Vec<Touched>, String> {
    let args = ["diff-tree", "-r", "-z", "--raw", "--no-renames", from, tip];
    let raw = run(git, &args, None).map_err(message)?.stdout;
    let mut fields = raw.split(|&b| b == 0);
    let mut touched = Vec::new();
    // `:<old mode> <new mode> <old id> <new id> <status>`, then the path.
    while let (Some(entry), Some(path)) = (fields.next(), fields.next()) {
        let new_mode = entry.get(8..14).unwrap_or_default();
        touched.push(Touched {
            path: path.to_vec(),
            added: entry.starts_with(b":000000 "),
            was_submodule: entry.starts_with(b":160000 "),
            becomes_file: new_mode != b"000000" && new_mode != b"160000",
        });
    }
    Ok(touched)
}

/// Refuses what `git switch` would do to files the user has nowhere else.
fn keeps_local_files(git: &Git, touched: &[Touched]) -> Result<(), String> {
    let shown = |t: &Touched| String::from_utf8_lossy(&t.path).into_owned();
    // Git deletes a submodule's folder, with whatever is in it, to put a file there or above.
    let files: HashSet<&[u8]> = touched.iter().filter(|t| t.becomes_file).map(|t| t.path.as_slice()).collect();
    for t in touched.iter().filter(|t| t.was_submodule) {
        let above = t.path.iter().enumerate().filter(|(_, &b)| b == b'/').map(|(i, _)| &t.path[..i]);
        if above.chain([t.path.as_slice()]).any(|p| files.contains(p)) {
            return Err(format!("Nothing was restored: the commits replace the submodule {} with a file", shown(t)));
        }
    }
    // In a sparse checkout it overwrites untracked files in spite of `--no-overwrite-ignore`.
    if out(git, &["config", "--type=bool", "core.sparseCheckout"]).is_ok_and(|v| v == "true") {
        let in_the_way: Vec<String> = added(git, touched, true).iter().map(|t| shown(t)).collect();
        if !in_the_way.is_empty() {
            let list = in_the_way.join("\n\t");
            return Err(format!(
                "Nothing was restored: these files would be overwritten; move or remove them:\n\t{list}"
            ));
        }
    }
    Ok(())
}

/// The added paths that are on disk (`there`), or that are not.
fn added<'a>(git: &Git, touched: &'a [Touched], there: bool) -> Vec<&'a Touched> {
    let exists = |t: &Touched| on_disk(git, t).is_some_and(|p| p.symlink_metadata().is_ok());
    touched.iter().filter(|t| t.added && exists(t) == there).collect()
}

fn on_disk(git: &Git, t: &Touched) -> Option<PathBuf> {
    Some(git.root().join(path_from_git_bytes(&t.path).ok()?))
}

/// Creates the branch `name` at `tip` and switches to it, or changes nothing.
pub(crate) fn switch(git: &Git, name: &str, tip: &str) -> Result<(), String> {
    let branch = format!("refs/heads/{name}");
    // A name below or above another branch's fails only after a switch wrote the files, so try it first.
    let ask = format!("start\ncreate {branch} {tip}\nprepare\nabort\n");
    run(git, &["update-ref", "--stdin"], Some(ask.as_bytes()))
        .map_err(|e| format!("Nothing was restored: {}", message(e)))?;
    let at = |rev: &str| out(git, &["rev-parse", "--verify", "--quiet", rev]).ok();
    let head = at("HEAD");
    let from = match &head {
        Some(head) => head.clone(),
        None => git.empty_tree_with(&options()).map_err(message)?,
    };
    let touched = touched(git, &from, tip)?;
    keeps_local_files(git, &touched)?;
    let new = added(git, &touched, false);
    // One command, so a refused switch leaves no branch. It names the files in the way.
    let args = ["switch", "-q", "--no-overwrite-ignore", "--no-recurse-submodules", "-c", name, tip];
    let Err(e) = run(git, &args, None) else { return Ok(()) };
    let on_branch = out(git, &["symbolic-ref", "--quiet", "HEAD"]).ok().as_ref() == Some(&branch);
    if on_branch && at("HEAD").as_deref() == Some(tip) {
        return Ok(()); // Only the post-checkout hook failed.
    }
    // 1 is a refusal before the first write. Anything else, such as a Git LFS file that cannot be fetched or a
    // refused ref, may have stopped halfway: undo this switch's own writes, and nothing else.
    if !matches!(e, GitError::Failed { code: Some(1), .. }) {
        // Nothing to undo when it stopped before that, at another process's index lock for one.
        let wrote = out(git, &["status", "--porcelain", "--untracked-files=no"]).map_or(true, |s| !s.is_empty())
            || new.iter().filter_map(|t| on_disk(git, t)).any(|p| p.symlink_metadata().is_ok());
        let undone = if wrote { undo(git, head.as_deref(), &touched, &new) } else { Ok(()) };
        if !on_branch && at(&branch).as_deref() == Some(tip) {
            out(git, &["update-ref", "-d", &branch, tip])?;
        }
        if let Err(left) = undone {
            let e = message(e);
            return Err(format!("Git stopped halfway, and not every file could be put back ({left}): {e}"));
        }
    }
    Err(format!("Nothing was restored: {}", message(e)))
}

/// Puts back the files and index entries a switch changed: `new` were not on disk before it, and the
/// others of `touched` were as in `head`.
fn undo(git: &Git, head: Option<&str>, touched: &[Touched], new: &[&Touched]) -> Result<(), String> {
    for path in new.iter().filter_map(|t| on_disk(git, t)) {
        if path.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    let Some(head) = head else { return out(git, &["read-tree", "--empty"]).map(drop) };
    out(git, &["read-tree", "-m", head])?;
    let old: Vec<u8> =
        touched.iter().filter(|t| !t.added && !t.was_submodule).flat_map(|t| [&t.path[..], b"\0"].concat()).collect();
    if old.is_empty() {
        return Ok(());
    }
    let args = ["--literal-pathspecs", "checkout", "-q", "-f", "--pathspec-from-file=-", "--pathspec-file-nul", head];
    run(git, &args, Some(&old)).map(drop).map_err(message)
}

/// Whether `text` is a branch series.
pub fn is_series(text: &str) -> bool {
    text.lines().next().is_some_and(mail::is_mail_start)
}

/// Restores `text` as the new branch `name` and switches to it: on the commit it names as its base, or on the
/// current one (`on_head`), or without a parent (an entire history). Until every commit applied, neither the
/// repository's branches nor the user's files are touched. Returns how many commits it made.
pub fn restore(git: &Git, text: &str, name: &str, on_head: bool) -> Result<(u32, Unverified), String> {
    let series = Series::parse(text)?;
    if series.count == 0 {
        return Err("The clipboard holds no branch commits (git format-patch)".into());
    }
    let (git_dir, common_dir) = git_dirs(git)?;
    ready(git, &git_dir)?;
    out(git, &["check-ref-format", "--branch", name])?;
    if out(git, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]).is_ok() {
        return Err(format!("A branch named '{name}' already exists"));
    }
    let start = match &series.base {
        _ if on_head => out(git, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok(),
        Some(base) => {
            let commit = format!("{base}^{{commit}}");
            Some(out(git, &["rev-parse", "--verify", "--quiet", "--end-of-options", &commit]).map_err(|_| {
                let short: String = base.chars().take(8).collect();
                format!("Base commit {short} is not in this repository; fetch it, or restore on the current HEAD")
            })?)
        }
        None => None,
    };

    sweep_scratch();
    let (_scratch, tip) = replay(git, &common_dir, start.as_deref(), &identity(git)?, &series)?;
    // Applying can take minutes, and the user may have gone on working.
    ready(git, &git_dir)?;
    switch(git, name, &tip)?;
    Ok((series.count as u32, series.unverified))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sweep_deletes_only_abandoned_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = |name: &str| {
            let dir = tmp.path().join(name);
            fs::create_dir_all(dir.join("tree")).unwrap();
            File::create(dir.join("lock")).unwrap();
            dir
        };
        let running = Scratch::create_in(tmp.path()).unwrap();
        let (abandoned, other) = (folder("openidea-restore-abandoned"), folder("other"));
        sweep(tmp.path());
        assert!(running.dir.path().join("lock").exists() && other.exists() && !abandoned.exists());
    }

    #[test]
    fn numbers_and_signatures_tell_whether_a_text_is_whole() {
        let all = |numbers: &[(u32, u32)], signed: &[bool], fixed, base| {
            check(&numbers.iter().map(|&n| Some(n)).collect::<Vec<_>>(), signed, fixed, base)
        };
        let before = |before| Ok(Unverified { before, ..Unverified::default() });
        let yes = [true; 5];
        assert_eq!(all(&[(1, 2), (2, 2), (1, 3), (2, 3), (3, 3)], &yes, false, false), before(0));
        assert_eq!(all(&[(3, 5), (4, 5), (5, 5)], &yes[..3], false, false), before(2));
        assert_eq!(all(&[(3, 5), (4, 5), (5, 5)], &yes[..3], false, true), before(0));
        // A base stands only for the output it is in.
        assert_eq!(all(&[(1, 1), (2, 2)], &yes[..2], false, true), before(1));
        for lost in [&[(1, 3), (2, 3)][..], &[(1, 3), (3, 3)], &[(1, 2), (1, 2), (2, 2)]] {
            assert!(all(lost, &yes[..lost.len()], false, true).unwrap_err().contains("holds"));
        }
        assert!(all(&[(2, 3), (3, 3)], &yes[..2], true, false).unwrap_err().contains("holds 2 of 3"));
        assert!(all(&[(1, 2), (2, 2)], &[true, false], false, true).unwrap_err().contains("middle"));
        // Two outputs, the last one without signatures.
        assert!(all(&[(1, 1), (1, 1)], &[true, false], false, false).unwrap().end);
        assert!(check(&[None], &[true], false, false).unwrap().count);
        assert!(!check(&[None], &[true], true, false).unwrap().count);
    }
}
