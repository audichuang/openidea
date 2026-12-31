//! A branch with its commits exactly as they are (merges, commit ids, committers, modes and links), as a Git
//! bundle in Base64. Only OpenIDEA reads this text; `branch_series` writes what other tools read.

use std::fs;

use crate::branch_series::{
    SHALLOW, Scratch, git_dirs, message, options, out, ready, run, sweep_scratch, switch, tip_and_fork,
};
use crate::gitrun::RunOptions;
use crate::gitsrc::{Git, GitError};
use crate::nontext::{self, NonTextHeader};

/// The first line: this, then the bundle's size, its SHA-256 and the branch it was copied from.
const MARK: &str = "OpenIDEA branch bundle v1 ";

/// Base64 makes a third more of it, which a window can still hold as one string.
const MAX_BUNDLE: usize = 256 * 1024 * 1024;

pub struct Copied {
    pub text: String,
    pub commits: u32,
    /// The commit the other repository must have; none for an entire history.
    pub base: Option<String>,
}

pub struct Restored {
    pub commits: u32,
    /// The repository had no commit yet, so the branch is checked out, as a clone's is.
    pub switched: bool,
}

/// The commits of the local `branch` since it left main / master / develop / dev / trunk, or its entire history
/// (`full`).
pub fn copy(git: &Git, branch: &str, full: bool) -> Result<Copied, String> {
    let name = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    let branch = format!("refs/heads/{name}");
    let (tip, base) = tip_and_fork(git, &branch, None, full).map_err(|e| e.replace(&branch, name))?;
    let not_base = base.as_ref().map(|id| format!("^{id}"));

    let mut list = vec!["rev-list", &tip];
    list.extend(not_base.as_deref());
    let commits = out(git, &list)?;
    // A shallow clone lacks the parents of the commits at its edge, and the other side could not restore them.
    let edge = fs::read_to_string(git_dirs(git)?.1.join("shallow")).unwrap_or_default();
    if commits.lines().any(|id| edge.lines().any(|e| e == id)) {
        return Err(format!("This clone lacks a part of the history of {name}{SHALLOW}"));
    }

    let mut create = vec!["bundle", "create", "--quiet", "-", &branch];
    create.extend(not_base.as_deref());
    let mut cmd = git.command();
    cmd.args(&create);
    let limited = RunOptions { max_stdout: MAX_BUNDLE, ..options() };
    let bundle = match git.exec(cmd, "bundle", None, &limited) {
        Ok(found) => found.stdout,
        Err(GitError::OutputLimit { .. }) => {
            return Err(format!("The commits of {name} take more than 256 MB, too much for the clipboard"));
        }
        Err(e) => return Err(message(e)),
    };
    let text = format!(
        "{MARK}{} {} {name}\n{}\n",
        bundle.len(),
        nontext::sha256_hex(&bundle),
        nontext::encode_wrapped(&bundle)
    );
    Ok(Copied { text, commits: commits.lines().count() as u32, base })
}

/// Whether `text` is a copied branch.
pub fn is_bundle(text: &str) -> bool {
    text.starts_with(MARK)
}

fn decode(text: &str) -> Result<Vec<u8>, String> {
    let (first, body) = text.split_once('\n').unwrap_or((text, ""));
    let mut fields = first.strip_prefix(MARK).unwrap_or_default().split_whitespace();
    let header = fields
        .next()
        .and_then(|size| size.parse().ok())
        .zip(fields.next())
        .map(|(size, sha256)| NonTextHeader { size, sha256: sha256.to_string() })
        .ok_or("The clipboard holds no copied branch")?;
    nontext::decode_verified(body, &header)
        .map_err(|e| format!("The copied branch is cut or changed ({e}); nothing was restored. Copy it again"))
}

/// What a bundle says before its objects.
#[derive(Debug, PartialEq)]
struct Head {
    needs: Vec<String>,
    tip: String,
    branch: String,
}

impl Head {
    fn parse(bundle: &[u8]) -> Option<Self> {
        let end = bundle.windows(2).position(|w| w == b"\n\n")?;
        let mut lines = std::str::from_utf8(&bundle[..end]).ok()?.lines();
        lines.next().filter(|l| l.starts_with("# v"))?;
        let id = |line: &str| {
            let id = line.split(' ').next().unwrap_or_default();
            (id.len() >= 40 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_string())
        };
        let (mut needs, mut head) = (Vec::new(), None);
        for line in lines.filter(|l| !l.starts_with('@')) {
            if let Some(commit) = line.strip_prefix('-') {
                needs.push(id(commit)?);
            } else {
                let branch = line.split_once(' ')?.1;
                // Copying writes one branch.
                if head.is_some() || !branch.starts_with("refs/heads/") {
                    return None;
                }
                head = Some((id(line)?, branch.to_string()));
            }
        }
        let (tip, branch) = head?;
        Some(Self { needs, tip, branch })
    }
}

/// Restores `text` as the new branch `name`, with the commits it was copied with. The branch the user is on, the
/// index and the files stay as they are, unless the repository has no commit yet.
pub fn restore(git: &Git, text: &str, name: &str) -> Result<Restored, String> {
    let bundle = decode(text)?;
    let head = Head::parse(&bundle).ok_or("The clipboard holds no copied branch")?;
    let branch = format!("refs/heads/{name}");
    out(git, &["check-ref-format", "--branch", name])?;
    if out(git, &["rev-parse", "--verify", "--quiet", &branch]).is_ok() {
        return Err(format!("A branch named '{name}' already exists"));
    }
    for id in &head.needs {
        if out(git, &["rev-parse", "--verify", "--quiet", &format!("{id}^{{commit}}")]).is_err() {
            return Err(format!(
                "Commit {} is not in this repository; fetch it, or copy the entire history of the branch",
                &id[..8]
            ));
        }
    }
    let unborn = out(git, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err();
    let git_dir = git_dirs(git)?.0;
    if unborn {
        ready(git, &git_dir)?;
    }

    sweep_scratch();
    let io = |e: std::io::Error| e.to_string();
    let scratch = Scratch::create_in(&std::env::temp_dir()).map_err(io)?;
    let file = scratch.dir.path().join("branch.bundle");
    fs::write(&file, &bundle).map_err(io)?;
    // Brings the objects alone and checks that none is missing. A branch given here would be moved when it exists.
    let fetch = [
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "-c",
        "protocol.file.allow=always",
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-prune",
        "--no-recurse-submodules",
        "--no-write-fetch-head",
        file.to_str().ok_or("The system temp folder's path is not Unicode")?,
        &head.branch,
    ];
    run(git, &fetch, None).map_err(|e| format!("Nothing was restored: {}", message(e)))?;

    let mut count = vec!["rev-list".to_string(), "--count".to_string(), head.tip.clone()];
    count.extend(head.needs.iter().map(|id| format!("^{id}")));
    let count: Vec<&str> = count.iter().map(String::as_str).collect();
    let commits = out(git, &count)?.parse().map_err(|_| "unexpected git output: no commit count")?;
    if unborn {
        ready(git, &git_dir)?;
        switch(git, name, &head.tip)?;
    } else {
        // All zeros: only when the branch still does not exist.
        let absent = "0".repeat(head.tip.len());
        let create = ["update-ref", "-m", "branch: Restored by ClipCode", &branch, &head.tip, &absent];
        out(git, &create).map_err(|e| format!("Nothing was restored: {e}"))?;
    }
    Ok(Restored { commits, switched: unborn })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_head_names_one_branch_and_what_it_needs() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let text = format!("# v2 git bundle\n-{a} the base\n{b} refs/heads/topic\n\nPACK");
        let head = Head { needs: vec![a.clone()], tip: b.clone(), branch: "refs/heads/topic".into() };
        assert_eq!(Head::parse(text.as_bytes()), Some(head));
        for bad in [
            format!("# v2 git bundle\n{b} --upload-pack=x\n\nPACK"),
            format!("# v2 git bundle\n{a} refs/heads/x\n{b} refs/heads/y\n\nPACK"),
            format!("# v2 git bundle\n-{a}\n\nPACK"),
            format!("{b} refs/heads/topic\n\nPACK"),
        ] {
            assert_eq!(Head::parse(bad.as_bytes()), None, "{bad}");
        }
    }
}
