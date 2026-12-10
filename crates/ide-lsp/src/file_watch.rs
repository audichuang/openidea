//! `workspace/didChangeWatchedFiles` registrations: which changes on disk a
//! server asked to hear of (its globs, relative patterns and change kinds).

use crate::uri;
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// `FileChangeType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Created = 1,
    Changed = 2,
    Deleted = 3,
}

impl Change {
    /// The `WatchKind` bit.
    fn kind_bit(self) -> u64 {
        match self {
            Self::Created => 1,
            Self::Changed => 2,
            Self::Deleted => 4,
        }
    }
}

/// The watchers of a registration that share a base, a kind of pattern and change kinds,
/// matched as one set: jdtls registers two per Maven module, and a checkout reports
/// thousands of paths.
struct Watchers {
    /// Relative pattern's base; `None` for a plain glob, matched below the server's root.
    base: Option<PathBuf>,
    /// Plain globs that are absolute path patterns.
    absolute: bool,
    globs: GlobSet,
    kind: u64,
}

/// A server's registrations, by registration id.
#[derive(Default)]
pub struct FileWatchers(BTreeMap<String, Vec<Watchers>>);

impl FileWatchers {
    pub fn register(&mut self, id: &str, options: Option<&Value>) {
        let mut groups: Vec<(Option<PathBuf>, bool, u64, Vec<Glob>)> = Vec::new();
        let mut index = HashMap::new();
        let watchers = options.and_then(|o| o.get("watchers")).and_then(Value::as_array).into_iter().flatten();
        for (base, absolute, kind, glob) in watchers.filter_map(parse) {
            let at = *index.entry((base.clone(), absolute, kind)).or_insert_with(|| {
                groups.push((base, absolute, kind, Vec::new()));
                groups.len() - 1
            });
            groups[at].3.push(glob);
        }
        let mut sets = Vec::new();
        for (base, absolute, kind, globs) in groups {
            let parts = glob_sets(&globs);
            sets.extend(parts.into_iter().map(|globs| Watchers { base: base.clone(), absolute, globs, kind }));
        }
        self.0.insert(id.to_owned(), sets);
    }

    pub fn unregister(&mut self, id: &str) {
        self.0.remove(id);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether a server rooted at `root` wants to hear of `change` to `path`.
    pub fn wants(&self, root: &Path, path: &Path, change: Change) -> bool {
        self.0.values().flatten().any(|w| {
            if w.kind & change.kind_bit() == 0 {
                return false;
            }
            match &w.base {
                Some(base) => path.strip_prefix(base).is_ok_and(|rel| w.globs.is_match(rel)),
                None if w.absolute => w.globs.is_match(path),
                None => path.strip_prefix(root).is_ok_and(|rel| w.globs.is_match(rel)),
            }
        })
    }

    /// Bases of relative patterns, which may lie outside the project (a virtualenv's
    /// `site-packages`, a path dependency): the client watches them for the server.
    pub fn bases(&self) -> impl Iterator<Item = &Path> {
        self.0.values().flatten().filter_map(|w| w.base.as_deref())
    }
}

/// `globs` as glob sets. globset fails a whole set past its regex size limit (thousands of
/// long absolute globs), and a failed build costs about as much as a good one, so sets stay
/// well below that size; one that still fails is split in halves.
fn glob_sets(globs: &[Glob]) -> Vec<GlobSet> {
    const SET_BYTES: usize = 64 * 1024;
    let mut sets = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (i, glob) in globs.iter().enumerate() {
        if i > start && bytes + glob.glob().len() > SET_BYTES {
            sets.extend(build_halving(&globs[start..i]));
            (start, bytes) = (i, 0);
        }
        bytes += glob.glob().len();
    }
    sets.extend(build_halving(&globs[start..]));
    sets
}

fn build_halving(globs: &[Glob]) -> Vec<GlobSet> {
    let set = globs.iter().fold(GlobSetBuilder::new(), |mut set, glob| {
        set.add(glob.clone());
        set
    });
    match set.build() {
        Ok(set) => vec![set],
        Err(_) if globs.len() > 1 => {
            let (first, second) = globs.split_at(globs.len() / 2);
            [build_halving(first), build_halving(second)].concat()
        }
        Err(_) => Vec::new(),
    }
}

fn parse(watcher: &Value) -> Option<(Option<PathBuf>, bool, u64, Glob)> {
    let kind = watcher.get("kind").and_then(Value::as_u64).unwrap_or(7);
    let (base, pattern) = match watcher.get("globPattern")? {
        Value::String(p) => (None, p.as_str()),
        relative => {
            let base = relative.get("baseUri")?;
            // A `WorkspaceFolder` or a URI.
            let base = base.get("uri").unwrap_or(base).as_str()?;
            let base = uri::uri_to_path(base)?;
            // Changes are reported for canonical paths (`/tmp` is `/private/tmp` on macOS).
            (Some(dunce::canonicalize(&base).unwrap_or(base)), relative.get("pattern")?.as_str()?)
        }
    };
    let glob = GlobBuilder::new(pattern).literal_separator(true).build().ok()?;
    let absolute = base.is_none() && Path::new(pattern).is_absolute();
    Some((base, absolute, kind, glob))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn watchers(list: Value) -> FileWatchers {
        let mut w = FileWatchers::default();
        w.register("1", Some(&json!({ "watchers": list })));
        w
    }

    #[test]
    fn matches_globs_relative_patterns_and_kinds() {
        let root = Path::new("/p");
        let venv = uri::path_to_uri(Path::new("/opt/venv/lib/site-packages"));
        let w = watchers(json!([
            { "globPattern": "**/*.{go,mod,sum}" },
            { "globPattern": "**/pyrightconfig.json", "kind": 2 },
            { "globPattern": { "baseUri": venv, "pattern": "**" } },
            { "globPattern": { "baseUri": { "uri": uri::path_to_uri(Path::new("/shared")), "name": "s" }, "pattern": "*.toml" } },
        ]));
        let cases = [
            ("/p/go.mod", Change::Changed, true),
            ("/p/sub/main.go", Change::Created, true),
            ("/elsewhere/main.go", Change::Created, false),
            ("/p/pyrightconfig.json", Change::Changed, true),
            ("/p/pyrightconfig.json", Change::Created, false),
            ("/opt/venv/lib/site-packages/idna/__init__.py", Change::Created, true),
            ("/opt/venv/lib/site-packages", Change::Deleted, true),
            ("/shared/Cargo.toml", Change::Changed, true),
            ("/shared/nested/Cargo.toml", Change::Changed, false),
            ("/p/readme.md", Change::Changed, false),
        ];
        for (path, change, expected) in cases {
            assert_eq!(w.wants(root, Path::new(path), change), expected, "{path} {change:?}");
        }
        let mut bases: Vec<_> = w.bases().collect();
        bases.sort();
        assert_eq!(bases, [Path::new("/opt/venv/lib/site-packages"), Path::new("/shared")]);
    }

    // Absolute glob patterns are Unix paths here.
    #[cfg(unix)]
    #[test]
    fn matches_per_module_registrations() {
        // jdtls's shape for a multi-module Maven project: shared globs, then two per module.
        let root = Path::new("/r");
        let mut list = vec![
            json!({ "globPattern": "**/*.java" }),
            json!({ "globPattern": "**/pom.xml" }),
            json!({ "globPattern": "**/*.{gradle,gradle.kts}" }),
            json!({ "globPattern": "[" }),
        ];
        for (parent, module) in [("/r", "app"), ("/r", "lib"), ("/r/lib", "nested")] {
            list.push(json!({ "globPattern": format!("{parent}/{module}/**/src/**") }));
            let base = uri::path_to_uri(Path::new(parent));
            list.push(json!({ "globPattern": { "baseUri": base, "pattern": module }, "kind": 4 }));
        }
        let w = watchers(json!(list));
        let cases = [
            ("/r/app/src/main/java/A.java", Change::Changed, true),
            ("/r/docs/A.java", Change::Created, true),
            ("/r/docs/A.JAVA", Change::Created, false),
            ("/r/app/src/main/resources/a.xml", Change::Changed, true),
            ("/r/lib/nested/src/a.properties", Change::Created, true),
            ("/r/lib/nested/docs/a.txt", Change::Changed, false),
            ("/r/app/docs/a.txt", Change::Deleted, false),
            ("/r/sub/pom.xml", Change::Changed, true),
            ("/r/build.gradle.kts", Change::Created, true),
            ("/r/app", Change::Deleted, true),
            ("/r/app", Change::Changed, false),
            ("/r/lib/nested", Change::Deleted, true),
            ("/r/other", Change::Deleted, false),
            ("/elsewhere/app/src/a.xml", Change::Changed, false),
        ];
        for (path, change, expected) in cases {
            assert_eq!(w.wants(root, Path::new(path), change), expected, "{path} {change:?}");
        }
    }

    // Absolute glob patterns are Unix paths here.
    #[cfg(unix)]
    #[test]
    fn matches_more_globs_than_one_set_holds() {
        let root = format!("/{}", "long-directory-name/".repeat(10));
        let modules = 2000;
        let globs: Vec<_> =
            (0..modules).map(|m| json!({ "globPattern": format!("{root}module-{m}/**/src/**") })).collect();
        let w = watchers(json!(globs));
        assert!(w.0["1"].len() > 1);
        for m in [0, modules / 2, modules - 1] {
            assert!(w.wants(Path::new("/"), Path::new(&format!("{root}module-{m}/src/a.xml")), Change::Changed));
            assert!(!w.wants(Path::new("/"), Path::new(&format!("{root}module-{m}/docs/a.xml")), Change::Changed));
        }
        // Past the size limit as one set: built in halves instead.
        let globs: Vec<_> = (0..modules)
            .map(|m| GlobBuilder::new(&format!("{root}module-{m}/**/src/**")).literal_separator(true).build().unwrap())
            .collect();
        assert!(
            globs
                .iter()
                .fold(GlobSetBuilder::new(), |mut s, g| {
                    s.add(g.clone());
                    s
                })
                .build()
                .is_err()
        );
        let sets = build_halving(&globs);
        assert!(sets.len() > 1);
        let path = format!("{root}module-{}/src/a.xml", modules - 1);
        assert!(sets.iter().any(|s| s.is_match(&path)));
    }

    #[test]
    fn unregistering_drops_the_watchers() {
        let mut w = watchers(json!([{ "globPattern": "**" }]));
        assert!(w.wants(Path::new("/p"), Path::new("/p/a"), Change::Created));
        w.unregister("1");
        assert!(w.is_empty());
        assert!(!w.wants(Path::new("/p"), Path::new("/p/a"), Change::Created));
    }
}
