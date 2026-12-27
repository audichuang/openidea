//! Runs ClipCode copy, paste, replay and branch restore without the app: one JSON request per stdin line, one JSON
//! answer per stdout line. `.agents/skills/fork-verify/scripts/clipcode-roundtrip.py` drives it; as an example it
//! keeps compiling when these functions change.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use ide_clip::settings::Settings;
use ide_host::ops::clip::*;
use serde_json::{Value, json};

fn answer<T: serde::Serialize>(result: ide_core::IdeResult<T>) -> Value {
    match result {
        Ok(value) => json!(value),
        Err(e) => json!({ "error": e.message }),
    }
}

fn run(req: &Value) -> Value {
    let text = |key: &str| req[key].as_str().unwrap_or_default();
    let repo = Path::new(text("repo"));
    let paths = || -> Vec<PathBuf> {
        req["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|p| repo.join(p)).collect()
    };
    let settings = Settings::default();
    let copy = |source| answer(copy_with(repo, source, &settings, ClipNonTextMode::Include));
    match text("op") {
        "copy_files" => copy(ClipCopySource::Files { paths: paths() }),
        "copy_staged" => copy(ClipCopySource::Changes { paths: paths(), side: ClipChangeSide::Staged }),
        "copy_unstaged" => copy(ClipCopySource::Changes { paths: paths(), side: ClipChangeSide::Unstaged }),
        "copy_commit" => copy(ClipCopySource::Commits {
            repo: repo.into(),
            tip: text("rev").into(),
            selected: vec![text("rev").into()],
            paths: Vec::new(),
        }),
        "preview" => answer(paste_preview_into(repo, Some(repo), &[], text("text"), false, &[], &settings)),
        "apply" => answer(paste_apply(ClipPasteApply {
            id: req["id"].as_u64().unwrap_or_default() as u32,
            overwrite: (0..req["rows"].as_u64().unwrap_or_default() as u32).collect(),
            overwrite_existing: true,
            ..Default::default()
        })),
        "copy_branch" => answer(copy_branch_series(repo, text("branch"), None, false)),
        "paste_branch" => answer(paste_branch_series(repo, text("text"), text("branch"), false)),
        op => json!({ "error": format!("unknown op {op}") }),
    }
}

fn main() -> io::Result<()> {
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        writeln!(out, "{}", run(&serde_json::from_str(&line?)?))?;
        out.flush()?;
    }
    Ok(())
}
