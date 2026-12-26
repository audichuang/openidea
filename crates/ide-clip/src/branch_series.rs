//! A branch's commits as `git format-patch` text, and back as a new branch (ClipCode for VS Code's Copy and
//! Paste Branch Commits). The text is a plain mbox any `git am` reads.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::gitrun::RunOptions;
use crate::gitsrc::{Git, GitError, path_from_git_bytes};

/// The date Git writes on every mail, which tells a mail's first line from text.
const MAIL_DATE: &str = "Mon Sep 17 00:00:00 2001";
const SCRATCH_PREFIX: &str = "openidea-restore-";

/// Settings of the user's that would change the text and have no option of their own.
const COPY_CONFIG: [&str; 8] = [
    "-c",
    "i18n.logOutputEncoding=UTF-8",
    "-c",
    "format.encodeEmailHeaders=true",
    "-c",
    "format.mboxrd=false",
    "-c",
    "format.useAutoBase=false",
];
const COPY_OPTIONS: [&str; 26] = [
    "format-patch",
    "--stdout",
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
const RESTORE_CONFIG: [&str; 28] = [
    "-c",
    "i18n.commitEncoding=UTF-8",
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
    "submodule.recurse=false",
    "-c",
    "merge.renames=true",
    "-c",
    // `git am` writes the whole index for every patch: two thirds of its time on 60,000 files.
    "index.skipHash=true",
];

/// Operations a branch switch would pull the rug from under.
const IN_PROGRESS: [(&str, &str); 5] = [
    ("rebase-apply", "git am or rebase"),
    ("rebase-merge", "rebase"),
    ("MERGE_HEAD", "merge"),
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
];

/// What Git said, without its advice: that names commands for a state the user is not in.
fn message(e: GitError) -> String {
    match &e {
        GitError::Failed { stderr, .. } => {
            let said: Vec<&str> = stderr.lines().filter(|l| !l.starts_with("hint:")).collect();
            if said.is_empty() { e.to_string() } else { said.join("\n") }
        }
        _ => e.to_string(),
    }
}

/// Applying a long series can take minutes, and a killed checkout would leave half of its files.
fn options() -> RunOptions {
    RunOptions { timeout: Duration::from_secs(3600), max_stdout: usize::MAX, ..RunOptions::default() }
}

fn out(git: &Git, args: &[&str]) -> Result<String, String> {
    let out = git.run_with(args, &options()).map_err(message)?;
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

fn is_mail_start(line: &str) -> bool {
    let id = line.trim_end().strip_prefix("From ").and_then(|l| l.strip_suffix(MAIL_DATE));
    id.is_some_and(|id| (41..=65).contains(&id.len()) && id.trim_end().bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The mails of `text`.
fn mails(text: &str) -> Vec<&str> {
    let (mut at, mut starts) = (0, Vec::new());
    for line in text.split_inclusive('\n') {
        if is_mail_start(line) {
            starts.push(at);
        }
        at += line.len();
    }
    starts.iter().enumerate().map(|(i, &s)| &text[s..starts.get(i + 1).copied().unwrap_or(at)]).collect()
}

/// A mail around its `Subject` value.
fn split_subject(mail: &str) -> Option<(&str, &str)> {
    let headers = &mail[..mail.find("\n\n").map_or(mail.len(), |end| end + 1)];
    let at = headers.find("\nSubject:")? + "\nSubject:".len();
    Some((&mail[..at], mail[at..].strip_prefix(' ').unwrap_or(&mail[at..])))
}

/// The commits of `range` (`git format-patch` arguments) as an mbox.
///
/// Git numbers mails only when it also joins a title's lines into one, so the numbers are added here.
pub fn copy(git: &Git, range: &[&str]) -> Result<String, String> {
    let mut args = COPY_CONFIG.to_vec();
    args.extend(COPY_OPTIONS);
    args.extend(range);
    let raw = git.run_with(&args, &options()).map_err(message)?.stdout;
    let raw = String::from_utf8_lossy(&raw);
    let mails = mails(&raw);
    let (count, width) = (mails.len(), mails.len().to_string().len());
    let mut text = String::with_capacity(raw.len() + count * 24);
    for (i, mail) in mails.into_iter().enumerate() {
        let (head, rest) = split_subject(mail).ok_or("unexpected git output: a patch without a subject")?;
        let number = if count > 1 { format!(" {:0width$}/{count}", i + 1) } else { String::new() };
        text.push_str(&format!("{head} [PATCH{number}] {rest}"));
    }
    Ok(text)
}

/// The text to feed `git am --keep`, and whether a commit in it changes no file.
fn mbox(text: &str) -> (String, bool) {
    let mut text = text.to_string();
    // An application turned every line end into CRLF; a CRLF of a file is `\r\r\n` then.
    if text.split('\n').next().is_some_and(|l| l.ends_with('\r')) {
        text = text.replace("\r\n", "\n");
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let (mut out, mut any_empty) = (String::with_capacity(text.len()), false);
    for mail in mails(&text) {
        let empty = !mail.contains("\ndiff --git ");
        any_empty |= empty;
        // Without a patch, the text after the message would become part of it.
        let mail = if empty { without_trailer(mail) } else { mail };
        match split_subject(mail) {
            Some((head, rest)) => {
                out.push_str(head);
                out.push(' ');
                out.push_str(without_number(rest));
            }
            None => out.push_str(mail),
        }
        if empty {
            out.push_str("\n\n");
        }
    }
    (out, any_empty)
}

/// A subject without the `[PATCH n/m] ` that `git format-patch` puts before it.
fn without_number(subject: &str) -> &str {
    let tag = subject.strip_prefix('[').and_then(|s| s.split_once(']'));
    let numbered = |tag: &str| {
        let last = tag.rsplit(' ').next().unwrap_or(tag);
        last.split_once('/').is_some_and(|(n, m)| n.parse::<u32>().is_ok() && m.parse::<u32>().is_ok())
    };
    match tag {
        Some((tag, rest)) if !tag.contains('\n') && (tag.contains("PATCH") || numbered(tag)) => {
            rest.strip_prefix(' ').unwrap_or(rest)
        }
        _ => subject,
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
struct Scratch {
    // Before `dir`: Windows cannot delete a folder holding an open file.
    _lock: File,
    dir: tempfile::TempDir,
}

impl Scratch {
    /// On the commit `start`, or on a ref only this Git folder has, which does not exist yet.
    fn create(git: &Git, common_dir: &Path, start: Option<&str>) -> Result<Self, String> {
        let io = |e: std::io::Error| e.to_string();
        let dir = tempfile::Builder::new().prefix(SCRATCH_PREFIX).tempdir().map_err(io)?;
        let lock = File::create(dir.path().join("lock")).map_err(io)?;
        lock.lock().map_err(io)?;
        let at = |p: &str| dir.path().join(p);
        for p in ["tree", "hooks", "git/refs"] {
            fs::create_dir_all(at(p)).map_err(io)?;
        }
        fs::write(at("git/commondir"), common_dir.as_os_str().as_encoded_bytes()).map_err(io)?;
        let head = start.map_or("ref: refs/worktree/restore\n".to_string(), |id| format!("{id}\n"));
        fs::write(at("git/HEAD"), head).map_err(io)?;
        let scratch = Self { _lock: lock, dir };
        if common_dir.join("reftable").is_dir() {
            // There HEAD is a record of the table, and the file only marks a Git folder.
            let at = |p: &str| scratch.dir.path().join(p);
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
        let at = |p: &str| self.dir.path().join(p);
        let mut hooks = std::ffi::OsString::from("core.hooksPath=");
        hooks.push(at("hooks"));
        let mut cmd = git.command();
        cmd.current_dir(at("tree")).env("GIT_DIR", at("git")).env("GIT_WORK_TREE", at("tree"));
        cmd.args(RESTORE_CONFIG).arg("-c").arg(hooks).args(args);
        let out = git.exec(cmd, args[0], input, &options()).map_err(message)?;
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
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

/// Restores `text` as the new branch `name` and switches to it: on `base`, or on the current commit
/// (`on_head`), or without a parent (an entire history). Until every commit applied, neither the
/// repository's branches nor the user's files are touched. Returns how many commits it made.
pub fn restore(git: &Git, text: &str, name: &str, base: Option<&str>, on_head: bool) -> Result<u32, String> {
    let (mbox, any_empty) = mbox(text);
    if mbox.is_empty() {
        return Err("The clipboard holds no branch commits (git format-patch)".into());
    }
    let dirs = git.run_with(&["rev-parse", "--git-dir", "--git-common-dir"], &options()).map_err(message)?.stdout;
    let mut dirs = dirs
        .split(|&b| b == b'\n')
        .map(|d| Ok::<PathBuf, String>(git.root().join(path_from_git_bytes(d).map_err(message)?)));
    let (git_dir, common_dir) = (dirs.next().ok_or("no git dir")??, dirs.next().ok_or("no common git dir")??);
    if let Some((_, what)) = IN_PROGRESS.iter().find(|(f, _)| git_dir.join(f).exists()) {
        return Err(format!("Finish or abort the {what} in progress before restoring branch commits"));
    }
    if !out(git, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err("Commit or stash your changes before restoring branch commits".into());
    }
    out(git, &["check-ref-format", "--branch", name])?;
    let branch = format!("refs/heads/{name}");
    if out(git, &["rev-parse", "--verify", "--quiet", &branch]).is_ok() {
        return Err(format!("A branch named '{name}' already exists"));
    }
    let start = match base {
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
    let scratch = Scratch::create(git, &common_dir, start.as_deref())?;
    if start.is_some() {
        // Only the index: `git am` writes the files it changes, and the rest of a large tree is not needed.
        scratch.run(git, &["read-tree", "HEAD"], None)?;
    }
    let mut am =
        vec!["am", "--quiet", "--3way", "--keep", "--keep-cr", "--whitespace=nowarn", "--no-scissors", "--no-signoff"];
    if any_empty {
        // Git 2.34 or later.
        am.push("--empty=keep");
    }
    scratch
        .run(git, &am, Some(mbox.as_bytes()))
        .map_err(|e| format!("The commits did not apply; nothing was restored: {e}"))?;
    let tip = scratch.run(git, &["rev-parse", "HEAD"], None)?;
    drop(scratch);

    // One command, so a refused switch leaves no branch. It names the files in the way.
    if let Err(e) = out(git, &["checkout", "-q", "--no-overwrite-ignore", "-b", name, &tip, "--"]) {
        // A failing post-checkout hook also fails the command, after the switch.
        if out(git, &["rev-parse", "--verify", "--quiet", &branch]).ok().as_ref() != Some(&tip) {
            return Err(format!("Nothing was restored: {e}"));
        }
    }
    let range = start.map_or_else(|| tip.clone(), |s| format!("{s}..{tip}"));
    out(git, &["rev-list", "--count", &range])?.parse().map_err(|e| format!("unexpected git output: {e}"))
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
            let lock = File::create(dir.join("lock")).unwrap();
            (dir, lock)
        };
        let (running, lock) = folder("openidea-restore-running");
        lock.lock().unwrap();
        let (abandoned, _) = folder("openidea-restore-abandoned");
        let (other, _) = folder("other");
        sweep(tmp.path());
        assert!(running.exists() && other.exists() && !abandoned.exists());
    }

    #[test]
    fn only_git_numbers_leave_a_subject() {
        assert_eq!(without_number("[PATCH 01/10] [FIX] a"), "[FIX] a");
        assert_eq!(without_number("[PATCH] Re: a"), "Re: a");
        assert_eq!(without_number("[TEAM 1/2] a"), "a");
        assert_eq!(without_number("[FIX] a"), "[FIX] a");
        assert_eq!(without_number("a [PATCH]"), "a [PATCH]");
    }

    #[test]
    fn a_line_like_a_mail_start_needs_a_commit_id() {
        let id = "0123456789abcdef0123456789abcdef01234567";
        assert!(is_mail_start(&format!("From {id} {MAIL_DATE}\n")));
        assert!(!is_mail_start("From someone Mon Sep 17 00:00:00 2001\n"));
        assert!(!is_mail_start(&format!("From {id} \n")));
    }
}
