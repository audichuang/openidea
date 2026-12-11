//! Window grouping is independent of a window's project or workspace.
use ide_core::{IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Selects every open project window eligible to merge with `caller`.
/// `is_project` returns `true` for open local or remote project windows and `false` for
/// non-project windows (welcome screen, LightEdit).
pub fn merge_candidates(windows: &[String], caller: &str, is_project: impl Fn(&str) -> bool) -> Vec<String> {
    if !is_project(caller) {
        return Vec::new();
    }
    windows.iter().filter(|label| is_project(label)).cloned().collect()
}

/// Chooses the existing project window a new (or ungrouped) project window should join as a tab
/// when `general.openProjectIn == "tab"`: prefers `preferred`, else the first eligible
/// project window in `windows`, skipping `exclude` (when joining an already-existing window).
pub fn merge_anchor(
    windows: &[String],
    preferred: Option<&str>,
    exclude: Option<&str>,
    is_project: impl Fn(&str) -> bool,
) -> Option<String> {
    let eligible = |label: &str| exclude != Some(label) && is_project(label);
    if let Some(label) = preferred.filter(|label| eligible(label)) {
        return Some(label.to_owned());
    }
    windows.iter().find(|label| eligible(label)).cloned()
}

/// Restored groups to create from reopened window labels (`(members, selected)` per saved entry).
/// When `merge_all` is true (`general.openProjectIn == "tab"`), every restored project window
/// (and `caller`, when it opened a project outside the saved session) is combined into one group.
pub fn plan_restore(restored: &[(Vec<String>, Option<String>)], caller: &str, merge_all: bool) -> Vec<WindowGroup> {
    if !merge_all {
        return restored
            .iter()
            .filter(|(labels, _)| labels.len() > 1)
            .map(|(labels, selected)| {
                let selected =
                    selected.as_ref().filter(|s| labels.contains(s)).cloned().unwrap_or_else(|| labels[0].clone());
                WindowGroup { members: labels.clone(), selected }
            })
            .collect();
    }
    let mut members = Vec::new();
    let mut selected = None;
    for (labels, group_selected) in restored {
        if selected.is_none() && labels.iter().any(|l| l == caller) {
            selected = group_selected.as_ref().filter(|s| labels.contains(s)).cloned();
        }
        for label in labels {
            if !members.contains(label) {
                members.push(label.clone());
            }
        }
    }
    if !members.is_empty() && !members.iter().any(|l| l == caller) {
        members.insert(0, caller.to_owned());
        selected = Some(caller.to_owned());
    }
    if members.len() < 2 {
        return Vec::new();
    }
    let selected = selected
        .filter(|s| members.contains(s))
        .unwrap_or_else(|| if members.iter().any(|l| l == caller) { caller.to_owned() } else { members[0].clone() });
    vec![WindowGroup { members, selected }]
}

/// Platform adapters supply the system's tab preference and active project state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabbingPreference {
    Always,
    InFullScreen,
    Manually,
}

pub fn should_group_new_project(
    preference: TabbingPreference,
    fullscreen: bool,
    active_project: bool,
    light_edit: bool,
) -> bool {
    active_project
        && !light_edit
        && match preference {
            TabbingPreference::Always => true,
            TabbingPreference::InFullScreen => fullscreen,
            TabbingPreference::Manually => false,
        }
}

/// Why windows cannot join a native tab group now (macOS), given whether the group is entering or
/// leaving fullscreen and, for each window that must join, whether it is in a fullscreen Space of
/// its own and whether it is entering or leaving fullscreen. With no window to join, nothing is
/// blocked: switching tabs never waits on a transition.
pub fn tab_join_blocker(group_moving: bool, joining: impl IntoIterator<Item = (bool, bool)>) -> Option<&'static str> {
    let mut joining = joining.into_iter().peekable();
    joining.peek()?;
    let (fullscreen, moving) = joining.fold((false, group_moving), |(f, m), (fs, mv)| (f || fs, m || mv));
    if moving {
        Some("A project window is entering or leaving full screen. Try again when it has.")
    } else if fullscreen {
        Some("Another project window is in its own full screen space. Exit full screen there first.")
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowGroup {
    pub members: Vec<String>,
    pub selected: String,
}

#[derive(Debug, Default)]
pub struct WindowGroups {
    groups: Vec<WindowGroup>,
}

impl WindowGroups {
    pub fn group(&self, member: &str) -> Option<&WindowGroup> {
        self.groups.iter().find(|g| g.members.iter().any(|m| m == member))
    }

    pub fn in_same_group(&self, a: &str, b: &str) -> bool {
        self.group(a).is_some_and(|g| g.members.iter().any(|m| m == b))
    }

    pub fn groups(&self) -> &[WindowGroup] {
        &self.groups
    }

    pub fn merge(&mut self, members: Vec<String>, selected: &str) -> IdeResult<()> {
        let mut unique = Vec::new();
        for member in members {
            if !unique.contains(&member) {
                unique.push(member);
            }
        }
        if unique.len() < 2 || !unique.iter().any(|m| m == selected) {
            return Err(IdeError::invalid("Open at least two project windows to create a window group"));
        }
        for member in &unique {
            self.detach(member);
        }
        self.groups.push(WindowGroup { members: unique, selected: selected.to_owned() });
        Ok(())
    }

    /// Adds a window to the anchor's group without merging unrelated groups.
    pub fn join(&mut self, anchor: &str, member: &str) -> IdeResult<()> {
        let mut members = self.group(anchor).map(|g| g.members.clone()).unwrap_or_else(|| vec![anchor.to_owned()]);
        members.push(member.to_owned());
        self.merge(members, anchor)
    }

    pub fn select(&mut self, caller: &str, target: &str) -> IdeResult<WindowGroup> {
        let group = self
            .groups
            .iter_mut()
            .find(|g| g.members.iter().any(|m| m == caller))
            .ok_or_else(|| IdeError::not_found("This window is not grouped"))?;
        if !group.members.iter().any(|m| m == target) {
            return Err(IdeError::invalid("The window is not in this group"));
        }
        let before = group.clone();
        group.selected = target.to_owned();
        Ok(before)
    }

    /// The system showed `member`'s tab itself (the macOS Window menu): it becomes the selection.
    /// Whether the selection changed.
    pub fn shown(&mut self, member: &str) -> bool {
        let Some(group) = self.groups.iter_mut().find(|g| g.members.iter().any(|m| m == member)) else {
            return false;
        };
        if group.selected == member {
            return false;
        }
        group.selected = member.to_owned();
        true
    }

    /// The member `detach(member)` will make active: the selection, or the selected member's neighbour.
    pub fn successor(&self, member: &str) -> Option<String> {
        let group = self.group(member)?;
        if group.selected != member {
            return Some(group.selected.clone());
        }
        let index = group.members.iter().position(|m| m == member)?;
        let next = if index + 1 < group.members.len() { index + 1 } else { index.checked_sub(1)? };
        Some(group.members[next].clone())
    }

    /// Returns the remaining active member, including when the last pair dissolves.
    pub fn detach(&mut self, member: &str) -> Option<String> {
        let selected = self.successor(member)?;
        let i = self.groups.iter().position(|g| g.members.iter().any(|m| m == member))?;
        let group = &mut self.groups[i];
        group.members.retain(|m| m != member);
        group.selected = selected.clone();
        if group.members.len() < 2 {
            self.groups.remove(i);
        }
        Some(selected)
    }

    pub fn reorder(&mut self, caller: &str, members: Vec<String>) -> IdeResult<()> {
        let group = self
            .groups
            .iter_mut()
            .find(|g| g.members.iter().any(|m| m == caller))
            .ok_or_else(|| IdeError::not_found("This window is not grouped"))?;
        let mut expected = group.members.clone();
        let mut actual = members.clone();
        expected.sort();
        actual.sort();
        if expected != actual {
            return Err(IdeError::invalid("Reordering must preserve every window exactly once"));
        }
        group.members = members;
        Ok(())
    }
}

/// A window group as saved between launches: its projects in tab order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedGroup {
    pub projects: Vec<PathBuf>,
    pub selected: usize,
    /// The group was in a fullscreen Space (files saved before this field: not).
    #[serde(default)]
    pub fullscreen: bool,
}

/// A saved group to reopen: the projects that still exist, in tab order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedGroup {
    pub projects: Vec<PathBuf>,
    pub selected: usize,
    pub fullscreen: bool,
    /// Holds `main`'s project, which anchors the group.
    pub main: bool,
}

impl PlannedGroup {
    /// Fewer than two projects left: they reopen as a plain window, not a group.
    pub fn grouped(&self) -> bool {
        self.projects.len() > 1
    }

    /// Once reopened as a group: `Some(on)` to enter (`true`) or leave (`false`) fullscreen,
    /// `None` to keep it as it is. `main_fullscreen`: whether `main` is in fullscreen now. The
    /// saved group decides, also for `main`'s group: `main` reopened in the fullscreen state it
    /// last recorded, which may be stale or about a project of another group.
    pub fn fullscreen_change(&self, main_fullscreen: bool) -> Option<bool> {
        // The other groups open in new windows, never in fullscreen.
        let now = self.main && main_fullscreen;
        (self.fullscreen != now).then_some(self.fullscreen)
    }
}

/// Which saved groups to reopen and with which projects. Projects that no longer exist (`exists`)
/// or already belong to an earlier group are left out; the group holding `main_root` comes first.
pub fn restore_plan(
    saved: &[SavedGroup],
    main_root: Option<&Path>,
    exists: impl Fn(&Path) -> bool,
) -> Vec<PlannedGroup> {
    let mut taken: Vec<&Path> = Vec::new();
    let mut plan = Vec::new();
    for group in saved {
        let mut projects = Vec::new();
        for path in &group.projects {
            let main = main_root == Some(path.as_path());
            if !taken.contains(&path.as_path()) && (main || exists(path)) {
                taken.push(path);
                projects.push(path.clone());
            }
        }
        if projects.is_empty() {
            continue;
        }
        let selected = group.projects.get(group.selected).and_then(|s| projects.iter().position(|p| p == s));
        let main = main_root.and_then(|root| projects.iter().position(|p| p == root));
        plan.push(PlannedGroup {
            selected: selected.or(main).unwrap_or(0),
            projects,
            fullscreen: group.fullscreen,
            main: main.is_some(),
        });
    }
    plan.sort_by_key(|g| !g.main);
    plan
}

/// `plan` as one group, for `general.openProjectIn == "tab"`: every reopened project window
/// shares one tab group, as upstream's [`plan_restore`] merges them. `main_root` leads the group
/// when no saved group holds it. The group takes the fullscreen state `main`'s saved group had;
/// `main` saved on its own, or in no group, stays as it is (`main_fullscreen`).
pub fn merged_restore_plan(
    plan: Vec<PlannedGroup>,
    main_root: Option<&Path>,
    main_fullscreen: bool,
) -> Vec<PlannedGroup> {
    let Some(first) = plan.first() else { return plan };
    let fullscreen = match (first.main, main_root) {
        (true, _) if first.grouped() => first.fullscreen,
        (true, _) | (false, Some(_)) => main_fullscreen,
        (false, None) => first.fullscreen,
    };
    let (mut selected, mut main) = (first.selected, first.main);
    let mut projects: Vec<PathBuf> = plan.into_iter().flat_map(|group| group.projects).collect();
    if !main && let Some(root) = main_root {
        projects.insert(0, root.to_path_buf());
        (selected, main) = (0, true);
    }
    vec![PlannedGroup { projects, selected, fullscreen, main }]
}

/// What to save: `current` (the open groups), plus each group of `not_reopened` that shares no
/// project with an open one, so a quit or a save part way through startup, or a group that failed
/// to reopen, doesn't drop saved groups. `not_reopened`: the saved groups until the restore has
/// run, then the ones it failed to reopen.
pub fn groups_to_save(current: Vec<SavedGroup>, not_reopened: Vec<SavedGroup>) -> Vec<SavedGroup> {
    let open = |path: &PathBuf| current.iter().any(|g| g.projects.contains(path));
    let kept: Vec<_> = not_reopened.into_iter().filter(|g| !g.projects.iter().any(open)).collect();
    current.into_iter().chain(kept).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_the_system_shows_becomes_the_selection() {
        let mut groups = WindowGroups::default();
        groups.merge(members(&["a", "b", "c"]), "a").unwrap();
        assert!(groups.shown("c"));
        assert_eq!(groups.group("a").unwrap().selected, "c");
        assert!(!groups.shown("c"));
        assert!(!groups.shown("other"));
    }

    #[test]
    fn new_project_grouping_follows_system_preference_and_excludes_light_edit() {
        for preference in [TabbingPreference::Always, TabbingPreference::InFullScreen, TabbingPreference::Manually] {
            for fullscreen in [false, true] {
                for active_project in [false, true] {
                    for light_edit in [false, true] {
                        let expected = matches!(
                            (preference, fullscreen, active_project, light_edit),
                            (TabbingPreference::Always, _, true, false)
                                | (TabbingPreference::InFullScreen, true, true, false)
                        );
                        assert_eq!(
                            should_group_new_project(preference, fullscreen, active_project, light_edit),
                            expected,
                            "{preference:?}, fullscreen={fullscreen}, active={active_project}, light={light_edit}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tab_join_waits_for_transitions_and_other_fullscreen_spaces() {
        // Switching tabs adds no window: never blocked, even mid transition.
        assert_eq!(tab_join_blocker(true, []), None);
        assert_eq!(tab_join_blocker(false, [(false, false)]), None);
        assert!(tab_join_blocker(true, [(false, false)]).is_some());
        assert!(tab_join_blocker(false, [(false, false), (false, true)]).is_some());
        assert!(tab_join_blocker(false, [(true, false)]).is_some());
    }
    fn members(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).into()).collect()
    }

    #[test]
    fn joining_new_windows_preserves_the_active_group_and_other_groups() {
        let mut groups = WindowGroups::default();
        groups.merge(members(&["other-a", "other-b"]), "other-b").unwrap();
        groups.join("a", "b").unwrap();
        assert_eq!(groups.group("a").unwrap().members, members(&["a", "b"]));
        let before = groups.select("a", "b").unwrap();
        assert_eq!(before.selected, "a");
        groups.join("b", "c").unwrap();
        let before = groups.select("b", "c").unwrap();
        assert_eq!(before.selected, "b");
        assert_eq!(groups.group("c").unwrap().members, members(&["a", "b", "c"]));
        assert_eq!(groups.group("c").unwrap().selected, "c");
        assert_eq!(groups.group("other-a").unwrap().members, members(&["other-a", "other-b"]));
        assert_eq!(groups.group("other-a").unwrap().selected, "other-b");
    }

    #[test]
    fn selecting_and_detaching_preserve_the_other_sessions() {
        let mut groups = WindowGroups::default();
        groups.merge(members(&["a", "b", "c"]), "b").unwrap();
        assert!(groups.select("a", "unrelated").is_err());
        groups.select("a", "c").unwrap();
        assert_eq!(groups.detach("c"), Some("b".into()));
        assert_eq!(groups.group("a").unwrap().members, members(&["a", "b"]));
        assert_eq!(groups.detach("b"), Some("a".into()));
        assert!(groups.group("a").is_none());
    }

    #[test]
    fn the_successor_is_the_member_detach_selects() {
        let mut groups = WindowGroups::default();
        groups.merge(members(&["a", "b", "c"]), "b").unwrap();
        assert_eq!(groups.successor("a"), Some("b".into()));
        assert_eq!(groups.successor("b"), Some("c".into()));
        groups.select("a", "c").unwrap();
        assert_eq!(groups.successor("c"), Some("b".into()));
        assert_eq!(groups.successor("unrelated"), None);
        assert_eq!(groups.detach("c"), Some("b".into()));
        assert_eq!(groups.group("a").unwrap().selected, "b");
    }

    #[test]
    fn merging_groups_and_reordering_keep_unique_members() {
        let mut groups = WindowGroups::default();
        groups.merge(members(&["a", "b"]), "a").unwrap();
        groups.merge(members(&["c", "d"]), "c").unwrap();
        groups.merge(members(&["a", "b", "c", "d", "a"]), "a").unwrap();
        assert_eq!(groups.groups().len(), 1);
        assert!(groups.reorder("a", members(&["a", "a", "c", "d"])).is_err());
        groups.reorder("a", members(&["d", "c", "b", "a"])).unwrap();
        assert_eq!(groups.group("a").unwrap().members[0], "d");
    }

    fn paths(values: &[&str]) -> Vec<PathBuf> {
        values.iter().map(PathBuf::from).collect()
    }

    fn saved(projects: &[&str], selected: usize, fullscreen: bool) -> SavedGroup {
        SavedGroup { projects: paths(projects), selected, fullscreen }
    }

    #[test]
    fn restore_plan_reopens_every_group_with_main_first() {
        let groups = [saved(&["/delta", "/epsilon"], 1, true), saved(&["/alpha", "/beta", "/gamma"], 2, false)];
        let plan = restore_plan(&groups, Some(Path::new("/beta")), |_| true);
        assert_eq!(
            plan,
            vec![
                PlannedGroup {
                    projects: paths(&["/alpha", "/beta", "/gamma"]),
                    selected: 2,
                    fullscreen: false,
                    main: true
                },
                PlannedGroup { projects: paths(&["/delta", "/epsilon"]), selected: 1, fullscreen: true, main: false },
            ]
        );
        assert!(plan.iter().all(PlannedGroup::grouped));
        // `main` showing a project of no saved group: every group still reopens.
        let plan = restore_plan(&groups, Some(Path::new("/other")), |_| true);
        assert_eq!(plan.len(), 2);
        assert!(plan.iter().all(|g| !g.main));
    }

    #[test]
    fn merged_restore_plan_puts_every_group_into_mains() {
        let groups = [
            saved(&["/delta", "/epsilon"], 1, true),
            saved(&["/alpha", "/beta"], 1, false),
            saved(&["/solo"], 0, false),
        ];
        let merged = |main: Option<&str>| {
            let main = main.map(Path::new);
            merged_restore_plan(restore_plan(&groups, main, |_| true), main, true)
        };
        // `main`'s group leads and keeps its selection and fullscreen state.
        assert_eq!(
            merged(Some("/beta")),
            vec![PlannedGroup {
                projects: paths(&["/alpha", "/beta", "/delta", "/epsilon", "/solo"]),
                selected: 1,
                fullscreen: false,
                main: true
            }]
        );
        // `main` showing a project of no saved group joins in front and stays shown.
        let plan = merged(Some("/other"));
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].projects, paths(&["/other", "/delta", "/epsilon", "/alpha", "/beta", "/solo"]));
        assert_eq!((plan[0].selected, plan[0].main), (0, true));
        // `main` saved on its own or in no group stays in the fullscreen state it has.
        assert!(plan[0].fullscreen);
        assert!(merged(Some("/solo"))[0].fullscreen);
        // `main` on Welcome: the saved windows still share one group, in the first one's state.
        let plan = merged(None);
        assert_eq!((plan.len(), plan[0].projects.len(), plan[0].main), (1, 5, false));
        assert!(plan[0].fullscreen);
        assert!(merged_restore_plan(Vec::new(), Some(Path::new("/other")), false).is_empty());
    }

    #[test]
    fn mains_group_takes_its_saved_fullscreen_not_mains_own() {
        let group = |fullscreen, main| PlannedGroup { projects: paths(&["/a", "/b"]), selected: 0, fullscreen, main };
        // `main` reopened windowed (`main-window-fullscreen.json` stale or about another project).
        assert_eq!(group(true, true).fullscreen_change(false), Some(true));
        // `main` reopened in fullscreen, but its group was saved out of fullscreen.
        assert_eq!(group(false, true).fullscreen_change(true), Some(false));
        assert_eq!(group(true, true).fullscreen_change(true), None);
        assert_eq!(group(false, true).fullscreen_change(false), None);
        // The other groups open in new windows, whatever `main` is in.
        for main_fullscreen in [false, true] {
            assert_eq!(group(true, false).fullscreen_change(main_fullscreen), Some(true));
            assert_eq!(group(false, false).fullscreen_change(main_fullscreen), None);
        }
    }

    #[test]
    fn restore_plan_skips_missing_projects_and_keeps_a_lone_survivor_ungrouped() {
        let groups = [
            saved(&["/alpha", "/beta", "/gamma"], 1, false),
            saved(&["/delta", "/gone"], 1, true),
            saved(&["/gone", "/also-gone"], 0, false),
        ];
        let exists = |p: &Path| !p.starts_with("/gone") && !p.starts_with("/also-gone") && p != Path::new("/beta");
        let plan = restore_plan(&groups, Some(Path::new("/alpha")), exists);
        assert_eq!(plan.len(), 2);
        // The selected project is gone: `main`'s tab is shown instead.
        assert_eq!(plan[0].projects, paths(&["/alpha", "/gamma"]));
        assert_eq!(plan[0].selected, 0);
        assert!(plan[0].grouped());
        assert_eq!(plan[1].projects, paths(&["/delta"]));
        assert_eq!(plan[1].selected, 0);
        assert!(!plan[1].grouped());
    }

    #[test]
    fn restore_plan_reopens_a_project_saved_in_two_groups_once() {
        let groups = [saved(&["/a", "/b"], 0, false), saved(&["/b", "/c", "/d"], 0, false)];
        let plan = restore_plan(&groups, None, |_| true);
        assert_eq!(plan[0].projects, paths(&["/a", "/b"]));
        assert_eq!(plan[1].projects, paths(&["/c", "/d"]));
        assert_eq!(plan[1].selected, 0);
    }

    #[test]
    fn saved_groups_without_fullscreen_read_as_not_fullscreen() {
        let groups: Vec<SavedGroup> = serde_json::from_str(r#"[{"projects":["/a","/b"],"selected":1}]"#).unwrap();
        assert_eq!(groups, vec![saved(&["/a", "/b"], 1, false)]);
        let json = serde_json::to_string(&saved(&["/a", "/b"], 0, true)).unwrap();
        assert_eq!(serde_json::from_str::<SavedGroup>(&json).unwrap(), saved(&["/a", "/b"], 0, true));
    }

    #[test]
    fn saving_before_the_restore_keeps_the_groups_not_reopened_yet() {
        let on_disk = vec![saved(&["/alpha", "/beta"], 0, false), saved(&["/delta", "/epsilon"], 1, true)];
        // Only the first group has been reopened (with its tabs reordered).
        let current = vec![saved(&["/beta", "/alpha"], 1, false)];
        assert_eq!(
            groups_to_save(current.clone(), on_disk),
            vec![saved(&["/beta", "/alpha"], 1, false), saved(&["/delta", "/epsilon"], 1, true)]
        );
        // Once every group has been reopened, the open groups are the whole truth.
        assert_eq!(groups_to_save(current.clone(), Vec::new()), current);
        // A saved group sharing a project with an open one was reopened (perhaps changed).
        let on_disk = vec![saved(&["/beta", "/gamma"], 0, false)];
        assert_eq!(groups_to_save(current.clone(), on_disk), current);
    }

    #[test]
    fn saving_after_the_restore_keeps_the_groups_that_failed_to_reopen() {
        let current = vec![saved(&["/alpha", "/beta"], 0, false)];
        let failed = vec![saved(&["/delta", "/epsilon"], 1, true), saved(&["/beta", "/gamma"], 0, false)];
        // A failed group sharing a project with an open one was opened again since.
        assert_eq!(
            groups_to_save(current.clone(), failed),
            vec![saved(&["/alpha", "/beta"], 0, false), saved(&["/delta", "/epsilon"], 1, true)]
        );
    }

    #[test]
    fn merge_candidates_includes_local_and_remote_project_windows() {
        let windows = members(&["local-1", "local-2", "ssh-a-1", "ssh-b-1", "welcome", "light"]);
        let is_project = |label: &str| matches!(label, "local-1" | "local-2" | "ssh-a-1" | "ssh-b-1");

        assert_eq!(
            merge_candidates(&windows, "local-1", is_project),
            members(&["local-1", "local-2", "ssh-a-1", "ssh-b-1"])
        );
        assert_eq!(
            merge_candidates(&windows, "ssh-a-1", is_project),
            members(&["local-1", "local-2", "ssh-a-1", "ssh-b-1"])
        );
        assert!(merge_candidates(&windows, "welcome", is_project).is_empty());
        assert!(merge_candidates(&windows, "light", is_project).is_empty());
    }

    #[test]
    fn merge_anchor_prefers_active_project_and_falls_back_to_any_other_project() {
        let windows = members(&["welcome", "main", "project-1", "light"]);
        let is_project = |label: &str| matches!(label, "main" | "project-1");

        assert_eq!(merge_anchor(&windows, Some("project-1"), None, is_project), Some("project-1".into()));
        assert_eq!(merge_anchor(&windows, Some("welcome"), None, is_project), Some("main".into()));
        assert_eq!(merge_anchor(&windows, Some("main"), Some("main"), is_project), Some("project-1".into()));
        assert_eq!(merge_anchor(&windows, Some("main"), Some("project-1"), is_project), Some("main".into()));
        assert_eq!(merge_anchor(&members(&["main"]), Some("main"), Some("main"), |l| l == "main"), None);
        assert_eq!(merge_anchor(&members(&["welcome", "light"]), Some("welcome"), None, |_| false), None);
    }

    #[test]
    fn in_same_group_tracks_membership() {
        let mut groups = WindowGroups::default();
        groups.merge(members(&["a", "b"]), "a").unwrap();
        assert!(groups.in_same_group("a", "b"));
        assert!(!groups.in_same_group("a", "c"));
        assert!(!groups.in_same_group("c", "d"));
    }

    #[test]
    fn plan_restore_preserves_saved_windows_or_merges_all_when_open_in_tab() {
        // Cold start with three saved standalone windows (`main` + two others).
        let standalone = vec![
            (members(&["main"]), Some("main".into())),
            (members(&["project-1"]), Some("project-1".into())),
            (members(&["project-2"]), Some("project-2".into())),
        ];
        assert!(plan_restore(&standalone, "main", false).is_empty());
        assert_eq!(
            plan_restore(&standalone, "main", true),
            vec![WindowGroup { members: members(&["main", "project-1", "project-2"]), selected: "main".into() }]
        );

        // Cold start with two saved groups plus a standalone window keeps `main`'s saved selection.
        let mixed = vec![
            (members(&["main", "project-1"]), Some("project-1".into())),
            (members(&["project-2", "project-3"]), Some("project-3".into())),
            (members(&["project-4"]), Some("project-4".into())),
        ];
        assert_eq!(
            plan_restore(&mixed, "main", false),
            vec![
                WindowGroup { members: members(&["main", "project-1"]), selected: "project-1".into() },
                WindowGroup { members: members(&["project-2", "project-3"]), selected: "project-3".into() },
            ]
        );
        assert_eq!(
            plan_restore(&mixed, "main", true),
            vec![WindowGroup {
                members: members(&["main", "project-1", "project-2", "project-3", "project-4"]),
                selected: "project-1".into(),
            }]
        );

        // Cold start where `main` opened a project outside the saved session includes and selects `main`.
        let outside = vec![(members(&["project-1"]), Some("project-1".into()))];
        assert!(plan_restore(&outside, "main", false).is_empty());
        assert_eq!(
            plan_restore(&outside, "main", true),
            vec![WindowGroup { members: members(&["main", "project-1"]), selected: "main".into() }]
        );
    }
}
