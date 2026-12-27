//! A branch's commits as `git format-patch` text, and back as a new branch (ClipCode for VS Code's Copy and
//! Paste Branch Commits). The text is a plain mbox any `git am` reads.

use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::gitrun::{RunOptions, RunOutput};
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
const RESTORE_CONFIG: [&str; 32] = [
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

fn run(git: &Git, args: &[&str], input: Option<&[u8]>) -> Result<RunOutput, GitError> {
    let mut cmd = git.command();
    // Set when a Git hook or alias started the application: it names another repository's index.
    cmd.args(args).env_remove("GIT_INDEX_FILE");
    git.exec(cmd, args[0], input, &options())
}

fn out(git: &Git, args: &[&str]) -> Result<String, String> {
    let out = run(git, args, None).map_err(message)?;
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

/// The text to feed `git am --keep`, how many commits it holds, and whether one of them changes no file.
fn mbox(text: &str) -> (String, usize, bool) {
    let mut text = text.to_string();
    // An application turned every line end into CRLF; a CRLF of a file is `\r\r\n` then.
    if text.split('\n').next().is_some_and(|l| l.ends_with('\r')) {
        text = text.replace("\r\n", "\n");
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let (mut out, mut count, mut any_empty) = (String::with_capacity(text.len()), 0, false);
    for mail in mails(&text) {
        let empty = !mail.contains("\ndiff --git ");
        if empty && split_subject(mail).is_some_and(|(_, s)| split_number(s).0 == Some(0)) {
            continue; // A cover letter: `[PATCH 0/m]`.
        }
        count += 1;
        any_empty |= empty;
        // Without a patch, the text after the message would become part of it.
        let mail = if empty { without_trailer(mail) } else { mail };
        match split_subject(mail) {
            Some((head, rest)) => {
                out.push_str(head);
                out.push(' ');
                out.push_str(split_number(rest).1);
            }
            None => out.push_str(mail),
        }
        if empty {
            out.push_str("\n\n");
        }
    }
    (out, count, any_empty)
}

/// The n of the `[PATCH n/m] ` that `git format-patch` puts before a subject, and the subject without it.
fn split_number(subject: &str) -> (Option<u32>, &str) {
    let Some((tag, rest)) = subject.strip_prefix('[').and_then(|s| s.split_once(']')) else {
        return (None, subject);
    };
    let last = tag.rsplit(' ').next().unwrap_or(tag).split_once('/');
    let number = last.and_then(|(n, m)| m.parse::<u32>().ok().and(n.parse().ok()));
    if tag.contains('\n') || (number.is_none() && !tag.contains("PATCH")) {
        return (None, subject);
    }
    (number, rest.strip_prefix(' ').unwrap_or(rest))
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
    /// The repository's own `-c` settings: those it includes for its folder do not reach the scratch folder.
    config: Vec<String>,
}

impl Scratch {
    fn create_in(folder: &Path) -> std::io::Result<Self> {
        let dir = tempfile::Builder::new().prefix(SCRATCH_PREFIX).tempdir_in(folder)?;
        let lock = File::create(dir.path().join("lock"))?;
        lock.lock()?;
        Ok(Self { _lock: lock, dir, config: Vec::new() })
    }

    /// On the commit `start`, or on a ref only this Git folder has, which does not exist yet.
    fn create(git: &Git, common_dir: &Path, start: Option<&str>, config: &[String]) -> Result<Self, String> {
        let io = |e: std::io::Error| e.to_string();
        let mut scratch = Self::create_in(&std::env::temp_dir()).map_err(io)?;
        scratch.config = config.to_vec();
        let at = |p: &str| scratch.dir.path().join(p);
        for p in ["tree", "hooks", "git/refs"] {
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
        let at = |p: &str| self.dir.path().join(p);
        let mut hooks = std::ffi::OsString::from("core.hooksPath=");
        hooks.push(at("hooks"));
        let mut cmd = git.command();
        cmd.current_dir(at("tree")).env("GIT_DIR", at("git")).env("GIT_WORK_TREE", at("tree"));
        cmd.env_remove("GIT_COMMON_DIR").env_remove("GIT_INDEX_FILE");
        cmd.args(&self.config).args(RESTORE_CONFIG).arg("-c").arg(hooks).args(args);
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

/// Whether a branch can be switched to without cancelling an operation or carrying changes along.
fn ready(git: &Git, git_dir: &Path) -> Result<(), String> {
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
fn switch(git: &Git, name: &str, tip: &str) -> Result<(), String> {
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

/// Restores `text` as the new branch `name` and switches to it: on `base`, or on the current commit
/// (`on_head`), or without a parent (an entire history). Until every commit applied, neither the
/// repository's branches nor the user's files are touched. Returns how many commits it made.
pub fn restore(git: &Git, text: &str, name: &str, base: Option<&str>, on_head: bool) -> Result<u32, String> {
    let (mbox, count, any_empty) = mbox(text);
    if mbox.is_empty() {
        return Err("The clipboard holds no branch commits (git format-patch)".into());
    }
    let dirs = run(git, &["rev-parse", "--git-dir", "--git-common-dir"], None).map_err(message)?.stdout;
    let mut dirs = dirs
        .split(|&b| b == b'\n')
        .map(|d| Ok::<PathBuf, String>(git.root().join(path_from_git_bytes(d).map_err(message)?)));
    let (git_dir, common_dir) = (dirs.next().ok_or("no git dir")??, dirs.next().ok_or("no common git dir")??);
    ready(git, &git_dir)?;
    out(git, &["check-ref-format", "--branch", name])?;
    if out(git, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]).is_ok() {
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
    let mut am =
        vec!["am", "--quiet", "--3way", "--keep", "--keep-cr", "--whitespace=nowarn", "--no-scissors", "--no-signoff"];
    if any_empty {
        am.push("--empty=keep");
    }
    let config = identity(git)?;
    let attempt = |full| {
        let scratch = Scratch::create(git, &common_dir, start.as_deref(), &config)?;
        apply(git, &scratch, start.as_deref(), &am, &mbox, full)
    };
    let tip = match attempt(false) {
        Err(_) if start.is_some() => attempt(true)?,
        done => done?,
    };

    // `git am` leaves out a patch whose changes are already there, and still succeeds.
    let range = start.map_or_else(|| tip.clone(), |s| format!("{s}..{tip}"));
    let made: usize =
        out(git, &["rev-list", "--count", &range])?.parse().map_err(|e| format!("unexpected git output: {e}"))?;
    if made != count {
        return Err(format!(
            "Only {made} of {count} commits applied; the changes of the others are already there. Nothing was restored"
        ));
    }
    // Applying can take minutes, and the user may have gone on working.
    ready(git, &git_dir)?;
    switch(git, name, &tip)?;
    Ok(count as u32)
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
    fn only_git_numbers_leave_a_subject() {
        let without_number = |s| split_number(s).1;
        assert_eq!(without_number("[PATCH 01/10] [FIX] a"), "[FIX] a");
        assert_eq!(without_number("[PATCH] Re: a"), "Re: a");
        assert_eq!(without_number("[TEAM 1/2] a"), "a");
        assert_eq!(without_number("[FIX] a"), "[FIX] a");
        assert_eq!(without_number("a [PATCH]"), "a [PATCH]");
        assert_eq!(split_number("[PATCH 00/11] cover").0, Some(0));
    }

    #[test]
    fn a_line_like_a_mail_start_needs_a_commit_id() {
        let id = "0123456789abcdef0123456789abcdef01234567";
        assert!(is_mail_start(&format!("From {id} {MAIL_DATE}\n")));
        assert!(!is_mail_start("From someone Mon Sep 17 00:00:00 2001\n"));
        assert!(!is_mail_start(&format!("From {id} \n")));
    }
}
