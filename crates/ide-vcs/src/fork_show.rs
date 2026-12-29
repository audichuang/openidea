//! Fork-owned: commits and ranges as the text `git show` / `git diff -M` print, read in this process.
//!
//! The user's diff settings (`diff.context`, `diff.algorithm`, `core.abbrev`…) do not apply: the text is Git's
//! default one. What gix cannot read here (an object a partial clone has not fetched, the edge of a shallow
//! clone, replaced objects) is read by Git, with the same settings.

use gix::ObjectId;
use gix::bstr::{BString, ByteSlice};
use gix::diff::blob::{Algorithm, Diff, InternedInput};
use ide_core::{CancellationToken, IdeError, IdeResult};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const CONTEXT: usize = 3;
const MAX_SCORE: u64 = 60_000;
const MIN_SCORE: u64 = 30_000;
const MIN_BASENAME_SCORE: u64 = 45_000;
const RENAME_LIMIT: usize = 1000;
/// Git reads what is larger, in its own process: a file, and the table that lines up what two parents of a
/// merge lost at one place.
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_LOST: usize = 25_000_000;
/// Lines of a file in a merge: the result's and every parent's.
const MAX_MERGE: usize = 1_000_000;
/// Lines a comparison searches, and lines it finds changed; see `compute`.
const MAX_LINES: usize = 65_533;
const MAX_EDITS: usize = 512;
const GITLINK: u32 = 0o160000;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Side {
    mode: u32,
    id: ObjectId,
}

fn regular(s: Side) -> bool {
    s.mode & 0o170000 == 0o100000
}

/// One file of a two-tree diff, renames paired.
#[derive(Clone)]
struct Change {
    path: BString,
    old_path: Option<BString>,
    old: Option<Side>,
    new: Option<Side>,
    score: u64,
}

type MergeFiles = BTreeMap<BString, (Option<Side>, Vec<Option<Side>>)>;

#[derive(Clone, Copy, PartialEq)]
enum DiffAttr {
    Auto,
    Text,
    Binary,
    Java,
}

/// Git's own diff drivers but `java`: each has its rules for the text after `@@`.
const BUILT_IN: [&str; 27] = [
    "ada", "bash", "bibtex", "cpp", "csharp", "css", "dts", "elixir", "fortran", "fountain", "golang", "html", "ini",
    "kotlin", "markdown", "matlab", "objc", "pascal", "perl", "php", "python", "r", "ruby", "rust", "scheme", "swift",
    "tex",
];

struct Reader {
    repo: gix::Repository,
    attrs: Option<(gix::worktree::Stack, gix::attrs::search::Outcome)>,
    names: std::sync::Arc<Names>,
    cancel: CancellationToken,
    /// The last two blobs read: the next commit's old side is this one's new side.
    recent: std::collections::VecDeque<(ObjectId, std::sync::Arc<Vec<u8>>)>,
}

/// Shortens object ids. gix looks at the loose object folder for every id, which threads then wait on.
struct Names {
    len: usize,
    dirs: Vec<PathBuf>,
    /// Loose objects by first byte, listed when an id with that byte is shortened.
    loose: Vec<OnceLock<Vec<ObjectId>>>,
    packs: Vec<gix::odb::pack::index::File>,
}

impl Names {
    fn new(repo: &gix::Repository) -> Res<Self> {
        let kind = repo.object_hash();
        let mut dirs = vec![repo.objects.store_ref().path().to_owned()];
        dirs.extend(repo.objects.store_ref().alternate_db_paths()?);
        let (mut packs, mut count) = (Vec::new(), 0);
        let use_joined = repo.config_snapshot().boolean("core.multiPackIndex") != Some(false);
        for dir in &dirs {
            if use_joined && dir.join("pack/multi-pack-index.d").is_dir() {
                return Err("an incremental multi-pack-index".into());
            }
            // Git counts an object that several of its packs hold once.
            let joined = dir.join("pack/multi-pack-index");
            let joined = if use_joined && joined.is_file() {
                Some(gix::odb::pack::multi_index::File::at(joined, None)?)
            } else {
                None
            };
            count += joined.as_ref().map_or(0, |j| j.num_objects() as u64);
            for file in std::fs::read_dir(dir.join("pack")).into_iter().flatten().flatten() {
                if file.path().extension().is_some_and(|e| e == "idx") {
                    let pack = gix::odb::pack::index::File::at(file.path(), kind)?;
                    if !joined
                        .as_ref()
                        .is_some_and(|j| j.index_names().iter().any(|n| *n == file.path().file_name().unwrap()))
                    {
                        count += pack.num_objects() as u64;
                    }
                    packs.push(pack);
                }
            }
        }
        let len = ((64 - count.leading_zeros()) as usize).div_ceil(2).max(7);
        Ok(Self { len, dirs, loose: (0..256).map(|_| OnceLock::new()).collect(), packs })
    }

    fn loose(&self, first: u8) -> &[ObjectId] {
        self.loose[first as usize].get_or_init(|| {
            let folder = format!("{first:02x}");
            let files = self.dirs.iter().filter_map(|d| std::fs::read_dir(d.join(&folder)).ok()).flatten().flatten();
            files.filter_map(|f| format!("{folder}{}", f.file_name().to_str()?).parse().ok()).collect()
        })
    }

    fn short(&self, id: ObjectId) -> String {
        let hex = id.to_hex().to_string();
        let mut len = self.len;
        while len < hex.len() && !id.is_null() && !self.unique(id, len) {
            len += 1;
        }
        hex[..len].into()
    }

    /// No other object starts with the first `len` digits of `id`.
    fn unique(&self, id: ObjectId, len: usize) -> bool {
        let Ok(prefix) = gix::hash::Prefix::new(&id, len) else { return true };
        self.loose(id.as_bytes()[0]).iter().all(|o| *o == id || prefix.cmp_oid(o).is_ne())
            && self.packs.iter().all(|p| match p.lookup_prefix(prefix, None) {
                None => true,
                Some(Ok(i)) => p.oid_at_index(i) == id,
                Some(Err(())) => false,
            })
    }
}

struct Pool {
    names: std::sync::Arc<Names>,
    repo: gix::ThreadSafeRepository,
    /// The commits a shallow clone ends at. Git shows them without parents and marks them.
    shallow: HashSet<ObjectId>,
    idle: Mutex<Vec<Reader>>,
    cancel: CancellationToken,
}

impl Pool {
    fn open(path: &Path, cancel: &CancellationToken) -> Res<Self> {
        // Not `ThreadSafeRepository::discover`: see `repo::discover`.
        let (git_dir, worktree) = gix::discover::upwards(path)?.0.into_repository_and_work_tree_directories();
        let repo = gix::open(worktree.unwrap_or(git_dir))?;
        if repo.references()?.prefixed("refs/replace/")?.next().is_some() {
            return Err("replaced objects".into());
        }
        let shallow = repo.shallow_commits()?.map(|c| c.iter().copied().collect()).unwrap_or_default();
        let (names, cancel) = (Names::new(&repo)?.into(), cancel.clone());
        Ok(Self { names, repo: repo.into_sync(), shallow, idle: Mutex::default(), cancel })
    }

    fn with<T>(&self, work: impl FnOnce(&mut Reader) -> Res<T>) -> Res<T> {
        if self.cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let idle = self.idle.lock().unwrap().pop();
        let mut reader = match idle {
            Some(r) => r,
            None => Reader::new(self.repo.to_thread_local(), self.names.clone(), self.cancel.clone()),
        };
        let out = work(&mut reader);
        self.idle.lock().unwrap().push(reader);
        out
    }
}

impl Reader {
    fn new(mut repo: gix::Repository, names: std::sync::Arc<Names>, cancel: CancellationToken) -> Self {
        repo.object_cache_size(4 * 1024 * 1024);
        Self { repo, attrs: None, names, recent: Default::default(), cancel }
    }

    fn go_on(&self) -> Res<()> {
        if self.cancel.is_cancelled() { Err("cancelled".into()) } else { Ok(()) }
    }

    fn short(&self, id: ObjectId) -> String {
        self.names.short(id)
    }

    fn data(&mut self, side: Option<Side>) -> Res<std::sync::Arc<Vec<u8>>> {
        let Some(side) = side else { return Ok(Default::default()) };
        if side.mode == GITLINK {
            return Ok(format!("Subproject commit {}\n", side.id).into_bytes().into());
        }
        if let Some((_, data)) = self.recent.iter().find(|(id, _)| *id == side.id) {
            return Ok(data.clone());
        }
        if self.repo.find_header(side.id)?.size() > MAX_FILE {
            return Err("a very large file".into());
        }
        let data = std::sync::Arc::new(self.repo.find_object(side.id)?.detach().data);
        if self.recent.len() == 2 {
            self.recent.pop_front();
        }
        self.recent.push_back((side.id, data.clone()));
        Ok(data)
    }

    /// The `diff` attribute. An error when it names rules only Git has.
    fn diff_attr(&mut self, path: &BString, side: Option<Side>) -> Res<DiffAttr> {
        if self.attrs.is_none() {
            // Like `git show`: a `.gitattributes` that is only in the index does not count.
            let index = gix::index::State::new(self.repo.object_hash());
            let source = gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping;
            let stack = self.repo.attributes_only(&index, source)?.detach();
            let out = stack.selected_attribute_matches(["diff"]);
            self.attrs = Some((stack, out));
        }
        let (stack, out) = self.attrs.as_mut().unwrap();
        out.reset();
        stack.at_entry(path.as_bstr(), None, &self.repo.objects)?.matching_attributes(out);
        use gix::attrs::StateRef as S;
        let name = match out.iter_selected().next().map(|m| m.assignment.state) {
            Some(S::Set) if side.is_some_and(regular) => return Ok(DiffAttr::Text),
            Some(S::Unset) if side.is_some_and(regular) => return Ok(DiffAttr::Binary),
            Some(S::Value(name)) => name.as_bstr().to_str_lossy().into_owned(),
            _ => "default".into(),
        };
        // Attributes are for files: a link or a submodule keeps its text.
        let name = if side.is_some_and(regular) { name } else { "default".into() };
        let config = self.repo.config_snapshot();
        let set = |key: &str| config.string(&format!("diff.{name}.{key}")).is_some();
        if BUILT_IN.contains(&name.as_str()) || ["binary", "funcname", "xfuncname"].into_iter().any(set) {
            return Err(format!("the diff driver {name}").into());
        }
        Ok(if name == "java" { DiffAttr::Java } else { DiffAttr::Auto })
    }

    fn binary(&mut self, path: &BString, side: Option<Side>, data: &[u8]) -> Res<bool> {
        Ok(match self.diff_attr(path, side)? {
            DiffAttr::Text => false,
            DiffAttr::Binary => true,
            DiffAttr::Auto | DiffAttr::Java => data[..data.len().min(8000)].contains(&0),
        })
    }

    /// The files that differ between two commits (`None`: nothing), sorted by path, renames paired.
    fn changes(&mut self, old: Option<ObjectId>, new: ObjectId) -> Res<Vec<Change>> {
        use gix::diff::tree::recorder::Change as C;
        use gix::objs::TreeRefIter;
        let data = |id| -> Res<Vec<u8>> { Ok(self.repo.find_commit(id)?.tree()?.detach().data) };
        let (before, after) = (old.map(data).transpose()?.unwrap_or_default(), data(new)?);
        let kind = self.repo.object_hash();
        let mut found = gix::diff::tree::Recorder::default();
        // Not `diff_tree_to_tree`: it reads the whole index for attributes a tree diff has no use for.
        gix::diff::tree(
            TreeRefIter::from_bytes(&before, kind),
            TreeRefIter::from_bytes(&after, kind),
            gix::diff::tree::State::default(),
            &self.repo.objects,
            &mut found,
        )?;
        let side = |mode: gix::objs::tree::EntryMode, id| Some(Side { mode: mode.value() as u32, id });
        let mut out = Vec::new();
        for change in found.records {
            let (path, old, new) = match change {
                C::Addition { path, entry_mode, oid, .. } if !entry_mode.is_tree() => {
                    (path, None, side(entry_mode, oid))
                }
                C::Deletion { path, entry_mode, oid, .. } if !entry_mode.is_tree() => {
                    (path, side(entry_mode, oid), None)
                }
                C::Modification { path, previous_entry_mode, previous_oid, entry_mode, oid }
                    if !entry_mode.is_tree() =>
                {
                    (path, side(previous_entry_mode, previous_oid), side(entry_mode, oid))
                }
                _ => continue,
            };
            out.push(Change { path, old_path: None, old, new, score: 0 });
        }
        self.pair_renames(&mut out)?;
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    /// The files of a merge that differ from every parent, with their side in each.
    fn merge_files(&mut self, id: ObjectId, parents: &[ObjectId]) -> Res<MergeFiles> {
        let tree = |c: &ObjectId| -> Res<Option<ObjectId>> { Ok(Some(self.repo.find_commit(*c)?.tree_id()?.detach())) };
        let mut trees = vec![tree(&id)?];
        for p in parents {
            trees.push(tree(p)?);
        }
        let mut files = MergeFiles::new();
        self.walk_merge(&trees, &mut BString::default(), &mut files)?;
        // Pairing renames changes the sides of added files and drops deleted ones.
        if files.values().any(|(new, old)| new.is_none() || old.iter().any(Option::is_none)) {
            for (p, parent) in parents.iter().enumerate() {
                let mut changes: HashMap<BString, Change> =
                    self.changes(Some(*parent), id)?.into_iter().map(|c| (c.path.clone(), c)).collect();
                files.retain(|path, (_, old)| changes.remove(path).map(|c| old[p] = c.old).is_some());
            }
        }
        Ok(files)
    }

    /// Goes down the folders that differ from every parent; `trees` is the result's, then each parent's.
    fn walk_merge(&self, trees: &[Option<ObjectId>], path: &mut BString, files: &mut MergeFiles) -> Res<()> {
        let mut entries: BTreeMap<BString, Vec<Option<Side>>> = BTreeMap::new();
        for (i, tree) in trees.iter().enumerate() {
            let Some(tree) = tree else { continue };
            for e in self.repo.find_tree(*tree)?.iter() {
                let e = e?;
                let side = Side { mode: e.mode().value() as u32, id: e.object_id() };
                entries.entry(e.filename().to_owned()).or_insert_with(|| vec![None; trees.len()])[i] = Some(side);
            }
        }
        for (name, sides) in entries {
            if sides[1..].contains(&sides[0]) {
                continue;
            }
            let len = path.len();
            path.extend_from_slice(&name);
            let is_tree = |s: &Side| s.mode == 0o040000;
            let file = |s: &Option<Side>| s.filter(|s| !is_tree(s));
            let (new, old) = (file(&sides[0]), sides[1..].iter().map(file).collect::<Vec<_>>());
            if !old.contains(&new) {
                files.insert(path.clone(), (new, old));
            }
            let below: Vec<Option<ObjectId>> = sides.iter().map(|s| s.filter(is_tree).map(|s| s.id)).collect();
            if !below[1..].contains(&below[0]) {
                path.push(b'/');
                self.walk_merge(&below, path, files)?;
            }
            path.truncate(len);
        }
        Ok(())
    }

    /// Pairs added files with deleted ones the way Git does: identical content, then a unique file
    /// name, then the most alike.
    fn pair_renames(&mut self, all: &mut Vec<Change>) -> Res<()> {
        all.sort_by(|a, b| a.path.cmp(&b.path));
        let src: Vec<usize> = (0..all.len()).filter(|&i| all[i].new.is_none()).collect();
        let dst: Vec<usize> = (0..all.len()).filter(|&i| all[i].old.is_none()).collect();
        if src.is_empty() || dst.is_empty() {
            return Ok(());
        }
        let mut from: Vec<Option<(usize, u64)>> = vec![None; dst.len()];
        let mut used = vec![false; src.len()];
        let mut by_id: HashMap<ObjectId, Vec<usize>> = HashMap::new();
        for (s, &i) in src.iter().enumerate() {
            by_id.entry(all[i].old.unwrap().id).or_default().push(s);
        }
        for (d, &i) in dst.iter().enumerate() {
            let new = all[i].new.unwrap();
            let Some(same) = by_id.get(&new.id) else { continue };
            // Git stops looking somewhere past the hundredth.
            if same.len() > 100 {
                return Err("very many equal files".into());
            }
            let fits = |s: &&usize| {
                let old = all[src[**s]].old.unwrap();
                !used[**s] && ((regular(old) && regular(new)) || old.mode == new.mode)
            };
            let best = same.iter().filter(fits).find(|s| name(&all[src[**s]].path) == name(&all[i].path));
            if let Some(&s) = best.or_else(|| same.iter().find(|s| fits(s))) {
                used[s] = true;
                from[d] = Some((s, MAX_SCORE));
            }
        }
        let cancel = self.cancel.clone();
        // By place in `all`.
        let mut sizes: HashMap<usize, u64> = HashMap::new();
        let mut prints: HashMap<usize, Vec<(u32, u32)>> = HashMap::new();
        let mut score = |s: usize, d: usize| -> Res<u64> {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            let files = [(s, all[s].old.unwrap()), (d, all[d].new.unwrap())];
            if files.iter().any(|(_, side)| !regular(*side)) {
                return Ok(0);
            }
            for (i, side) in files {
                if let std::collections::hash_map::Entry::Vacant(e) = sizes.entry(i) {
                    e.insert(self.repo.find_header(side.id)?.size());
                }
            }
            let (a, b) = (sizes[&s], sizes[&d]);
            let (max, min) = (a.max(b), a.min(b));
            if max * (MAX_SCORE - MIN_SCORE) < (max - min) * MAX_SCORE || b == 0 {
                return Ok(0);
            }
            if max > MAX_FILE {
                return Err("a very large file".into());
            }
            for (i, side) in files {
                if let std::collections::hash_map::Entry::Vacant(e) = prints.entry(i) {
                    let data = self.repo.find_object(side.id)?.detach().data;
                    // Git skips the CR of a text file's line ends.
                    let text = data.contains_str("\r\n") && !self.binary(&all[i].path, Some(side), &data)?;
                    e.insert(fingerprint(&data, text));
                }
            }
            Ok(common(&prints[&s], &prints[&d]) * MAX_SCORE / max)
        };
        let mut by_name: HashMap<&[u8], [Vec<usize>; 2]> = HashMap::new();
        for (s, &i) in src.iter().enumerate().filter(|(s, _)| !used[*s]) {
            by_name.entry(name(&all[i].path)).or_default()[0].push(s);
        }
        for (d, &i) in dst.iter().enumerate().filter(|(d, _)| from[*d].is_none()) {
            by_name.entry(name(&all[i].path)).or_default()[1].push(d);
        }
        for [s, d] in by_name.values() {
            if let ([s], [d]) = (s.as_slice(), d.as_slice()) {
                let n = score(src[*s], dst[*d])?;
                if n >= MIN_BASENAME_SCORE {
                    used[*s] = true;
                    from[*d] = Some((*s, n));
                }
            }
        }
        let left_src: Vec<usize> = (0..src.len()).filter(|&s| !used[s]).collect();
        let left_dst: Vec<usize> = (0..dst.len()).filter(|&d| from[d].is_none()).collect();
        if !left_src.is_empty() && left_src.len() * left_dst.len() <= RENAME_LIMIT * RENAME_LIMIT {
            // (score, same name, source, destination); Git keeps four candidates per destination.
            let mut ranked: Vec<(u64, bool, usize, usize)> = Vec::new();
            for &d in &left_dst {
                let mut best: Vec<(u64, bool, usize, usize)> = Vec::new();
                for &s in &left_src {
                    let same_name = name(&all[src[s]].path) == name(&all[dst[d]].path);
                    let found = (score(src[s], dst[d])?, same_name, s, d);
                    if best.len() < 4 {
                        best.push(found);
                        continue;
                    }
                    let mut worst = 0;
                    for i in 1..4 {
                        if (best[i].0, best[i].1) < (best[worst].0, best[worst].1) {
                            worst = i;
                        }
                    }
                    if (found.0, found.1) > (best[worst].0, best[worst].1) {
                        best[worst] = found;
                    }
                }
                ranked.extend(best);
            }
            ranked.sort_by_key(|a| std::cmp::Reverse((a.0, a.1)));
            for (n, _, s, d) in ranked {
                if n >= MIN_SCORE && !used[s] && from[d].is_none() {
                    used[s] = true;
                    from[d] = Some((s, n));
                }
            }
        }
        let mut gone = vec![false; all.len()];
        for (d, pair) in from.iter().enumerate() {
            if let Some((s, n)) = *pair {
                let source = all[src[s]].clone();
                gone[src[s]] = true;
                let change = &mut all[dst[d]];
                (change.old, change.old_path, change.score) = (source.old, Some(source.path), n);
            }
        }
        let mut gone = gone.into_iter();
        all.retain(|_| !gone.next().unwrap());
        Ok(())
    }

    /// One file as `git diff` prints it.
    fn file(&mut self, c: &Change, out: &mut Vec<u8>) -> Res<()> {
        self.go_on()?;
        if let (Some(old), Some(new)) = (c.old, c.new)
            && old.mode & 0o170000 != new.mode & 0o170000
        {
            // Another kind of file is a deletion and an addition.
            self.file(&Change { new: None, ..c.clone() }, out)?;
            return self.file(&Change { old: None, ..c.clone() }, out);
        }
        let old_path = c.old_path.as_ref().unwrap_or(&c.path);
        let (a, b) = (quoted("a/", old_path), quoted("b/", &c.path));
        put(out, &[b"diff --git ", &a, b" ", &b, b"\n"]);
        match (c.old, c.new) {
            (None, Some(new)) => put(out, &[format!("new file mode {:06o}\n", new.mode).as_bytes()]),
            (Some(old), None) => put(out, &[format!("deleted file mode {:06o}\n", old.mode).as_bytes()]),
            (Some(old), Some(new)) if old.mode != new.mode => {
                put(out, &[format!("old mode {:06o}\nnew mode {:06o}\n", old.mode, new.mode).as_bytes()])
            }
            _ => {}
        }
        if c.old_path.is_some() {
            let percent = c.score * 100 / MAX_SCORE;
            put(out, &[format!("similarity index {percent}%\nrename from ").as_bytes()]);
            put(out, &[&quoted("", old_path), b"\nrename to ", &quoted("", &c.path), b"\n"]);
        }
        let null = ObjectId::null(self.repo.object_hash());
        let (old_id, new_id) = (c.old.map_or(null, |s| s.id), c.new.map_or(null, |s| s.id));
        if old_id == new_id {
            return Ok(());
        }
        put(out, &[format!("index {}..{}", self.short(old_id), self.short(new_id)).as_bytes()]);
        match (c.old, c.new) {
            (Some(old), Some(new)) if old.mode == new.mode => put(out, &[format!(" {:06o}\n", new.mode).as_bytes()]),
            _ => out.push(b'\n'),
        }
        let (before, after) = (self.data(c.old)?, self.data(c.new)?);
        let a = if c.old.is_none() { b"/dev/null".to_vec() } else { a };
        let b = if c.new.is_none() { b"/dev/null".to_vec() } else { b };
        // Added or deleted, and empty.
        if before == after {
            return Ok(());
        }
        if self.binary(old_path, c.old, &before)? || self.binary(&c.path, c.new, &after)? {
            put(out, &[b"Binary files ", &a, b" and ", &b, b" differ\n"]);
            return Ok(());
        }
        let tab = |present: bool, p: &BString| -> &[u8] { if present && p.contains(&b' ') { b"\t" } else { b"" } };
        let at = out.len();
        put(out, &[b"--- ", &a, tab(c.old.is_some(), old_path), b"\n+++ ", &b, tab(c.new.is_some(), &c.path), b"\n"]);
        let java = [self.diff_attr(old_path, c.old)?, self.diff_attr(&c.path, c.new)?].contains(&DiffAttr::Java);
        if !unified(&before, &after, java, out)? {
            out.truncate(at);
        }
        Ok(())
    }

    /// One file of a merge that differs from every parent, as `git show --cc` prints it.
    fn merged_file(&mut self, path: &BString, new: Option<Side>, old: &[Option<Side>], out: &mut Vec<u8>) -> Res<()> {
        self.go_on()?;
        let null = ObjectId::null(self.repo.object_hash());
        let result = self.data(new)?;
        let parents = old.iter().map(|o| self.data(*o)).collect::<Res<Vec<_>>>()?;
        let mode = |s: Option<Side>| s.map_or(0, |s| s.mode);
        let modes_differ = old.iter().any(|o| mode(*o) != mode(new));
        let added = modes_differ && new.is_some() && old.iter().all(Option::is_none);
        let mut head = Vec::new();
        put(&mut head, &[b"diff --cc ", &quoted("", path), b"\nindex "]);
        let ids: Vec<String> = old.iter().map(|o| self.short(o.map_or(null, |s| s.id))).collect();
        put(&mut head, &[format!("{}..{}\n", ids.join(","), self.short(new.map_or(null, |s| s.id))).as_bytes()]);
        if added {
            put(&mut head, &[format!("new file mode {:06o}\n", mode(new)).as_bytes()]);
        } else if modes_differ {
            let modes: Vec<String> = old.iter().map(|o| format!("{:06o}", mode(*o))).collect();
            let deleted = if new.is_none() { "deleted file " } else { "" };
            put(&mut head, &[format!("{deleted}mode {}", modes.join(",")).as_bytes()]);
            if new.is_some() {
                put(&mut head, &[format!("..{:06o}", mode(new)).as_bytes()]);
            }
            head.push(b'\n');
        }
        // Unlike above, Git asks for the path's attribute whatever kind of file it is.
        let file = Some(Side { mode: 0o100644, id: null });
        let mut binary = self.binary(path, file, &result)?;
        for p in &parents {
            binary = binary || self.binary(path, file, p)?;
        }
        if binary {
            put(out, &[&head, b"Binary files differ\n"]);
            return Ok(());
        }
        let mut body = Vec::new();
        combined(&result, &parents, &mut body)?;
        if !body.is_empty() || modes_differ {
            let a = if added { b"/dev/null".to_vec() } else { quoted("a/", path) };
            let b = if new.is_none() { b"/dev/null".to_vec() } else { quoted("b/", path) };
            put(out, &[&head, b"--- ", &a, b"\n+++ ", &b, b"\n", &body]);
        }
        Ok(())
    }

    fn header(&self, id: ObjectId, labels: &HashMap<ObjectId, String>) -> Res<(Vec<u8>, Vec<ObjectId>)> {
        let commit = self.repo.find_commit(id)?;
        let parents: Vec<ObjectId> = commit.parent_ids().map(|p| p.detach()).collect();
        let decoded = commit.decode()?;
        // Git converts with iconv, whose tables and errors only these two share with us.
        let latin1 = match decoded.encoding.map(|e| e.to_str_lossy().to_ascii_lowercase()).as_deref() {
            None | Some("utf-8" | "utf8") => false,
            Some("iso-8859-1") => true,
            Some(other) => return Err(format!("the encoding {other}").into()),
        };
        // gix knows an encoding only right after the committer.
        if decoded.extra_headers.iter().any(|(key, _)| *key == "encoding") {
            return Err("an encoding after other headers".into());
        }
        let text = |b: &gix::bstr::BStr| {
            if latin1 { b.iter().map(|&b| char::from(b)).collect() } else { b.to_str_lossy().into_owned() }
        };
        let author = commit.author()?;
        // Git keeps the spaces of an odd name or address, which gix leaves out.
        let (name, rest) = decoded.author.split_once_str("<").ok_or("no author")?;
        let email = rest.split_once_str(">").ok_or("no author")?.0;
        let mut out = format!("commit {id}{}\nParents:", labels.get(&id).map_or("", |l| l)).into_bytes();
        for p in &parents {
            put(&mut out, &[b" ", self.short(*p).as_bytes()]);
        }
        let time = author.time()?;
        if time.seconds < 0 {
            return Err("a date before 1970".into());
        }
        let date = time.format(gix::date::time::format::DEFAULT)?;
        put(
            &mut out,
            &[format!("\nAuthor: {} <{}>\nDate:   {date}\n\n", text(trim_end(name).as_bstr()), text(email.as_bstr()))
                .as_bytes()],
        );
        let message = text(commit.message_raw_sloppy());
        for line in message.split('\0').next().unwrap_or("").split_inclusive('\n') {
            put(&mut out, &[b"    ", line.as_bytes()]);
        }
        Ok((out, parents))
    }

    /// `%d` of those of `ids` a ref points at.
    fn labels(&self, ids: &[ObjectId]) -> Res<HashMap<ObjectId, String>> {
        let ids: HashSet<ObjectId> = ids.iter().copied().collect();
        let head = self.repo.head()?;
        let branch = head.referent_name().map(|n| n.as_bstr().to_owned());
        let mut names: HashMap<ObjectId, Vec<String>> = HashMap::new();
        for r in self.repo.references()?.all()? {
            let Ok(mut r) = r else { continue };
            let full = r.name().as_bstr().to_owned();
            let tag = full.starts_with(b"refs/tags/");
            // Only a tag can name another object than the commit; reading that object is the slow part.
            let id = match r.target().try_id() {
                Some(id) if !tag => id.to_owned(),
                _ => match r.peel_to_id() {
                    Ok(id) => id.detach(),
                    Err(_) => continue,
                },
            };
            if !ids.contains(&id) {
                continue;
            }
            let label = if let Some(n) = full.strip_prefix(b"refs/heads/").or(full.strip_prefix(b"refs/remotes/")) {
                n.to_str_lossy().into_owned()
            } else if let Some(n) = full.strip_prefix(b"refs/tags/") {
                format!("tag: {}", n.to_str_lossy())
            } else if full == "refs/stash" {
                full.to_string()
            } else {
                continue;
            };
            let label = if Some(&full) == branch.as_ref() { format!("HEAD -> {label}") } else { label };
            names.entry(id).or_default().push(label);
        }
        if let Ok(id) = self.repo.head_id()
            && branch.is_none()
        {
            names.entry(id.detach()).or_default().push("HEAD".into());
        }
        Ok(names
            .into_iter()
            .map(|(id, mut names)| {
                names.reverse();
                // HEAD comes first, the rest in reverse ref order.
                names.sort_by_key(|n| !(n == "HEAD" || n.starts_with("HEAD -> ")));
                (id, format!(" ({})", names.join(", ")))
            })
            .collect())
    }
}

fn put(out: &mut Vec<u8>, parts: &[&[u8]]) {
    parts.iter().for_each(|p| out.extend_from_slice(p));
}

fn name(path: &BString) -> &[u8] {
    path.rsplit(|b| *b == b'/').next().unwrap_or(path)
}

/// Bytes per chunk (a line, at most 64 bytes) of a file, by chunk hash, sorted.
fn fingerprint(data: &[u8], text: bool) -> Vec<(u32, u32)> {
    let mut chunks: Vec<(u32, u32)> = Vec::with_capacity(data.len() / 32);
    let (mut a, mut b, mut n) = (0u32, 0u32, 0u32);
    let mut close = |a: &mut u32, b: &mut u32, n: &mut u32| {
        chunks.push((a.wrapping_add(b.wrapping_mul(0x61)) % 107_927, *n));
        (*a, *b, *n) = (0, 0, 0);
    };
    for (i, &c) in data.iter().enumerate() {
        if text && c == b'\r' && data.get(i + 1) == Some(&b'\n') {
            continue;
        }
        let old = a;
        a = (a << 7) ^ (b >> 25);
        b = (b << 7) ^ (old >> 25);
        a = a.wrapping_add(c as u32);
        n += 1;
        if n >= 64 || c == b'\n' {
            close(&mut a, &mut b, &mut n);
        }
    }
    if n > 0 {
        close(&mut a, &mut b, &mut n);
    }
    chunks.sort_unstable();
    chunks.dedup_by(|next, kept| {
        next.0 == kept.0 && {
            kept.1 += next.1;
            true
        }
    });
    chunks
}

fn common(a: &[(u32, u32)], b: &[(u32, u32)]) -> u64 {
    let (mut i, mut j, mut sum) = (0, 0, 0u64);
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                sum += a[i].1.min(b[j].1) as u64;
                (i, j) = (i + 1, j + 1);
            }
        }
    }
    sum
}

/// A path as Git prints it with `core.quotePath=false`.
fn quoted(prefix: &str, path: &[u8]) -> Vec<u8> {
    let mut out = prefix.as_bytes().to_vec();
    if !path.iter().any(|&b| b < 0x20 || b == 0x7f || b == b'"' || b == b'\\') {
        out.extend_from_slice(path);
        return out;
    }
    out.insert(0, b'"');
    for &b in path {
        let named = [
            (7, b'a'),
            (8, b'b'),
            (9, b't'),
            (10, b'n'),
            (11, b'v'),
            (12, b'f'),
            (13, b'r'),
            (b'"', b'"'),
            (b'\\', b'\\'),
        ];
        match named.iter().find(|(c, _)| *c == b) {
            Some((_, letter)) => out.extend([b'\\', *letter]),
            None if b < 0x20 || b == 0x7f => out.extend(format!("\\{b:03o}").bytes()),
            None => out.push(b),
        }
    }
    out.push(b'"');
    out
}

fn lines(data: &[u8]) -> Vec<&[u8]> {
    data.lines_with_terminator().collect()
}

fn compute(old: &[&[u8]], new: &[&[u8]]) -> Res<Vec<(Range<usize>, Range<usize>)>> {
    if old.is_empty() || new.is_empty() {
        return Ok(if old.len() == new.len() { vec![] } else { vec![(0..old.len(), 0..new.len())] });
    }
    let mut input: InternedInput<&[u8]> = InternedInput::default();
    input.reserve(old.len() as u32, new.len() as u32);
    input.update_before(old.iter().copied());
    input.update_after(new.iter().copied());
    let mut diff = Diff::compute(Algorithm::Myers, &input);
    // Past both limits Git may cut the search short, which gix 0.90 does at other places: it adds the distance
    // from the diagonal to a candidate's score where Git subtracts it.
    if old.len() + new.len() >= MAX_LINES && searched(&input, &diff) {
        return Err("a very long file with very many changes".into());
    }
    diff.postprocess_lines(&input);
    let wide = |r: Range<u32>| r.start as usize..r.end as usize;
    Ok(diff.hunks().map(|h| (wide(h.before), wide(h.after))).collect())
}

/// How much of the end of both texts Git leaves out before it compares a merge: whole equal kilobytes, up to a
/// line break. It decides where a hunk that could move ends up.
fn common_tail(a: &[u8], b: &[u8]) -> usize {
    let same = a.rchunks_exact(1024).zip(b.rchunks_exact(1024)).take_while(|(a, b)| a == b).count() * 1024;
    let tail = &a[a.len() - same..];
    tail.len() - tail.find_byte(b'\n').map_or(tail.len(), |at| at + 1)
}

/// Without the spaces Git takes for such: not a form feed, nor one beyond ASCII.
fn trim_end(text: &[u8]) -> &[u8] {
    text.trim_end_with(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
}

/// Whether the search was long enough for shortcuts. It goes through the lines between the first and the last
/// change that both sides have.
fn searched(input: &InternedInput<&[u8]>, diff: &Diff) -> bool {
    let (old, new) = (&input.before, &input.after);
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let mut has = vec![[false; 2]; input.interner.num_tokens() as usize];
    old.iter().for_each(|t| has[t.0 as usize][0] = true);
    new.iter().for_each(|t| has[t.0 as usize][1] = true);
    let [old_has, new_has] =
        [old, new].map(|side| side.iter().map(|t| has[t.0 as usize] == [true; 2]).collect::<Vec<bool>>());
    let old_lines: Vec<usize> = (start..old.len() - end).filter(|i| old_has[*i]).collect();
    let new_lines: Vec<usize> = (start..new.len() - end).filter(|i| new_has[*i]).collect();
    let edits = old_lines.iter().filter(|i| diff.is_removed(**i as u32)).count()
        + new_lines.iter().filter(|i| diff.is_added(**i as u32)).count();
    old_lines.len() + new_lines.len() >= MAX_LINES && edits > MAX_EDITS
}

fn is_heading(line: &[u8]) -> bool {
    line.first().is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'$'))
}

/// Git's `java` driver: a line that declares a type or a method, without its indent.
fn java_heading(line: &[u8]) -> Res<Option<&[u8]>> {
    static RULES: OnceLock<[regex_lite::Regex; 3]> = OnceLock::new();
    let [not, class, method] = RULES.get_or_init(|| {
        [
            r"^[ \t]*(catch|do|for|if|instanceof|new|return|switch|throw|while)",
            r"^[ \t]*(([a-z-]+[ \t]+)*(class|enum|interface|record)[ \t]+.*)$",
            r"^[ \t]*(([A-Za-z_<>&\]\[][?&<>.,A-Za-z_0-9\]\[]*[ \t]+)+[A-Za-z_][A-Za-z_0-9]*[ \t]*\([^;]*)$",
        ]
        .map(|rule| regex_lite::Regex::new(rule).expect("a valid rule"))
    });
    let line = line.strip_suffix(b"\n").map_or(line, |l| l.strip_suffix(b"\r").unwrap_or(l));
    // What a rule makes of other bytes depends on the system Git was built for.
    let text = std::str::from_utf8(line)?;
    let found = !not.is_match(text) && (class.is_match(text) || method.is_match(text));
    Ok(found.then(|| line.trim_start_with(|c| c == ' ' || c == '\t')))
}

/// The start of a heading line, up to the first byte that is not UTF-8.
fn heading(line: &[u8]) -> &[u8] {
    let line = trim_end(&line[..line.len().min(80)]);
    std::str::from_utf8(line).map_or_else(|e| &line[..e.valid_up_to()], str::as_bytes)
}

/// Hunks with three lines of context; `false` when the texts are the same.
fn unified(old: &[u8], new: &[u8], java: bool, out: &mut Vec<u8>) -> Res<bool> {
    let (old, new) = (lines(old), lines(new));
    let hunks = compute(&old, &new)?;
    let line = |out: &mut Vec<u8>, sign: u8, text: &[u8]| {
        out.push(sign);
        out.extend_from_slice(text);
        if !text.ends_with(b"\n") {
            out.extend_from_slice(b"\n\\ No newline at end of file\n");
        }
    };
    let span = |start: usize, len: usize| {
        let start = if len == 0 { start } else { start + 1 };
        if len == 1 { start.to_string() } else { format!("{start},{len}") }
    };
    let (mut i, mut searched, mut title) = (0, 0, &b""[..]);
    while i < hunks.len() {
        let mut end = i + 1;
        while end < hunks.len() && hunks[end].0.start - hunks[end - 1].0.end <= 2 * CONTEXT {
            end += 1;
        }
        let lead = hunks[i].0.start.min(CONTEXT);
        let (from, from_new) = (hunks[i].0.start - lead, hunks[i].1.start - lead);
        let last = &hunks[end - 1];
        let tail = (old.len() - last.0.end).min(CONTEXT);
        let (to, to_new) = (last.0.end + tail, last.1.end + tail);
        for l in old[searched.min(from)..from].iter().rev() {
            if let Some(found) = if java { java_heading(l)? } else { Some(*l).filter(|l| is_heading(l)) } {
                title = heading(found);
                break;
            }
        }
        searched = from;
        let spans = (span(from, to - from), span(from_new, to_new - from_new));
        put(out, &[format!("@@ -{} +{} @@", spans.0, spans.1).as_bytes()]);
        if !title.is_empty() {
            put(out, &[b" ", title]);
        }
        out.push(b'\n');
        let mut at = from;
        for (o, n) in &hunks[i..end] {
            old[at..o.start].iter().for_each(|l| line(out, b' ', l));
            old[o.clone()].iter().for_each(|l| line(out, b'-', l));
            new[n.clone()].iter().for_each(|l| line(out, b'+', l));
            at = o.end;
        }
        old[at..to].iter().for_each(|l| line(out, b' ', l));
        i = end;
    }
    Ok(!hunks.is_empty())
}

/// A line parents had and the merge result does not, with the parents (bits) that had it.
struct Lost<'a> {
    text: &'a [u8],
    parents: u64,
}

/// Adds what one more parent lost at a place to what the parents before it lost there, sharing equal lines.
fn merge_lost<'a>(into: &mut Vec<Lost<'a>>, lost: &[&'a [u8]], parent: u64) {
    // A missing newline at the end makes no difference here.
    let lost: Vec<&[u8]> = lost.iter().map(|l| l.strip_suffix(b"\n").unwrap_or(l)).collect();
    let (n, m) = (into.len(), lost.len());
    let mut len = vec![vec![0u32; m + 1]; n + 1];
    for i in 1..=n {
        for j in 1..=m {
            len[i][j] =
                if into[i - 1].text == lost[j - 1] { len[i - 1][j - 1] + 1 } else { len[i][j - 1].max(len[i - 1][j]) };
        }
    }
    let (mut i, mut j) = (n, m);
    let mut old: Vec<Option<Lost>> = std::mem::take(into).into_iter().map(Some).collect();
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && old[i - 1].as_ref().unwrap().text == lost[j - 1] {
            let mut both = old[i - 1].take().unwrap();
            both.parents |= parent;
            into.push(both);
            (i, j) = (i - 1, j - 1);
        } else if j > 0 && (i == 0 || len[i][j - 1] >= len[i - 1][j]) {
            into.push(Lost { text: lost[j - 1], parents: parent });
            j -= 1;
        } else {
            into.push(old[i - 1].take().unwrap());
            i -= 1;
        }
    }
    into.reverse();
}

/// The hunks of a merge result against all its parents. A hunk where the result took one parent's side
/// and the other parents agree with each other is left out.
fn combined(result: &[u8], parents: &[std::sync::Arc<Vec<u8>>], out: &mut Vec<u8>) -> Res<()> {
    if parents.len() > 63 {
        return Err("a merge of more than 63 parents".into());
    }
    let texts = || std::iter::once(result).chain(parents.iter().map(|p| p.as_slice()));
    // Git ends a lost line at a NUL, and every line of a merge takes room here.
    if texts().any(|t| t.contains(&0)) || texts().map(|t| t.find_iter(b"\n").count()).sum::<usize>() > MAX_MERGE {
        return Err("a merge of files Git reads its own way".into());
    }
    let new = lines(result);
    let count = new.len();
    let all: u64 = (1 << parents.len()) - 1;
    // Per result line (and the end): the parents without it, and what was lost before it.
    let mut added = vec![0u64; count + 1];
    let mut lost: Vec<Vec<Lost>> = (0..=count).map(|_| Vec::new()).collect();
    let mut numbers: Vec<Vec<usize>> = Vec::new();
    for (p, parent) in parents.iter().enumerate() {
        let old = lines(parent);
        let tail = lines(&result[result.len() - common_tail(result, parent)..]).len();
        let hunks = compute(&old[..old.len() - tail], &new[..count - tail])?;
        let mut number = Vec::with_capacity(count + 2);
        let (mut at, mut next) = (0, hunks.iter().peekable());
        for line in 0..=count {
            number.push(at);
            if let Some((o, n)) = next.next_if(|(_, n)| n.start == line) {
                if lost[line].len() * o.len() > MAX_LOST {
                    return Err("a very large merge".into());
                }
                merge_lost(&mut lost[line], &old[o.clone()], 1 << p);
                added[n.clone()].iter_mut().for_each(|a| *a |= 1 << p);
                at = o.end;
            }
            if added[line] & (1 << p) == 0 {
                at += 1;
            }
        }
        number.push(old.len());
        numbers.push(number);
    }
    let mut shown: Vec<bool> = (0..=count).map(|i| added[i] != 0 || !lost[i].is_empty()).collect();
    let mut hide_lost = vec![false; count + 1];
    // The last line of a hunk that only lost lines counts as its trailing context.
    let tail = |added: &[u64], from: usize, end: usize| if from < end && added[end - 1] == 0 { end - 1 } else { end };
    let mut i = 0;
    while i <= count {
        if !shown[i] {
            i += 1;
            continue;
        }
        let begin = i;
        let mut j = begin + 1;
        while j <= count {
            if !shown[j] {
                let look = (tail(&added, begin, j) + CONTEXT).min(count + 1);
                match (j..look).rev().find(|&k| shown[k]) {
                    Some(k) => j = k,
                    None => break,
                }
            }
            j += 1;
        }
        let mut masks = (begin..j)
            .flat_map(|k| Some(added[k]).filter(|a| *a != 0).into_iter().chain(lost[k].iter().map(|l| l.parents)));
        let first = masks.next().unwrap_or(all);
        if first != all && masks.all(|m| m == first) {
            shown[begin..j].fill(false);
        }
        i = j;
    }
    // Context around what is left.
    let Some(mut i) = shown.iter().position(|s| *s) else { return Ok(()) };
    let next =
        |shown: &[bool], from: usize, want: bool| (from..=count).find(|&k| shown[k] == want).unwrap_or(count + 1);
    loop {
        for k in i.saturating_sub(CONTEXT)..i {
            if !shown[k] {
                hide_lost[k] = true;
                shown[k] = true;
            }
        }
        let from = i;
        let mut j;
        loop {
            j = next(&shown, i, false);
            if j > count {
                break;
            }
            let k = next(&shown, j, true);
            j = tail(&added, from, j);
            if k < j + CONTEXT {
                for l in j..k {
                    hide_lost[l] |= !shown[l];
                    shown[l] = true;
                }
                i = k;
                continue;
            }
            i = k;
            for l in j..(j + CONTEXT).min(count + 1) {
                hide_lost[l] |= !shown[l];
                shown[l] = true;
            }
            break;
        }
        if j > count || i > count {
            break;
        }
    }
    let marks = "@".repeat(parents.len() + 1);
    let mut at = 0;
    while let Some(from) = (at..=count).find(|&k| shown[k]) {
        let to = next(&shown, from, false);
        put(out, &[marks.as_bytes()]);
        for number in &numbers {
            put(out, &[format!(" -{},{}", number[from] + 1, number[to] - number[from]).as_bytes()]);
        }
        put(out, &[format!(" +{},{} {marks}", from + 1, to.min(count) - from).as_bytes()]);
        // Git looks no further back than the hunk before, and leaves out the last character.
        if let Some(title) = new[at..from.min(count)].iter().rfind(|l| is_heading(l)) {
            let title = &title[..title.len().min(40)];
            let title = &title[..trim_end(title).len().saturating_sub(1)];
            put(out, &[if title.is_empty() { b"" } else { b" " }, title]);
        }
        out.push(b'\n');
        for k in from..to {
            if !hide_lost[k] {
                for l in &lost[k] {
                    out.extend((0..parents.len()).map(|p| if l.parents >> p & 1 == 1 { b'-' } else { b' ' }));
                    put(out, &[l.text, b"\n"]);
                }
            }
            if k < count {
                out.extend((0..parents.len()).map(|p| if added[k] >> p & 1 == 1 { b'+' } else { b' ' }));
                put(out, &[new[k].strip_suffix(b"\n").unwrap_or(new[k]), b"\n"]);
            }
        }
        at = to;
    }
    Ok(())
}

fn diff_text(pool: &Pool, changes: &[Change]) -> Res<String> {
    let parts: Vec<String> = changes
        .par_iter()
        .map(|c| {
            let mut out = Vec::new();
            pool.with(|r| r.file(c, &mut out))?;
            Ok(into_text(out))
        })
        .collect::<Res<_>>()?;
    Ok(parts.concat())
}

fn into_text(out: Vec<u8>) -> String {
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

enum Job {
    File(Change),
    Merged(BString, Option<Side>, Vec<Option<Side>>),
}

impl Job {
    fn path(&self) -> &BString {
        match self {
            Job::File(c) => &c.path,
            Job::Merged(path, ..) => path,
        }
    }
}

/// A commit's header and the files to print below it.
fn commit(r: &mut Reader, id: ObjectId, labels: &HashMap<ObjectId, String>) -> Res<(Vec<u8>, bool, Vec<Job>)> {
    let (head, parents) = r.header(id, labels)?;
    if parents.len() < 2 {
        let files = r.changes(parents.first().copied(), id)?;
        return Ok((head, false, files.into_iter().map(Job::File).collect()));
    }
    let files = r.merge_files(id, &parents)?;
    Ok((head, true, files.into_iter().map(|(path, (new, old))| Job::Merged(path, new, old)).collect()))
}

fn commits(pool: &Pool, ids: &[ObjectId]) -> Res<String> {
    if ids.iter().any(|id| pool.shallow.contains(id)) {
        return Err("the edge of a shallow clone".into());
    }
    let labels = pool.with(|r| r.labels(ids))?;
    let mut out: Vec<String> = Vec::new();
    for window in ids.chunks(256) {
        let read: Vec<(Vec<u8>, bool, Vec<Job>)> = window
            .par_chunks(8)
            .map(|ids| pool.with(|r| ids.iter().map(|id| commit(r, *id, &labels)).collect::<Res<Vec<_>>>()))
            .collect::<Res<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        // One file's versions are read together: they are deltas of each other.
        let mut jobs: Vec<(usize, usize, &Job)> = Vec::new();
        for (c, (_, _, files)) in read.iter().enumerate() {
            jobs.extend(files.iter().enumerate().map(|(f, job)| (c, f, job)));
        }
        jobs.sort_by(|a, b| (a.2.path(), a.0).cmp(&(b.2.path(), b.0)));
        let mut texts: Vec<(usize, usize, String)> = jobs
            .par_chunks(8)
            .map(|jobs| {
                pool.with(|r| {
                    let mut done = Vec::with_capacity(jobs.len());
                    for (c, f, job) in jobs {
                        let mut out = Vec::new();
                        match job {
                            Job::File(change) => r.file(change, &mut out)?,
                            Job::Merged(path, new, old) => r.merged_file(path, *new, old, &mut out)?,
                        }
                        done.push((*c, *f, into_text(out)));
                    }
                    Ok(done)
                })
            })
            .collect::<Res<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        texts.sort_unstable_by_key(|t| (t.0, t.1));
        let mut texts = texts.into_iter().peekable();
        for (c, (head, merge, _)) in read.into_iter().enumerate() {
            if !out.is_empty() {
                out.push("\n".into());
            }
            out.push(into_text(head));
            // Git ends a merge's header with a newline even when no diff follows.
            let mut first = !merge;
            if merge {
                out.push("\n".into());
            }
            while let Some((_, _, text)) = texts.next_if(|t| t.0 == c) {
                if first && !text.is_empty() {
                    out.push("\n".into());
                    first = false;
                }
                out.push(text);
            }
        }
    }
    // At once: macOS does not reuse a large freed block that grew, and keeps it for minutes.
    Ok(out.concat())
}

fn range(pool: &Pool, base: &str, tip: &str) -> Res<String> {
    let (order, merge_base, tip) = pool.with(|r| {
        // Finding the merge base and listing the range read the same commits.
        r.repo.object_cache_size(64 * 1024 * 1024);
        let peel = |rev: &str| -> Res<ObjectId> { Ok(r.repo.rev_parse_single(rev)?.object()?.peel_to_commit()?.id) };
        let (base, tip) = (peel(base)?, peel(tip)?);
        // Of several, Git picks its first; of none, it fails.
        let [merge_base] = r.repo.merge_bases_many(base, &[tip])?[..] else {
            return Err("no single merge base".into());
        };
        let merge_base = merge_base.detach();
        // Git's topological order: a commit follows all its children, last parent first.
        let mut parents: HashMap<ObjectId, Vec<ObjectId>> = HashMap::new();
        for info in r.repo.rev_walk([tip]).with_hidden([base]).all()? {
            let info = info?;
            r.go_on()?;
            parents.insert(info.id, info.parent_ids.to_vec());
        }
        let mut children: HashMap<ObjectId, usize> = HashMap::new();
        for p in parents.values().flatten() {
            *children.entry(*p).or_default() += 1;
        }
        let mut order = Vec::with_capacity(parents.len());
        let mut ready: Vec<ObjectId> = parents.contains_key(&tip).then_some(tip).into_iter().collect();
        while let Some(id) = ready.pop() {
            order.push(id);
            for p in &parents[&id] {
                let left = children.get_mut(p).unwrap();
                *left -= 1;
                if *left == 0 && parents.contains_key(p) {
                    ready.push(*p);
                }
            }
        }
        order.reverse();
        r.repo.object_cache_size(4 * 1024 * 1024);
        Ok((order, merge_base, tip))
    })?;
    if order.iter().any(|id| pool.shallow.contains(id)) {
        return Err("the edge of a shallow clone".into());
    }
    let labels = pool.with(|r| r.labels(&order))?;
    let heads: Vec<String> =
        order.par_iter().map(|id| pool.with(|r| r.header(*id, &labels)).map(|h| into_text(h.0))).collect::<Res<_>>()?;
    let log = heads.join("\n");
    let diff = diff_text(pool, &pool.with(|r| r.changes(Some(merge_base), tip))?)?;
    Ok(range_text(&log, &merge_base.to_string(), &tip.to_string(), &diff))
}

/// Runs `work` on at most `threads` threads: each holds a file and its diff in memory.
fn in_app(
    path: &Path,
    threads: usize,
    cancel: &CancellationToken,
    work: impl FnOnce(&Pool) -> Res<String> + Send,
) -> IdeResult<String> {
    let read = || {
        let pool = Pool::open(path, cancel)?;
        rayon::ThreadPoolBuilder::new().num_threads(threads.min(8)).build()?.install(|| work(&pool))
    };
    let read = read();
    if cancel.is_cancelled() { Err(IdeError::cancelled()) } else { read.map_err(crate::repo::gx) }
}

/// Git's default output whatever the user's config says.
const LOG_CONFIG: [&str; 28] = [
    "-c",
    "core.quotePath=false",
    "-c",
    "core.abbrev=auto",
    "-c",
    "core.bigFileThreshold=512m",
    "-c",
    "i18n.logOutputEncoding=UTF-8",
    "-c",
    "log.showSignature=false",
    "-c",
    "log.showRoot=true",
    "-c",
    "log.initialDecorationSet=default",
    "-c",
    "diff.context=3",
    "-c",
    "diff.interHunkContext=0",
    "-c",
    "diff.indentHeuristic=true",
    "-c",
    "diff.suppressBlankEmpty=false",
    "-c",
    "diff.renameLimit=1000",
    "-c",
    "diff.submodule=short",
    "-c",
    "diff.relative=false",
];
const LOG_FORMAT: [&str; 4] = [
    "--format=format:commit %H%d%nParents:% p%nAuthor: %an <%ae>%nDate:   %ad%n%n%w(0,4,4)%B",
    "--date=default",
    "--decorate=short",
    "--no-notes",
];
const DIFF_FORMAT: [&str; 9] = [
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--diff-algorithm=default",
    "--ignore-submodules=none",
    "-M",
    "-O/dev/null",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

fn git(path: &Path, args: &[&[&str]], stdin: &str, cancel: &CancellationToken) -> IdeResult<String> {
    let args = args.concat();
    crate::cli::run_cancellable_stdin(path, &args, stdin.as_bytes(), cancel).map(|out| into_text(out.stdout))
}

fn commits_by_git(path: &Path, revs: &[String], cancel: &CancellationToken) -> IdeResult<String> {
    // Stdin, not arguments: a long selection would pass Windows' command-line limit.
    let args: [&[&str]; 5] = [&LOG_CONFIG, &["show"], &DIFF_FORMAT, &LOG_FORMAT, &["--cc", "--stdin"]];
    git(path, &args, &revs.join("\n"), cancel)
}

const SHALLOW: &str = "; this clone is shallow, so fetch more history first (git fetch --unshallow)";

/// A ref without its folder, a commit id cut short.
fn short_name(rev: &str) -> &str {
    if rev.len() >= 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        return &rev[..10];
    }
    ["refs/heads/", "refs/remotes/", "refs/tags/"].iter().find_map(|kind| rev.strip_prefix(kind)).unwrap_or(rev)
}

fn range_by_git(path: &Path, base: &str, tip: &str, cancel: &CancellationToken) -> IdeResult<String> {
    // Resolved first: a name could read as an option, and a branch could move between the commands.
    let one = |args: &[&str]| git(path, &[args], "", cancel).map(|id| id.trim().to_string());
    let commit = |rev: &str| one(&["rev-parse", "--verify", "--end-of-options", &format!("{rev}^{{commit}}")]);
    let names = [tip, base];
    let (base, tip) = (commit(base)?, commit(tip)?);
    let args = ["merge-base", &base, &tip];
    let found = crate::cli::run_cancellable_raw(path, &args, cancel)?;
    let merge_base = match found.code {
        Some(0) => into_text(found.stdout).trim().to_string(),
        // Said as Copy Branch Commits says it (`fork_point` in ide-clip).
        Some(1) => {
            let [tip, base] = names.map(short_name);
            let shallow = one(&["rev-parse", "--is-shallow-repository"])? == "true";
            let why = if shallow { SHALLOW } else { "" };
            return Err(IdeError::invalid(format!("{tip} and {base} have no common commit{why}")));
        }
        code => return Err(crate::cli::failure(&args, &found.stderr, &found.stdout, code)),
    };
    let log: [&[&str]; 4] = [
        &LOG_CONFIG,
        &["log", "--no-color", "--no-patch", "--topo-order", "--reverse"],
        &LOG_FORMAT,
        &[&format!("{base}..{tip}")],
    ];
    let log = git(path, &log, "", cancel)?;
    let diff = git(path, &[&LOG_CONFIG, &["diff"], &DIFF_FORMAT, &[&merge_base, &tip]], "", cancel)?;
    Ok(range_text(&log, &merge_base, &tip, &diff))
}

fn range_text(log: &str, merge_base: &str, tip: &str, diff: &str) -> String {
    let short = |id: &str| id[..id.len().min(10)].to_string();
    format!("{}\n\nDiff {}..{} (all commits above):\n\n{diff}", log.trim_end(), short(merge_base), short(tip))
}

fn or_git(
    read: IdeResult<String>,
    cancel: &CancellationToken,
    git: impl FnOnce() -> IdeResult<String>,
) -> IdeResult<String> {
    match read {
        Err(e) if !cancel.is_cancelled() => {
            tracing::warn!("copying the log with git: {e}");
            // The commands that end here need a trusted project. Git may fetch what a partial clone lacks.
            let _scope = crate::ExecutionScope::enter(true);
            git()
        }
        read => read,
    }
}

/// The commits `revs` (object ids), in that order, as `git show` text for reading. The header is Git's own plus
/// a `Parents:` line on every commit, so a reader can tell which commit follows which when branches interleave;
/// a merge's diff is `--cc` (what the merge itself changed).
pub fn commits_log(path: &Path, revs: &[String], cancel: &CancellationToken) -> IdeResult<String> {
    let read = in_app(path, revs.len(), cancel, |pool| {
        let ids = pool.with(|r| {
            revs.iter().map(|rev| Ok(r.repo.rev_parse_single(rev.as_str())?.detach())).collect::<Res<Vec<_>>>()
        })?;
        // Like Git, a commit given twice prints once.
        let mut seen = HashSet::new();
        let ids: Vec<ObjectId> = ids.into_iter().filter(|id| seen.insert(*id)).collect();
        commits(pool, &ids)
    });
    or_git(read, cancel, || commits_by_git(path, revs, cancel))
}

/// What a pull request of `tip` into `base` holds, as text for reading: the full message of every commit
/// of `base..tip` (oldest first, headers as in [`commits_log`]), then one diff from the merge base,
/// so a line changed twice shows once.
pub fn range_log(path: &Path, base: &str, tip: &str, cancel: &CancellationToken) -> IdeResult<String> {
    or_git(in_app(path, usize::MAX, cancel, |pool| range(pool, base, tip)), cancel, || {
        range_by_git(path, base, tip, cancel)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn run(dir: &Path, args: &[&str], stdin: &[u8]) -> String {
        use std::io::Write;
        let config = ["user.name=T", "user.email=t@example.com", "commit.gpgSign=false", "core.autocrlf=false"];
        let mut cmd = Command::new("git");
        cmd.args(config.iter().flat_map(|c| ["-c", c])).args(["-c", "protocol.file.allow=always"]).args(args);
        cmd.current_dir(dir).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child.stdin.take().unwrap().write_all(stdin).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        run(dir, args, b"")
    }

    fn commit(dir: &Path, message: &str) -> String {
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "--allow-empty", "--allow-empty-message", "-m", message]);
        git(dir, &["rev-parse", "HEAD"])
    }

    fn put_file(dir: &Path, name: &str, text: impl AsRef<[u8]>) {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn numbered(n: usize, changed: &[usize]) -> String {
        (1..=n).map(|i| format!("{}line {i}\n", if changed.contains(&i) { "new " } else { "" })).collect()
    }

    /// Every kind of change Git prints in its own way; the ids oldest first.
    fn history(dir: &Path) -> Vec<String> {
        git(dir, &["init", "-q", "-b", "main"]);
        put_file(dir, "src/a.rs", format!("fn main() {{\n{}}}\n", numbered(40, &[])));
        put_file(dir, "move.txt", numbered(30, &[]));
        put_file(dir, "中文 檔.txt", "a\n");
        put_file(dir, "bin", b"\0\x01");
        put_file(dir, "no-newline", "x");
        commit(dir, "root\n\n  body\n\nend");
        put_file(dir, "src/a.rs", format!("fn main() {{\n{}}}\n", numbered(40, &[3, 9, 30])));
        put_file(dir, "bin", b"\0\x02");
        put_file(dir, "no-newline", "y");
        put_file(dir, "empty", "");
        put_file(dir, "crlf", "a\r\nb\r\n");
        put_file(dir, "latin1", b"caf\xe9\n");
        commit(dir, "edits");
        std::fs::rename(dir.join("move.txt"), dir.join("src/moved.txt")).unwrap();
        put_file(dir, "src/moved.txt", numbered(30, &[2]));
        std::fs::remove_file(dir.join("empty")).unwrap();
        commit(dir, "rename");
        // Modes, a link and a submodule, which Windows cannot put in the folder.
        let blob = run(dir, &["hash-object", "-w", "--stdin"], b"src/a.rs");
        let sub = git(dir, &["rev-parse", "HEAD"]);
        git(dir, &["update-index", "--chmod=+x", "crlf"]);
        git(dir, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},no-newline")]);
        git(dir, &["update-index", "--add", "--cacheinfo", &format!("160000,{sub},sub")]);
        // Git for Windows refuses the first two.
        for name in &["tab\there", "quote\"d", "two words"][if cfg!(windows) { 2 } else { 0 }..] {
            git(dir, &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},{name}")]);
        }
        git(dir, &["commit", "-q", "-m", "modes"]);
        git(dir, &["reset", "-q", "--hard"]);
        git(dir, &["tag", "light"]);
        git(dir, &["tag", "-a", "-m", "t", "heavy"]);
        git(dir, &["checkout", "-q", "-b", "topic"]);
        put_file(dir, "src/a.rs", format!("fn main() {{\n{}}}\n", numbered(40, &[3, 9, 20, 30])));
        put_file(dir, "topic", "t\n");
        commit(dir, "topic");
        git(dir, &["checkout", "-q", "main"]);
        put_file(dir, "main", "m\n");
        commit(dir, "");
        git(dir, &["merge", "-q", "--no-ff", "-m", "clean merge", "topic"]);
        // GitHub's merges end without a newline.
        for message in [&b"no newline"[..], b"newline\n", b"", b"\n\n  lead\n\n\nend\n\n"] {
            let tree = git(dir, &["rev-parse", "HEAD^{tree}"]);
            let id = run(dir, &["commit-tree", &tree, "-p", "HEAD", "-p", "topic"], message);
            git(dir, &["reset", "-q", "--hard", &id]);
        }
        git(dir, &["checkout", "-q", "topic"]);
        put_file(dir, "main", "theirs\n");
        commit(dir, "conflict");
        git(dir, &["checkout", "-q", "main"]);
        git(dir, &["merge", "-q", "--no-ff", "--no-commit", "-s", "ours", "topic"]);
        put_file(dir, "main", "by hand\n");
        commit(dir, "merge with an edit");
        git(dir, &["-c", "i18n.commitEncoding=ISO-8859-1", "commit", "-q", "--allow-empty", "-m", "plain"]);
        git(dir, &["rev-list", "--reverse", "--topo-order", "--all"]).lines().map(Into::into).collect()
    }

    fn native(dir: &Path, ids: &[String]) -> String {
        in_app(dir, ids.len(), &CancellationToken::new(), |pool| {
            commits(pool, &ids.iter().map(|id| id.parse().unwrap()).collect::<Vec<_>>())
        })
        .unwrap()
    }

    fn assert_same(ours: &str, gits: &str, what: &str) {
        let at = ours.bytes().zip(gits.bytes()).take_while(|(a, b)| a == b).count();
        let from = |s: &str| {
            String::from_utf8_lossy(&s.as_bytes()[at.saturating_sub(200)..]).chars().take(400).collect::<String>()
        };
        assert!(ours == gits, "{what} differs at byte {at}\n--- app\n{}\n--- git\n{}", from(ours), from(gits));
    }

    #[test]
    fn commits_and_ranges_read_byte_for_byte_like_git() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, never) = (tmp.path(), CancellationToken::new());
        let ids = history(dir);
        for pair in ids.windows(2) {
            assert_same(&native(dir, &pair[..1]), &commits_by_git(dir, &pair[..1], &never).unwrap(), &pair[0]);
            assert_same(&native(dir, pair), &commits_by_git(dir, pair, &never).unwrap(), &pair.join(" "));
        }
        assert_same(&native(dir, &ids), &commits_by_git(dir, &ids, &never).unwrap(), "all");
        git(dir, &["checkout", "-q", "--detach"]);
        assert_same(&native(dir, &ids), &commits_by_git(dir, &ids, &never).unwrap(), "detached");
        for (base, tip) in
            [("light", "main"), (ids[0].as_str(), "refs/heads/topic"), ("topic", "heavy"), ("main", "main")]
        {
            let ours = in_app(dir, 8, &never, |pool| range(pool, base, tip)).unwrap();
            assert_same(&ours, &range_by_git(dir, base, tip, &never).unwrap(), &format!("{base}..{tip}"));
        }
    }

    /// Cases a review found: each printed something else than Git, or read what it should not.
    #[test]
    fn unusual_files_and_commits_read_like_git() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, never) = (tmp.path(), CancellationToken::new());
        git(dir, &["init", "-q", "-b", "main"]);
        let link = |name: &str, mode: &str, id: &str| {
            git(dir, &["update-index", "--add", "--cacheinfo", &format!("{mode},{id},{name}")]);
        };
        let mut ids = Vec::new();
        let attributes = "*.png binary\nvendor/* -diff\n*.dat -diff\n*.txt diff\n*.java diff=java\n";
        put_file(dir, ".gitattributes", attributes);
        put_file(dir, "x.dat", "first\r\nlast\r\n");
        let body = |n: usize| format!("package x;\nclass A {{\n    void run() {{\n{}    }}\n}}\n", numbered(20, &[n]));
        put_file(dir, "a.txt", body(1));
        put_file(dir, "feed", format!("section\u{c}\n{}", numbered(20, &[]).replace("line", " line")));
        put_file(
            dir,
            "latin1",
            [b"Copyright \xa9 2005\n", numbered(20, &[]).replace("line", " line").as_bytes()].concat(),
        );
        ids.push(commit(dir, "files"));
        put_file(dir, "empty.png", "");
        put_file(dir, "feed", format!("section\u{c}\n{}", numbered(20, &[15]).replace("line", " line")));
        put_file(
            dir,
            "latin1",
            [b"Copyright \xa9 2005\n", numbered(20, &[15]).replace("line", " line").as_bytes()].concat(),
        );
        std::fs::remove_file(dir.join("x.dat")).unwrap();
        put_file(dir, "y.dat", "first\r\nxast\r\n");
        std::fs::remove_file(dir.join("a.txt")).unwrap();
        put_file(dir, "A.java", body(15));
        ids.push(commit(dir, "renames"));
        for n in 0..2 {
            let target = run(dir, &["hash-object", "-w", "--stdin"], format!("img{n}.png").as_bytes());
            link("cover.png", "120000", &target);
            link("vendor/sub", "160000", &ids[n]);
            git(dir, &["commit", "-q", "-m", "links"]);
            ids.push(git(dir, &["rev-parse", "HEAD"]));
        }
        git(dir, &["reset", "-q", "--hard"]);

        // Two parents that lost lines which differ in the last newline alone, and a one-letter heading.
        let tree = |files: &[(&str, &str)]| {
            let list: String = files
                .iter()
                .map(|(name, text)| {
                    let blob = run(dir, &["hash-object", "-w", "--stdin"], text.as_bytes());
                    format!("100644 blob {blob}\t{name}\n")
                })
                .collect();
            run(dir, &["mktree"], list.as_bytes())
        };
        let tail = |s: &str| format!("X\n 1\n 2\n 3\n{s}\n");
        let commit_tree = |tree: &str, parents: &[&str]| {
            let mut args = vec!["commit-tree", tree, "-m", "merge"];
            parents.iter().for_each(|p| args.extend(["-p", p]));
            git(dir, &args)
        };
        let one = commit_tree(&tree(&[("f", "1"), ("g", &tail("a"))]), &[]);
        let two = commit_tree(&tree(&[("f", "1\n"), ("g", &tail("b"))]), &[]);
        ids.push(commit_tree(&tree(&[("f", "2\n"), ("g", &tail("c"))]), &[&one, &two]));

        let raw = |author: &str, more: &str, message: &[u8]| {
            let empty = tree(&[]);
            let head = format!("tree {empty}\nauthor {author} 1 +0000\ncommitter T <t@e> 1 +0000\n{more}\n");
            run(
                dir,
                &["hash-object", "-t", "commit", "-w", "--stdin", "--literally"],
                &[head.as_bytes(), message].concat(),
            )
        };
        ids.push(raw("T <t@e>", "encoding ISO-8859-1\n", b"caf\xe9 \x93\n"));
        ids.push(raw("José\u{a0} <t@e>", "", b"spaces\n"));
        ids.push(raw("  user <t@e>", "", b"spaces\n"));
        ids.push(raw("user < t@e >", "", b"spaces\n"));
        for id in &ids {
            let one = std::slice::from_ref(id);
            assert_same(&native(dir, one), &commits_by_git(dir, one, &never).unwrap(), id);
        }

        // One object in two packs counts once in how long a short id is.
        let blobs: String = (0..9000).map(|n| format!("blob\ndata <<E\n{n}\nE\n")).collect();
        run(dir, &["-c", "fastimport.unpackLimit=0", "fast-import", "--quiet"], blobs.as_bytes());
        let list = git(dir, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);
        run(dir, &["pack-objects", "-q", ".git/objects/pack/pack"], format!("{list}\n").as_bytes());
        assert!(native(dir, &ids[..1]).contains("index 00000000.."), "eight digits");
        git(dir, &["multi-pack-index", "write"]);
        assert_same(&native(dir, &ids[..1]), &commits_by_git(dir, &ids[..1], &never).unwrap(), "two packs");
        assert!(native(dir, &ids[..1]).contains("index 0000000.."), "seven digits");

        git(dir, &["config", "core.multiPackIndex", "false"]);
        assert_same(&native(dir, &ids[..1]), &commits_by_git(dir, &ids[..1], &never).unwrap(), "no multi-pack-index");
        git(dir, &["config", "--unset", "core.multiPackIndex"]);
        let twice = [ids[0].clone(), ids[0].clone()];
        assert_same(&commits_log(dir, &twice, &never).unwrap(), &commits_by_git(dir, &twice, &never).unwrap(), "twice");

        // Left to Git: encodings it converts its own way, and more equal files than it compares.
        let app = |id: &str| in_app(dir, 1, &never, |pool| commits(pool, &[id.parse().unwrap()]));
        assert!(app(&raw("T <t@e>", "encoding GB2312\n", "中文\n".as_bytes())).is_err());
        assert!(app(&raw("T <t@e>", "custom x\nencoding ISO-8859-1\n", b"caf\xe9\n")).is_err());
        assert!(app(&raw("T <t@e> -1 +0000\nx", "", b"old\n")).is_err());
        for lost in ["a\0b\n".to_string(), "0\n".repeat(MAX_MERGE / 2)] {
            let one = commit_tree(&tree(&[("f.txt", &format!("{lost}1\n"))]), &[]);
            let two = commit_tree(&tree(&[("f.txt", &format!("{lost}2\n"))]), &[]);
            assert!(app(&commit_tree(&tree(&[("f.txt", &format!("{lost}3\n"))]), &[&one, &two])).is_err());
        }
        // Every `step`th line swapped with the next one.
        let long = |step: usize| -> String {
            let line = |i: usize| if i % step < 2 { i ^ 1 } else { i };
            (0..MAX_LINES / 60 * 60).map(|i| format!("{}\n", line(i))).collect()
        };
        let old = commit_tree(&tree(&[("long", &long(usize::MAX))]), &[]);
        let few = [commit_tree(&tree(&[("long", &long(600))]), &[&old])];
        assert_same(&native(dir, &few), &commits_by_git(dir, &few, &never).unwrap(), "a long file");
        assert!(app(&commit_tree(&tree(&[("long", &long(60))]), &[&old])).is_err());
        let many: Vec<String> = (0..101).map(|n| format!("e{n:03}")).collect();
        let old = commit_tree(&tree(&many.iter().map(|n| (n.as_str(), "")).collect::<Vec<_>>()), &[]);
        assert!(app(&commit_tree(&tree(&[("new", "")]), &[&old])).is_err());
    }

    #[test]
    fn a_very_large_renamed_file_is_not_read_here() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        let mut data = vec![b'a'; MAX_FILE as usize + 1];
        put_file(dir, "old.bin", &data);
        commit(dir, "old");
        std::fs::remove_file(dir.join("old.bin")).unwrap();
        data[5] = b'b';
        put_file(dir, "new.bin", &data);
        let id = commit(dir, "new").parse().unwrap();
        let parent = git(dir, &["rev-parse", "HEAD^"]).parse().unwrap();
        let read = in_app(dir, 1, &CancellationToken::new(), |pool| {
            pool.with(|r| r.changes(Some(parent), id)).map(|_| String::new())
        });
        assert!(read.unwrap_err().message.contains("very large"));
    }

    /// `diff=java` names the method after `@@`; the other languages and the user's own drivers are left to Git.
    #[test]
    fn diff_drivers_read_like_git() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, never) = (tmp.path(), CancellationToken::new());
        git(dir, &["init", "-q", "-b", "main"]);
        let class = |n: usize| {
            let filler = |mark: &str| (0..8).map(|i| format!("        call{mark}({i}); // ;\n")).collect::<String>();
            format!(
                "package a;\n\npublic final class A<T> extends B {{\n    A() {{\n{}    }}\n\n    @Override\n    public Map<String, T[]> \
                 名稱(int a) {{\n{}    }}\n\n    protected static List<? extends T> second(\n            int very, String long_enough_to_be_cut_somewhere_中文中文中文中文中文) {{\n\
                 {}        return other({n});\n    }}\n\n    record Point(int x) {{\n{}        int y{n};\n    }}\n\n    double notAHeading(int a) {{\r\n{}        z{n}();\n    }}\n}}\n",
                filler("a"),
                filler("b"),
                filler("c"),
                filler("d"),
                filler("e"),
            )
        };
        put_file(dir, ".gitattributes", "*.java diff=java\n*.py diff=python\n*.mine diff=mine\n*.none diff=none\n");
        let mut ids = Vec::new();
        for n in 0..2 {
            put_file(dir, "A.java", class(n));
            put_file(dir, "a.none", class(n));
            ids.push(commit(dir, "java"));
        }
        assert!(native(dir, &ids).contains("@@ protected static List<? extends T> second("));
        assert_same(&native(dir, &ids), &commits_by_git(dir, &ids, &never).unwrap(), "java");

        let left_to_git = |ids: &[String]| {
            let read = in_app(dir, 1, &never, |pool| {
                commits(pool, &ids.iter().map(|id| id.parse().unwrap()).collect::<Vec<_>>())
            });
            assert!(read.unwrap_err().message.contains("diff driver"));
            assert_same(&commits_log(dir, ids, &never).unwrap(), &commits_by_git(dir, ids, &never).unwrap(), "driver");
        };
        put_file(dir, "a.py", "def f():\n    pass\n");
        left_to_git(&[commit(dir, "python")]);
        git(dir, &["config", "diff.mine.binary", "true"]);
        put_file(dir, "a.mine", "text\n");
        let mine = [commit(dir, "mine")];
        left_to_git(&mine);
        assert!(commits_log(dir, &mine, &never).unwrap().contains("Binary files"));
        git(dir, &["config", "diff.java.xfuncname", "^.*call.*$"]);
        left_to_git(&ids);
    }

    /// Neither way of reading follows the user's diff settings (L15).
    #[test]
    fn the_users_git_settings_do_not_change_the_text() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, never) = (tmp.path(), CancellationToken::new());
        let ids = history(dir);
        git(dir, &["update-ref", "refs/pull/1/head", "main"]);
        let (plain, range_plain) = (native(dir, &ids), range_log(dir, "light", "main", &never).unwrap());
        for (key, value) in [
            ("diff.context", "0"),
            ("diff.interHunkContext", "20"),
            ("diff.algorithm", "patience"),
            ("diff.renames", "false"),
            ("diff.renameLimit", "1"),
            ("diff.noprefix", "true"),
            ("diff.mnemonicPrefix", "true"),
            ("diff.submodule", "log"),
            ("diff.ignoreSubmodules", "all"),
            ("diff.suppressBlankEmpty", "true"),
            ("diff.indentHeuristic", "false"),
            ("diff.relative", "true"),
            ("diff.orderFile", "order"),
            ("core.abbrev", "20"),
            ("core.bigFileThreshold", "16"),
            ("core.quotePath", "true"),
            ("log.showRoot", "false"),
            ("log.initialDecorationSet", "all"),
            ("log.date", "iso"),
            ("log.decorate", "full"),
            ("i18n.logOutputEncoding", "ISO-8859-1"),
            ("color.ui", "always"),
        ] {
            git(dir, &["config", key, value]);
        }
        put_file(dir, "order", "src/*\n");
        assert_same(&native(dir, &ids), &plain, "app");
        assert_same(&commits_by_git(dir, &ids, &never).unwrap(), &plain, "git");
        assert_same(&range_log(dir, "light", "main", &never).unwrap(), &range_plain, "range in the app");
        assert_same(&range_by_git(dir, "light", "main", &never).unwrap(), &range_plain, "range by git");
    }

    #[test]
    fn what_the_app_cannot_read_is_read_by_git() {
        let tmp = tempfile::tempdir().unwrap();
        let never = CancellationToken::new();
        let origin = tmp.path().join("origin");
        std::fs::create_dir(&origin).unwrap();
        let ids = history(&origin);
        git(&origin, &["config", "uploadpack.allowFilter", "true"]);
        let url = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, origin.display()).replace('\\', "/");
        let app = |dir: &Path, ids: &[String]| {
            in_app(dir, 1, &never, |pool| commits(pool, &ids.iter().map(|id| id.parse().unwrap()).collect::<Vec<_>>()))
        };

        let partial = tmp.path().join("partial");
        git(tmp.path(), &["clone", "-q", "--no-checkout", "--filter=blob:none", &url, partial.to_str().unwrap()]);
        assert!(app(&partial, &ids[1..2]).is_err());
        let text = commits_log(&partial, &ids[1..2], &never).unwrap();
        assert!(text.contains("+new line 3"), "{text}");

        let shallow = tmp.path().join("shallow");
        git(tmp.path(), &["clone", "-q", "--depth=1", &url, shallow.to_str().unwrap()]);
        let edge = [git(&shallow, &["rev-parse", "HEAD"])];
        assert!(app(&shallow, &edge).is_err());
        assert!(commits_log(&shallow, &edge, &never).unwrap().contains("(grafted, HEAD -> main"));

        // An encoding only Git knows, and two branches that merged each other: two merge bases.
        let tree = git(&origin, &["rev-parse", "HEAD^{tree}"]);
        let raw = format!("tree {tree}\nauthor T <t@e> 1 +0000\ncommitter T <t@e> 1 +0000\nencoding cp950\n\n");
        let big5 = [raw.as_bytes(), b"\xa4\xa4\xa4\xe5\n"].concat();
        let big5 = [run(&origin, &["hash-object", "-t", "commit", "-w", "--stdin"], &big5)];
        assert!(app(&origin, &big5).is_err());
        assert!(commits_log(&origin, &big5, &never).unwrap().contains("    中文"));
        let on = |parents: &[&str], m: &str| {
            let mut args = vec!["commit-tree", &tree, "-m", m];
            parents.iter().for_each(|p| args.extend(["-p", p]));
            git(&origin, &args)
        };
        let (a, b) = (on(&["HEAD"], "a"), on(&["HEAD"], "b"));
        let (left, right) = (on(&[&a, &b], "left"), on(&[&b, &a], "right"));
        assert!(in_app(&origin, 1, &never, |pool| range(pool, &left, &right)).is_err());
        assert!(range_log(&origin, &left, &right, &never).unwrap().contains("    right"));

        git(&origin, &["replace", &ids[1], &ids[2]]);
        assert!(app(&origin, &ids[1..2]).is_err());
        assert!(commits_log(&origin, &ids[1..2], &never).unwrap().contains("    rename"));
        assert!(commits_log(&origin, &["dead".repeat(10)], &never).unwrap_err().message.contains("bad object"));
    }

    #[test]
    fn a_range_without_a_common_commit_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let never = CancellationToken::new();
        let origin = tmp.path().join("origin");
        std::fs::create_dir(&origin).unwrap();
        history(&origin);
        git(&origin, &["checkout", "-q", "--orphan", "alone"]);
        let tip = commit(&origin, "alone");
        let e = range_log(&origin, "refs/heads/main", &tip, &never).unwrap_err().message;
        assert_eq!(e, format!("{} and main have no common commit", &tip[..10]));

        let url = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, origin.display()).replace('\\', "/");
        let shallow = tmp.path().join("shallow");
        git(tmp.path(), &["clone", "-q", "--depth=1", "--no-single-branch", &url, shallow.to_str().unwrap()]);
        let e = range_log(&shallow, "refs/remotes/origin/main", "origin/topic", &never).unwrap_err().message;
        assert!(e.starts_with("origin/topic and origin/main have no common commit; this clone is shallow"), "{e}");
    }

    #[test]
    fn a_cancelled_copy_stops_and_starts_no_git() {
        let tmp = tempfile::tempdir().unwrap();
        let ids = history(tmp.path());
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert_eq!(commits_log(tmp.path(), &ids, &cancel).unwrap_err().kind, ide_core::error::ErrorKind::Cancelled);
        assert_eq!(
            range_log(tmp.path(), "light", "main", &cancel).unwrap_err().kind,
            ide_core::error::ErrorKind::Cancelled
        );
        // Cancelled while it was already at work.
        let cancel = CancellationToken::new();
        let late = in_app(tmp.path(), 1, &cancel, |_| {
            cancel.cancel();
            Ok("done".into())
        });
        assert_eq!(late.unwrap_err().kind, ide_core::error::ErrorKind::Cancelled);
    }
}
