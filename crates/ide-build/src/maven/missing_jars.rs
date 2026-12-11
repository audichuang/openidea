//! Reload downloads the jars `dependency:tree` leaves out. The tree goal only collects the
//! graph (POMs), so a jar no build fetched before stays missing, and a Java server that reads
//! the local repository (java-analyzer) reports its classes unresolved. The missing external
//! jars are resolved in a throwaway project: resolving the build itself fails as a whole when
//! a sibling module is not installed. `-U`: Maven caches a "not found" (`*.lastUpdated`) and
//! otherwise would not ask the repository again until the next day.

use super::{LOCAL_REPO_TRACKING_ARG, MavenDependency, MavenVersion};
use crate::{process, xml};
use ide_core::{CancellationToken, IdeResult};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A resolved external jar the local repository does not have.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct MissingJar {
    pub group: String,
    pub artifact: String,
    pub version: String,
    /// The dependency `<type>` (`jar`, `test-jar`…).
    pub kind: String,
    pub classifier: Option<String>,
    pub path: PathBuf,
}

impl MissingJar {
    /// `g:a:type[:classifier]:version`, as Maven names it in its errors.
    pub fn coordinate(&self) -> String {
        match &self.classifier {
            Some(c) => format!("{}:{}:jar:{c}:{}", self.group, self.artifact, self.version),
            None => format!("{}:{}:jar:{}", self.group, self.artifact, self.version),
        }
    }
}

/// The classifier a jar of dependency type `kind` has, when it is a jar on a class path
/// (Maven's standard artifact handlers); `None` for other types (pom, war, zip, unknown).
fn jar_classifier(kind: &str) -> Option<Option<&'static str>> {
    match kind {
        "jar" | "maven-plugin" | "ejb" => Some(None),
        "test-jar" => Some(Some("tests")),
        "ejb-client" => Some(Some("client")),
        "java-source" => Some(Some("sources")),
        "javadoc" => Some(Some("javadoc")),
        _ => None,
    }
}

/// Resolved external jars of `trees` (`dependency:tree` per module, keyed `g:a`) missing
/// from `repo`. Reactor modules, system-scoped and omitted occurrences are skipped.
pub(crate) fn missing_jars(repo: &Path, trees: &[(String, Vec<MavenDependency>)]) -> Vec<MissingJar> {
    let modules: BTreeSet<&str> = trees.iter().map(|(key, _)| key.as_str()).collect();
    let mut out = BTreeSet::new();
    let mut stack: Vec<&MavenDependency> = trees.iter().flat_map(|(_, deps)| deps).collect();
    while let Some(dep) = stack.pop() {
        if !dep.resolved() {
            continue;
        }
        stack.extend(&dep.children);
        let Some(version) = dep.version.as_deref().filter(|v| !v.is_empty()) else { continue };
        if dep.scope == "system" || modules.contains(format!("{}:{}", dep.group_id, dep.artifact_id).as_str()) {
            continue;
        }
        let Some(implied) = jar_classifier(&dep.kind) else { continue };
        let classifier = dep.classifier.clone().filter(|c| !c.is_empty()).or(implied.map(str::to_owned));
        let mut dir = repo.to_path_buf();
        dir.extend(dep.group_id.split('.'));
        dir.push(&dep.artifact_id);
        dir.push(version);
        let file = match &classifier {
            Some(c) => format!("{}-{version}-{c}.jar", dep.artifact_id),
            None => format!("{}-{version}.jar", dep.artifact_id),
        };
        let path = dir.join(file);
        if !path.is_file() {
            out.insert(MissingJar {
                group: dep.group_id.clone(),
                artifact: dep.artifact_id.clone(),
                version: version.to_owned(),
                kind: dep.kind.clone(),
                classifier,
                path,
            });
        }
    }
    out.into_iter().collect()
}

/// The `<repository>` elements of the effective POMs, verbatim and once per id, so the
/// throwaway project downloads from where the build does (ids keep the settings' mirrors
/// and credentials applying).
pub(crate) fn repositories(effective_poms: &[String]) -> String {
    let mut ids = BTreeSet::new();
    let mut out = String::new();
    for text in effective_poms {
        let Some(root) = xml::parse(text) else { continue };
        let projects: Vec<&xml::Element> =
            if root.name == "projects" { root.children_named("project").collect() } else { vec![&root] };
        for repo in projects.iter().flat_map(|p| p.list("repositories", "repository")) {
            let Some(id) = repo.text_of("id") else { continue };
            if ids.insert(id) {
                out.push_str(&text[repo.start..repo.end]);
            }
        }
    }
    out
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A POM-packaged project depending on exactly `jars` (no transitive ones) from `repositories`.
pub(crate) fn fetch_pom(jars: &[MissingJar], repositories: &str) -> String {
    let mut pom = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<project xmlns=\"http://maven.apache.org/POM/4.0.0\">\n\
         <modelVersion>4.0.0</modelVersion><groupId>openidea.fetch</groupId><artifactId>missing-jars</artifactId>\
         <version>1</version><packaging>pom</packaging>\n",
    );
    if !repositories.is_empty() {
        pom.push_str("<repositories>");
        pom.push_str(repositories);
        pom.push_str("</repositories>\n");
    }
    pom.push_str("<dependencies>\n");
    for jar in jars {
        pom.push_str(&format!(
            "<dependency><groupId>{}</groupId><artifactId>{}</artifactId><version>{}</version><type>{}</type>",
            escape(&jar.group),
            escape(&jar.artifact),
            escape(&jar.version),
            escape(&jar.kind)
        ));
        // A test-jar's classifier is implied by its type; spelling it out is still valid.
        if let Some(c) = &jar.classifier {
            pom.push_str(&format!("<classifier>{}</classifier>", escape(c)));
        }
        pom.push_str("<exclusions><exclusion><groupId>*</groupId><artifactId>*</artifactId></exclusion></exclusions></dependency>\n");
    }
    pom.push_str("</dependencies>\n</project>\n");
    pom
}

/// What the sync reports for the jars still missing after the download: each with the reasons
/// Maven gave for it (`Could not find artifact … in <repo> (<url>)`), else `fallback`.
pub(crate) fn report(still: &[MissingJar], output: &str, fallback: &str) -> Option<String> {
    if still.is_empty() {
        return None;
    }
    // The tool window shows the first line; the reasons follow below it.
    let names: Vec<String> = still.iter().map(MissingJar::coordinate).collect();
    let mut text = format!("Could not download {}", names.join(", "));
    for jar in still {
        let coordinate = jar.coordinate();
        let reasons: Vec<&str> = output
            .lines()
            .map(|l| l.trim_start_matches("[ERROR]").trim())
            .filter(|l| names_exactly(l, &coordinate) && !l.starts_with("dependency:"))
            .collect();
        text.push_str(&format!("\n{coordinate}"));
        if reasons.is_empty() {
            if !fallback.is_empty() {
                text.push_str(&format!(": {fallback}"));
            }
        } else {
            for reason in reasons.iter().take(3) {
                text.push_str(&format!("\n  {reason}"));
            }
        }
    }
    Some(text)
}

/// Downloads `jars` into `repo` with the build's own launcher and options (`-s`, the local
/// repository), from the repositories of `effective_poms`. Returns what to report for the
/// jars still missing afterwards, judged by the files, not by Maven's exit code.
#[allow(clippy::too_many_arguments)]
pub(crate) fn download(
    command: &str,
    options: &[String],
    dir: &Path,
    env: &BTreeMap<String, String>,
    effective_poms: &[String],
    jars: &[MissingJar],
    repo: &Path,
    maven: Option<MavenVersion>,
    cancel: &CancellationToken,
    mut on_line: impl FnMut(&str),
) -> IdeResult<Option<String>> {
    let scratch = tempfile::Builder::new().prefix("openidea-missing-jars-").tempdir()?;
    let pom = scratch.path().join("pom.xml");
    std::fs::write(&pom, fetch_pom(jars, &repositories(effective_poms)))?;
    let mut args: Vec<String> =
        vec!["-B".into(), "-U".into(), "-fae".into(), "-Dstyle.color=never".into(), LOCAL_REPO_TRACKING_ARG.into()];
    args.extend(options.iter().cloned());
    args.extend(["-f".into(), pom.to_string_lossy().into_owned()]);
    args.push(super::plugin_goal("dependency:resolve", Some(repo), maven));
    let out = process::run(command, &args, dir, env, cancel, |_, line| on_line(line))?;
    let still: Vec<MissingJar> = jars.iter().filter(|jar| !jar.path.is_file()).cloned().collect();
    let fallback = if out.success { String::new() } else { crate::sync::error_summary(&out) };
    Ok(report(&still, &out.text, &fallback))
}

/// Whether `line` names `coordinate` itself, not a longer version (`1.0` in `1.0.1`).
fn names_exactly(line: &str, coordinate: &str) -> bool {
    line.match_indices(coordinate).any(|(i, _)| {
        line[i + coordinate.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '.' && c != '-')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dep(coords: &str, children: Vec<MavenDependency>) -> MavenDependency {
        let parts: Vec<&str> = coords.split(':').collect();
        MavenDependency {
            group_id: parts[0].into(),
            artifact_id: parts[1].into(),
            kind: parts[2].into(),
            version: Some(parts[3].into()),
            scope: parts.get(4).copied().unwrap_or("compile").into(),
            children,
            ..MavenDependency::default()
        }
    }

    #[test]
    fn lists_resolved_external_jars_the_repository_lacks() {
        let repo = tempfile::tempdir().unwrap();
        let have = repo.path().join("org/have/have/1.0/have-1.0.jar");
        std::fs::create_dir_all(have.parent().unwrap()).unwrap();
        std::fs::write(&have, "").unwrap();
        let mut omitted = dep("org.x:old:jar:0.9", vec![]);
        omitted.omitted = Some(super::super::Omission::Conflict);
        let trees = vec![
            (
                "demo:app".to_owned(),
                vec![
                    dep("org.have:have:jar:1.0", vec![dep("org.x:child:jar:2.0", vec![])]),
                    dep("demo:lib:jar:1", vec![]),
                    dep("org.x:tests:test-jar:3.0:test", vec![]),
                    dep("org.x:sys:jar:1.0:system", vec![]),
                    dep("org.x:bom:pom:1.0", vec![]),
                    omitted,
                ],
            ),
            ("demo:lib".to_owned(), vec![dep("org.x:child:jar:2.0", vec![])]),
        ];
        let missing = missing_jars(repo.path(), &trees);
        let coords: Vec<String> = missing.iter().map(MissingJar::coordinate).collect();
        // Sibling module, system scope, pom type, omitted occurrence and present jar left out; once each.
        assert_eq!(coords, ["org.x:child:jar:2.0", "org.x:tests:jar:tests:3.0"]);
        assert_eq!(missing[1].path, repo.path().join("org/x/tests/3.0/tests-3.0-tests.jar"));
    }

    #[test]
    fn copies_each_repository_once_from_the_effective_poms() {
        let a = "<projects><project><repositories><repository><id>nexus</id><url>https://n/r</url>\
                 <snapshots><enabled>false</enabled></snapshots></repository></repositories></project>\
                 <project><repositories><repository><id>nexus</id><url>https://n/r</url></repository></repositories></project></projects>";
        let b = "<project><repositories><repository><id>central</id><url>https://c</url></repository></repositories></project>";
        assert_eq!(
            repositories(&[a.to_owned(), b.to_owned()]),
            "<repository><id>nexus</id><url>https://n/r</url><snapshots><enabled>false</enabled></snapshots></repository>\
             <repository><id>central</id><url>https://c</url></repository>"
        );
    }

    #[test]
    fn the_fetch_project_asks_for_each_jar_alone() {
        let jar = MissingJar {
            group: "org.x".into(),
            artifact: "tests".into(),
            version: "3.0".into(),
            kind: "test-jar".into(),
            classifier: Some("tests".into()),
            path: PathBuf::new(),
        };
        let pom = fetch_pom(&[jar], "<repository><id>r</id><url>file:///r</url></repository>");
        assert!(pom.contains("<repositories><repository><id>r</id>"), "{pom}");
        assert!(pom.contains("<artifactId>tests</artifactId><version>3.0</version><type>test-jar</type><classifier>tests</classifier><exclusions>"), "{pom}");
        assert!(xml::parse(&pom).is_some());
    }

    #[test]
    fn reports_each_jar_with_the_reasons_maven_gave() {
        let jar = |a: &str| MissingJar {
            group: "verify".into(),
            artifact: a.into(),
            version: "2.0".into(),
            kind: "jar".into(),
            classifier: None,
            path: PathBuf::new(),
        };
        let output = "[ERROR] \tCould not find artifact verify:other:jar:2.0.1 in nexus (https://n/r)\n\
                      [ERROR] dependency: verify:gone:jar:2.0 (compile)\n\
                      [ERROR] \tCould not find artifact verify:gone:jar:2.0 in nexus (https://n/r)\n\
                      [ERROR] -> [Help 1]\n";
        assert_eq!(report(&[], output, "x"), None);
        assert_eq!(
            report(&[jar("gone"), jar("other")], output, "Could not resolve dependencies").unwrap(),
            "Could not download verify:gone:jar:2.0, verify:other:jar:2.0\n\
             verify:gone:jar:2.0\n  Could not find artifact verify:gone:jar:2.0 in nexus (https://n/r)\n\
             verify:other:jar:2.0: Could not resolve dependencies"
        );
    }
}
