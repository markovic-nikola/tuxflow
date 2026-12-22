use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::persist::{Baseline, config_file, read_toml, save_merged};
use crate::config::schedule::{on_host, remote_key, split_remote_key};
use crate::config::schema::ProcessConfig;
use crate::host::{HostProject, HostState, Mirror, Op};

/// Keys moved to `config::state`, dropped from the file on save.
const RETIRED_KEYS: &[&str] = &["last_used"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SavedProjects {
    #[serde(default)]
    pub directories: Vec<String>,
    #[serde(default)]
    pub icons: BTreeMap<String, String>,
    #[serde(default)]
    pub names: BTreeMap<String, String>,
    #[serde(default)]
    pub process_order: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub deleted_processes: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub custom_commands: BTreeMap<String, Vec<ProcessConfig>>,
    /// Names stack detection had ALREADY offered when the project was first
    /// loaded — the baseline [`Self::withhold_new_detections`] judges a
    /// later detection against. No entry = not baselined yet.
    #[serde(default)]
    pub known_detected: BTreeMap<String, Vec<String>>,
    /// Sidebar group open/closed per project key. Absent = open. Synced on
    /// purpose: both machines work the same projects, so switching desks
    /// should land on the same sidebar — and unlike `last_used` it only
    /// moves on a deliberate click.
    #[serde(default)]
    pub expanded: BTreeMap<String, bool>,
    /// Where `last_used` lived before it moved to the machine-local state
    /// file (core's `config::state::LocalState`). Read once to seed that
    /// file, never written back — it moved on every start. Read through
    /// [`Self::legacy_last_used`].
    #[serde(rename = "last_used", default, skip_serializing)]
    legacy_last_used: BTreeMap<String, u64>,
    /// The file every mutation writes back to, stamped by [`Self::load_from`].
    /// `None` — which is what `default()` gives — means **nowhere**; see
    /// [`Self::save`] for why that is the safe default rather than the real
    /// config path.
    ///
    /// Skipped by serde: it is plumbing, not data. It also sits last on
    /// purpose — TOML puts every plain value before the first table, so a
    /// serialized path down here would fail to encode rather than quietly
    /// appear in the user's file.
    #[serde(skip)]
    path: Option<PathBuf>,
    /// The file as this instance loaded it — saves apply only what changed
    /// since (see `persist::save_merged`), so edits synced in from another
    /// machine survive.
    #[serde(skip)]
    baseline: Baseline,
    /// Hosts that keep their projects' definitions, by the alias in their
    /// keys (design/host-owned-state.md). A key on one of them reads from
    /// and writes to the host, and this file's own entries for it leave
    /// once the host has them ([`Self::retire_copies`]). Only
    /// `directories` and `expanded` — how THIS desktop arranges its
    /// sidebar — stay here for every project.
    #[serde(skip)]
    hosts: BTreeMap<String, HostProjects>,
}

/// One host's projects as this desktop sees them ([`Mirror`]).
#[derive(Debug, Clone, Default)]
struct HostProjects {
    mirror: Mirror,
    /// The mirror's view by directory, icons as this desktop's
    /// `ssh://host/path` refs.
    view: BTreeMap<String, HostProject>,
    /// This desktop's import was refused (the link dropped): the next
    /// connect sends it again, and until then this file's copies are the
    /// only ones.
    import_due: bool,
}

impl HostProjects {
    fn importing(&self) -> bool {
        self.mirror
            .pending()
            .any(|op| matches!(op, Op::ImportProjects { .. }))
    }

    fn rebuild(&mut self, host: &str) {
        self.view = self
            .mirror
            .view()
            .projects
            .into_iter()
            .map(|(dir, mut project)| {
                project.icon = project.icon.map(|path| remote_key(host, &path));
                (dir, project)
            })
            .collect();
    }
}

impl SavedProjects {
    fn config_path() -> PathBuf {
        config_file("projects.toml")
    }

    pub fn load() -> Self {
        Self::load_from(Self::config_path())
    }

    /// Load from an explicit file, and bind every later mutation to it.
    ///
    /// This is the seam `load()` is built on, and the ONLY way a test should
    /// obtain a `SavedProjects` it intends to mutate: the setters all persist
    /// (see [`Self::save`]), so one built any other way either writes nothing
    /// or — before this existed — wrote the developer's real workspace. The
    /// file need not exist yet; a missing one loads as empty, exactly as the
    /// app's first run does.
    pub fn load_from(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut saved = Self::read(&path);
        saved.baseline = Baseline::of(&saved);
        saved.path = Some(path);
        saved
    }

    /// Parse the file, or an empty set if it is absent, unreadable or
    /// malformed. Leaves `path` unset — [`Self::load_from`] stamps it.
    fn read(path: &Path) -> Self {
        read_toml(path, "saved projects").unwrap_or_default()
    }

    /// Persist to the file this was loaded from. Called by every setter, so
    /// callers rarely need it directly.
    ///
    /// A `SavedProjects` with no file behind it writes **nothing**. That is
    /// the entire point of the `Option`: `default()` is what tests reach for,
    /// and defaulting it to the real config path meant a test calling any
    /// setter replaced a 33-project workspace with its own empty struct —
    /// which happened twice. Making the accidental case inert costs nothing,
    /// because the app always arrives through `load()`.
    pub fn save(&mut self) {
        let Some(path) = self.path.clone() else {
            log::error!(
                "SavedProjects::save() on an unbound instance — ignored. \
                 Use load() in the app, or load_from(tmp) in tests."
            );
            return;
        };
        let mut baseline = std::mem::take(&mut self.baseline);
        save_merged(self, &mut baseline, &path, "saved projects", RETIRED_KEYS);
        self.baseline = baseline;
    }

    /// Add `dir` just below the last of `above` in the manual order, or at
    /// the top when none of them is listed. A new project lands where it can
    /// be seen, not under the whole workspace.
    pub fn add(&mut self, dir: &str, above: &[String]) {
        if self.on_host(dir).is_some_and(|p| p.is_none()) {
            self.send(dir, |dir| Op::AddProject { dir });
        }
        if !self.directories.iter().any(|d| d == dir) {
            let at = self
                .directories
                .iter()
                .rposition(|d| above.contains(d))
                .map_or(0, |i| i + 1);
            self.directories.insert(at, dir.to_string());
            self.save();
        }
    }

    pub fn remove(&mut self, dir: &str) {
        self.directories.retain(|d| d != dir);
        self.expanded.remove(dir);
        if self.send(dir, |dir| Op::RemoveProject { dir }) {
            self.save();
            return;
        }
        self.icons.remove(dir);
        self.names.remove(dir);
        self.process_order.remove(dir);
        self.deleted_processes.remove(dir);
        self.custom_commands.remove(dir);
        self.known_detected.remove(dir);
        self.expanded.remove(dir);
        self.save();
    }

    pub fn set_icon(&mut self, dir: &str, icon_path: Option<String>) {
        if let Some((host, _)) = self.hosted(dir) {
            // The host keeps the file's path there; anything but a ref to
            // a file on that host means nothing to its other clients.
            let icon = match &icon_path {
                None => None,
                Some(saved) => match split_remote_key(saved) {
                    Some((h, path)) if h == host => Some(path.to_string()),
                    _ => {
                        log::warn!("not an icon on {host}: {saved}");
                        return;
                    }
                },
            };
            self.send(dir, |dir| Op::SetIcon { dir, icon });
            return;
        }
        match icon_path {
            Some(path) => {
                self.icons.insert(dir.to_string(), path);
            }
            None => {
                self.icons.remove(dir);
            }
        }
        self.save();
    }

    pub fn get_icon(&self, dir: &str) -> Option<&String> {
        match self.on_host(dir) {
            Some(project) => project?.icon.as_ref(),
            None => self.icons.get(dir),
        }
    }

    pub fn set_name(&mut self, dir: &str, name: &str) {
        let name = name.to_string();
        if self.send(dir, |dir| Op::SetName {
            dir,
            name: Some(name.clone()),
        }) {
            return;
        }
        self.names.insert(dir.to_string(), name);
        self.save();
    }

    pub fn get_name(&self, dir: &str) -> Option<&String> {
        match self.on_host(dir) {
            Some(project) => project?.name.as_ref(),
            None => self.names.get(dir),
        }
    }

    /// The `last_used` map an old file still carried, for seeding the
    /// machine-local state file once (core's `LocalState::from_legacy`).
    pub fn legacy_last_used(&self) -> &BTreeMap<String, u64> {
        &self.legacy_last_used
    }

    /// Record the sidebar's open/closed state for these projects, in one
    /// save. Only entries that differ from what is recorded (absent = open)
    /// are written, so passing every project after a click touches just
    /// the lines that click changed.
    pub fn record_expanded(&mut self, states: impl IntoIterator<Item = (String, bool)>) {
        let mut changed = false;
        for (dir, expanded) in states {
            if self.is_expanded(&dir).unwrap_or(true) != expanded {
                self.expanded.insert(dir, expanded);
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }

    pub fn is_expanded(&self, dir: &str) -> Option<bool> {
        self.expanded.get(dir).copied()
    }

    /// One-time move of the open/closed map back from the machine-local
    /// state file (it lived there 2026-09-24 → 2026-10-09). Only while this
    /// file has none: once one machine has written it, the synced copy
    /// wins and every other machine's local leftovers are dropped.
    pub fn adopt_expanded(&mut self, local: BTreeMap<String, bool>) {
        if !self.expanded.is_empty() {
            return;
        }
        let known: BTreeMap<String, bool> = local
            .into_iter()
            .filter(|(key, _)| self.directories.contains(key))
            .collect();
        if !known.is_empty() {
            self.expanded = known;
            self.save();
        }
    }

    pub fn reorder_to_match(&mut self, new_order: &[String]) {
        self.directories = new_order.to_vec();
        self.save();
    }

    pub fn set_process_order(&mut self, dir: &str, order: Vec<String>) {
        if self.hosted(dir).is_some() {
            self.send(dir, |dir| Op::SetProcessOrder { dir, order });
            return;
        }
        self.process_order.insert(dir.to_string(), order);
        self.save();
    }

    pub fn get_process_order(&self, dir: &str) -> Option<&Vec<String>> {
        match self.on_host(dir) {
            Some(project) => project?.process_order.as_ref(),
            None => self.process_order.get(dir),
        }
    }

    pub fn add_deleted_process(&mut self, dir: &str, process_name: &str) {
        if self.send(dir, |dir| Op::MarkDeleted {
            dir,
            process: process_name.to_string(),
        }) {
            return;
        }
        let list = self.deleted_processes.entry(dir.to_string()).or_default();
        if !list.iter().any(|n| n == process_name) {
            list.push(process_name.to_string());
            self.save();
        }
    }

    pub fn unmark_process_deleted(&mut self, dir: &str, process_name: &str) {
        if self.send(dir, |dir| Op::UnmarkDeleted {
            dir,
            process: process_name.to_string(),
        }) {
            return;
        }
        let mut changed = false;
        if let Some(list) = self.deleted_processes.get_mut(dir) {
            let before = list.len();
            list.retain(|n| n != process_name);
            if list.len() != before {
                changed = true;
            }
            if list.is_empty() {
                self.deleted_processes.remove(dir);
            }
        }
        if changed {
            self.save();
        }
    }

    pub fn has_deleted_processes(&self, dir: &str) -> bool {
        self.deleted_list(dir).is_some_and(|list| !list.is_empty())
    }

    pub fn is_process_deleted(&self, dir: &str, process_name: &str) -> bool {
        self.deleted_list(dir)
            .is_some_and(|list| list.iter().any(|n| n == process_name))
    }

    fn deleted_list(&self, dir: &str) -> Option<&Vec<String>> {
        match self.on_host(dir) {
            Some(project) => project.map(|p| &p.deleted_processes),
            None => self.deleted_processes.get(dir),
        }
    }

    /// Drop from a fresh DETECTION list whatever the project's baseline has
    /// never seen, so the sidebar changes only when the user changes it.
    ///
    /// Detection reads files the user keeps editing: a Makefile written
    /// after the project was added — with a hand-picked command list —
    /// came back on the next launch as nineteen uninvited `make …` rows.
    /// What is withheld is not lost: it stays in the detection pool, which
    /// is exactly what Edit Project lists under "Detected", one switch away.
    /// Enabling there persists a custom command, and those never pass
    /// through here. The first load of a project records the baseline (and
    /// withholds nothing); it never grows afterwards, or a withheld name
    /// would walk in on the launch after. Not for an authored `tuxflow.toml`
    /// list — that one IS the user's change.
    pub fn withhold_new_detections(&mut self, dir: &str, detected: &mut Vec<ProcessConfig>) {
        if let Some(project) = self.on_host(dir) {
            match project.and_then(|p| p.known_detected.as_ref()) {
                Some(known) => detected.retain(|c| known.contains(&c.name)),
                None => {
                    let names = detected.iter().map(|c| c.name.clone()).collect();
                    self.send(dir, |dir| Op::RecordBaseline { dir, names });
                }
            }
            return;
        }
        match self.known_detected.get(dir) {
            Some(known) => detected.retain(|c| known.contains(&c.name)),
            None => {
                let names = detected.iter().map(|c| c.name.clone()).collect();
                self.known_detected.insert(dir.to_string(), names);
                self.save();
            }
        }
    }

    pub fn add_custom_command(&mut self, dir: &str, config: ProcessConfig) {
        if self.hosted(dir).is_some() {
            self.send(dir, |dir| Op::PutCommand {
                dir,
                command: config,
            });
            return;
        }
        let list = self.custom_commands.entry(dir.to_string()).or_default();
        // Replace if same name exists, otherwise append
        if let Some(existing) = list.iter_mut().find(|c| c.name == config.name) {
            *existing = config;
        } else {
            list.push(config);
        }
        self.save();
    }

    pub fn get_custom_commands(&self, dir: &str) -> Option<&Vec<ProcessConfig>> {
        match self.on_host(dir) {
            Some(project) => project.map(|p| &p.custom_commands),
            None => self.custom_commands.get(dir),
        }
    }

    pub fn set_display_name(&mut self, dir: &str, process_name: &str, display_name: &str) {
        if self.send(dir, |dir| Op::SetDisplayName {
            dir,
            process: process_name.to_string(),
            display_name: display_name.to_string(),
        }) {
            return;
        }
        if let Some(list) = self.custom_commands.get_mut(dir)
            && let Some(cmd) = list.iter_mut().find(|c| c.name == process_name)
        {
            cmd.display_name = Some(display_name.to_string());
            self.save();
        }
    }

    pub fn remove_custom_command(&mut self, dir: &str, process_name: &str) {
        if self.send(dir, |dir| Op::RemoveCommand {
            dir,
            name: process_name.to_string(),
        }) {
            return;
        }
        if let Some(list) = self.custom_commands.get_mut(dir) {
            list.retain(|c| c.name != process_name);
            self.save();
        }
    }

    // ---- Hosts that keep their projects' definitions ----

    /// `(host, dir)` when `key`'s project is on a host that keeps them.
    fn hosted(&self, key: &str) -> Option<(String, String)> {
        let (host, dir) = split_remote_key(key)?;
        self.hosts
            .contains_key(host)
            .then(|| (host.to_string(), dir.to_string()))
    }

    /// `None` = not on such a host (read this file); `Some(None)` = on one
    /// that does not list it.
    fn on_host(&self, key: &str) -> Option<Option<&HostProject>> {
        let (host, dir) = split_remote_key(key)?;
        let projects = self.hosts.get(host)?;
        Some(projects.view.get(dir))
    }

    /// Queue the op `make` builds from `key`'s directory, if its project is
    /// on a host that keeps it; whether it was.
    fn send(&mut self, key: &str, make: impl FnOnce(String) -> Op) -> bool {
        let Some((host, dir)) = self.hosted(key) else {
            return false;
        };
        let projects = self.hosts.get_mut(&host).expect("hosted");
        projects.mirror.queue(make(dir));
        projects.rebuild(&host);
        true
    }

    /// Start reading `host`'s projects from its own file, as a connect
    /// found it. The first time (this desktop has never done so), this
    /// file's definitions for the host go with it: [`Op::ImportProjects`]
    /// adds the ones the host lacks and leaves the rest as the host has
    /// them. Sent again if the host never got it. Unconfirmed changes are
    /// kept.
    pub fn adopt_host(&mut self, host: &str, state: HostState) {
        let first = self.hosts.get(host).is_none_or(|p| p.import_due);
        let local = first.then(|| self.local_projects_for(host));
        let projects = self.hosts.entry(host.to_string()).or_default();
        projects.mirror.adopt(state);
        if let Some(local) = local {
            projects.import_due = false;
            projects
                .mirror
                .queue(Op::ImportProjects { projects: local });
        }
        projects.rebuild(host);
    }

    /// The copy kept from an earlier run, at startup: taken only if the
    /// host had the definitions by then, and never imports.
    pub fn adopt_cached(&mut self, host: &str, state: HostState) {
        if !state.projects_imported {
            return;
        }
        let projects = self.hosts.entry(host.to_string()).or_default();
        projects.mirror.adopt(state);
        projects.rebuild(host);
    }

    /// See `Schedule::host_answered`.
    pub fn host_answered(&mut self, host: &str, state: HostState, acked: Option<u64>) {
        if let Some(projects) = self.hosts.get_mut(host) {
            projects.mirror.answered(state, acked);
            projects.rebuild(host);
        }
    }

    /// See `Schedule::host_refused`.
    pub fn host_refused(&mut self, host: &str, through: u64) -> usize {
        let Some(projects) = self.hosts.get_mut(host) else {
            return 0;
        };
        let importing = projects.importing();
        let lost = projects.mirror.refused(through);
        projects.import_due |= importing && !projects.importing();
        projects.rebuild(host);
        lost
    }

    pub fn take_host_ops(&mut self, host: &str) -> Option<(u64, Vec<Op>)> {
        self.hosts.get_mut(host)?.mirror.take()
    }

    pub fn has_host_ops(&self, host: &str) -> bool {
        self.hosts
            .get(host)
            .is_some_and(|projects| projects.mirror.has_unsent())
    }

    /// Whether this file still holds a copy of definitions `host` keeps
    /// now, with nothing sent there left unconfirmed — this desktop's own
    /// import above all, which a host may yet refuse. Ask after the host
    /// ANSWERED (see `Schedule::has_copies`).
    pub fn has_copies(&self, host: &str) -> bool {
        self.hosts.get(host).is_some_and(|p| {
            !p.import_due && p.mirror.settled() && p.mirror.confirmed().projects_imported
        }) && (self.icons.keys())
            .chain(self.names.keys())
            .chain(self.process_order.keys())
            .chain(self.deleted_processes.keys())
            .chain(self.custom_commands.keys())
            .chain(self.known_detected.keys())
            .any(|key| on_host(key, host))
    }

    /// Take the copies [`Self::has_copies`] tells of out of this file.
    pub fn retire_copies(&mut self, host: &str) {
        fn retire<V>(entries: &mut BTreeMap<String, V>, host: &str) {
            entries.retain(|key, _| !on_host(key, host));
        }
        if self.has_copies(host) {
            retire(&mut self.icons, host);
            retire(&mut self.names, host);
            retire(&mut self.process_order, host);
            retire(&mut self.deleted_processes, host);
            retire(&mut self.custom_commands, host);
            retire(&mut self.known_detected, host);
            self.save();
        }
    }

    pub fn owns_host(&self, host: &str) -> bool {
        self.hosts.contains_key(host)
    }

    pub fn owned_hosts(&self) -> impl Iterator<Item = &str> {
        self.hosts.keys().map(String::as_str)
    }

    /// Every project the host lists, as this desktop's keys — which
    /// projects exist there is the host's to say. None when it does not
    /// keep them.
    pub fn host_members(&self, host: &str) -> Option<Vec<String>> {
        let projects = self.hosts.get(host)?;
        Some(
            projects
                .view
                .keys()
                .map(|dir| remote_key(host, dir))
                .collect(),
        )
    }

    /// One hosted project's definition as it reads now; for telling which
    /// loaded projects another client changed.
    pub fn host_project(&self, key: &str) -> Option<&HostProject> {
        self.on_host(key).flatten()
    }

    /// This file's definitions for `host`'s projects in `directories`, as
    /// the host keeps them: by directory, icons as paths on the host (a
    /// ref to another host, or a legacy cache path, means nothing there).
    pub fn local_projects_for(&self, host: &str) -> BTreeMap<String, HostProject> {
        self.directories
            .iter()
            .filter_map(|key| {
                let (h, dir) = split_remote_key(key)?;
                (h == host).then_some((key, dir))
            })
            .map(|(key, dir)| {
                let icon = self
                    .icons
                    .get(key)
                    .and_then(|saved| split_remote_key(saved))
                    .filter(|(h, _)| *h == host)
                    .map(|(_, path)| path.to_string());
                let project = HostProject {
                    name: self.names.get(key).cloned(),
                    icon,
                    process_order: self.process_order.get(key).cloned(),
                    deleted_processes: self.deleted_processes.get(key).cloned().unwrap_or_default(),
                    known_detected: self.known_detected.get(key).cloned(),
                    custom_commands: self.custom_commands.get(key).cloned().unwrap_or_default(),
                };
                (dir.to_string(), project)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A bound instance round-trips through the real setter → `save()` →
    /// `load_from()` path, which had no coverage at all: every setter
    /// persists, so exercising one used to mean writing the real config.
    #[test]
    fn a_new_project_lands_below_the_last_of_those_named() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("projects.toml");
        let mut saved = SavedProjects::load_from(&file);
        for key in ["/c", "/b", "/a"] {
            saved.add(key, &[]);
        }
        assert_eq!(saved.directories, ["/a", "/b", "/c"]);

        saved.add("/new", &["/a".to_string(), "/b".to_string()]);
        assert_eq!(saved.directories, ["/a", "/b", "/new", "/c"]);

        saved.add("/a", &[]);
        let reloaded = SavedProjects::load_from(&file);
        assert_eq!(reloaded.directories, ["/a", "/b", "/new", "/c"]);
    }

    #[test]
    fn a_setter_persists_and_reloads() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("projects.toml");

        let mut saved = SavedProjects::load_from(&file);
        saved.add("/p/one", &[]);
        saved.set_name("/p/one", "One");
        saved.set_icon("/p/one", Some("/p/one/logo.svg".into()));

        let reloaded = SavedProjects::load_from(&file);
        assert_eq!(reloaded.directories, vec!["/p/one".to_string()]);
        assert_eq!(reloaded.get_name("/p/one").map(String::as_str), Some("One"));
        assert_eq!(
            reloaded.get_icon("/p/one").map(String::as_str),
            Some("/p/one/logo.svg")
        );
    }

    /// The regression guard for the actual incident: `default()` — what a
    /// test reaches for — must come back UNBOUND, so the setters it calls
    /// persist nowhere. Before the `path` field they targeted
    /// `~/.config/tuxflow/projects.toml` and replaced a real workspace.
    ///
    /// The assertion is on the binding rather than on some file's absence:
    /// an unbound `save()` would have written the developer's real config,
    /// and a test cannot check that target without either reading the
    /// developer's own file or racing a running app against it. `path: None`
    /// plus `save()`'s early return on it is the whole safety property.
    #[test]
    fn a_default_instance_is_unbound() {
        let mut saved = SavedProjects::default();
        saved.set_icon("/p/one", Some("/p/one/logo.svg".into()));
        saved.add("/p/one", &[]);

        assert!(
            saved.path.is_none(),
            "default() must not be bound to any file"
        );
        // Inert means "does not persist", not "does not work" — the
        // mutations above still landed in memory, which is what the existing
        // merge_saved tests rely on.
        assert_eq!(
            saved.get_icon("/p/one").map(String::as_str),
            Some("/p/one/logo.svg")
        );
        assert_eq!(saved.directories, vec!["/p/one".to_string()]);
    }

    /// The counterpart: a bound instance really does write. Together with
    /// the test above this is the safety property in full — bound persists,
    /// unbound cannot.
    #[test]
    fn a_bound_instance_writes_its_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("projects.toml");

        let mut saved = SavedProjects::load_from(&file);
        assert!(!file.exists(), "nothing written before the first mutation");

        saved.add("/p/one", &[]);
        assert!(file.exists(), "a setter on a bound instance must persist");
    }

    fn hosted_state() -> HostState {
        let mut state = HostState::default();
        state.apply_all(&[Op::ImportProjects {
            projects: BTreeMap::from([(
                "/srv/app".to_string(),
                HostProject {
                    name: Some("On the host".into()),
                    icon: Some("/srv/app/logo.svg".into()),
                    ..HostProject::default()
                },
            )]),
        }]);
        state
    }

    #[test]
    fn a_hosted_project_reads_and_writes_through_its_host() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("projects.toml");
        let mut saved = SavedProjects::load_from(&file);
        saved.add("ssh://vps/srv/app", &[]);
        saved.set_name("ssh://vps/srv/app", "Frozen here");
        saved.adopt_host("vps", hosted_state());
        // The first adopt sends this file's definitions along; the host's own win.
        let (imported, first) = saved.take_host_ops("vps").expect("the import");
        assert!(matches!(&first[..], [Op::ImportProjects { .. }]));
        saved.host_answered("vps", hosted_state(), Some(imported));

        assert_eq!(
            saved.get_name("ssh://vps/srv/app").map(String::as_str),
            Some("On the host")
        );
        // Icons cross as paths on the host, and read back as this desktop's refs.
        assert_eq!(
            saved.get_icon("ssh://vps/srv/app").map(String::as_str),
            Some("ssh://vps/srv/app/logo.svg")
        );

        saved.set_name("ssh://vps/srv/app", "Renamed");
        saved.set_icon(
            "ssh://vps/srv/app",
            Some("ssh://vps/srv/app/new.png".into()),
        );
        // Shown at once …
        assert_eq!(
            saved.get_name("ssh://vps/srv/app").map(String::as_str),
            Some("Renamed")
        );
        // … and sent as ops, the icon as the host's own path.
        let (through, ops) = saved.take_host_ops("vps").expect("ops");
        assert_eq!(
            ops[1],
            Op::SetIcon {
                dir: "/srv/app".into(),
                icon: Some("/srv/app/new.png".into()),
            }
        );
        // This file's own copy is not written to.
        let reloaded = SavedProjects::load_from(&file);
        assert_eq!(
            reloaded.get_name("ssh://vps/srv/app").map(String::as_str),
            Some("Frozen here")
        );

        // A refusal takes the change back.
        assert_eq!(saved.host_refused("vps", through), 2);
        assert_eq!(
            saved.get_name("ssh://vps/srv/app").map(String::as_str),
            Some("On the host")
        );
    }

    #[test]
    fn the_first_adopt_brings_this_files_definitions_as_the_host_keeps_them() {
        let mut saved = SavedProjects::default();
        saved.add("ssh://vps/srv/app", &[]);
        saved.add("ssh://other/srv/app", &[]);
        saved.add("/home/me/site", &[]);
        saved.set_name("ssh://vps/srv/app", "App");
        saved.set_icon(
            "ssh://vps/srv/app",
            Some("ssh://vps/srv/app/logo.svg".into()),
        );
        saved.add_custom_command(
            "ssh://vps/srv/app",
            toml::from_str("name = \"dev\"\ncommand = \"npm run dev\"\n").unwrap(),
        );

        let local = saved.local_projects_for("vps");
        assert_eq!(local.keys().collect::<Vec<_>>(), ["/srv/app"]);
        assert_eq!(local["/srv/app"].icon.as_deref(), Some("/srv/app/logo.svg"));
        assert_eq!(local["/srv/app"].custom_commands[0].name, "dev");

        saved.adopt_host("vps", HostState::default());
        assert_eq!(
            saved.host_members("vps"),
            Some(vec!["ssh://vps/srv/app".to_string()])
        );
        assert_eq!(
            saved.get_name("ssh://vps/srv/app").map(String::as_str),
            Some("App")
        );
        // Another host, and local projects, stay with this file.
        assert_eq!(saved.host_members("other"), None);
        saved.set_name("/home/me/site", "Site");
        assert!(!saved.has_host_ops("other"));
    }

    #[test]
    fn this_files_copies_leave_once_the_host_confirmed_the_import() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("projects.toml");
        let mut saved = SavedProjects::load_from(&file);
        let key = "ssh://vps/srv/app";
        for key in [key, "ssh://other/srv/app", "/home/me/site"] {
            saved.add(key, &[]);
            saved.set_name(key, "Named here");
            saved.set_process_order(key, vec!["dev".into()]);
        }
        saved.record_expanded([(key.to_string(), false)]);

        saved.adopt_host("vps", hosted_state());
        // The import is still on its way.
        saved.retire_copies("vps");
        assert!(saved.names.contains_key(key));

        // It does not arrive: the copies stay, and the next connect sends
        // it again.
        let (through, _) = saved.take_host_ops("vps").expect("the import");
        saved.host_refused("vps", through);
        saved.host_answered("vps", hosted_state(), None);
        saved.retire_copies("vps");
        assert!(saved.names.contains_key(key));
        saved.adopt_host("vps", hosted_state());

        let (through, ops) = saved.take_host_ops("vps").expect("the import again");
        assert!(matches!(&ops[..], [Op::ImportProjects { projects }]
            if projects["/srv/app"].name.as_deref() == Some("Named here")));
        saved.host_answered("vps", hosted_state(), Some(through));
        saved.retire_copies("vps");
        assert!(!saved.has_copies("vps"));

        let on_disk = SavedProjects::load_from(&file);
        assert!(!on_disk.names.contains_key(key));
        assert!(!on_disk.process_order.contains_key(key));
        // How this desktop arranges its sidebar stays, as do other projects.
        assert_eq!(on_disk.directories.len(), 3);
        assert_eq!(on_disk.is_expanded(key), Some(false));
        assert_eq!(on_disk.names.len(), 2);
        assert_eq!(on_disk.process_order.len(), 2);
        assert_eq!(saved.get_name(key).map(String::as_str), Some("On the host"));
    }

    #[test]
    fn a_cached_copy_from_before_the_move_is_not_taken() {
        let mut saved = SavedProjects::default();
        saved.adopt_cached("vps", HostState::default());
        assert!(!saved.owns_host("vps"));
        saved.adopt_cached("vps", hosted_state());
        assert!(saved.owns_host("vps"));
        assert!(!saved.has_host_ops("vps"), "a cached copy never imports");
    }

    /// The `path` field is plumbing and must never reach the file — an
    /// unknown key would be read back as data, and a plain value emitted
    /// after the tables would not be valid TOML at all.
    #[test]
    fn the_bound_path_is_not_serialized() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("projects.toml");

        let mut saved = SavedProjects::load_from(&file);
        saved.add("/p/one", &[]);

        let written = fs::read_to_string(&file).expect("must have been written");
        assert!(
            !written.contains("path"),
            "`path` leaked into the config file:\n{written}"
        );
    }
}
