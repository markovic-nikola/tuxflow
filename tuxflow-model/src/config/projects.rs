use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::persist::{Baseline, config_file, read_toml, save_merged};
use crate::config::schema::ProcessConfig;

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
        self.icons.get(dir)
    }

    pub fn set_name(&mut self, dir: &str, name: &str) {
        self.names.insert(dir.to_string(), name.to_string());
        self.save();
    }

    pub fn get_name(&self, dir: &str) -> Option<&String> {
        self.names.get(dir)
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
        self.process_order.insert(dir.to_string(), order);
        self.save();
    }

    pub fn get_process_order(&self, dir: &str) -> Option<&Vec<String>> {
        self.process_order.get(dir)
    }

    pub fn add_deleted_process(&mut self, dir: &str, process_name: &str) {
        let list = self.deleted_processes.entry(dir.to_string()).or_default();
        if !list.iter().any(|n| n == process_name) {
            list.push(process_name.to_string());
            self.save();
        }
    }

    pub fn unmark_process_deleted(&mut self, dir: &str, process_name: &str) {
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
        self.deleted_processes
            .get(dir)
            .is_some_and(|list| !list.is_empty())
    }

    pub fn is_process_deleted(&self, dir: &str, process_name: &str) -> bool {
        self.deleted_processes
            .get(dir)
            .is_some_and(|list| list.iter().any(|n| n == process_name))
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
        self.custom_commands.get(dir)
    }

    pub fn set_display_name(&mut self, dir: &str, process_name: &str, display_name: &str) {
        if let Some(list) = self.custom_commands.get_mut(dir)
            && let Some(cmd) = list.iter_mut().find(|c| c.name == process_name)
        {
            cmd.display_name = Some(display_name.to_string());
            self.save();
        }
    }

    pub fn remove_custom_command(&mut self, dir: &str, process_name: &str) {
        if let Some(list) = self.custom_commands.get_mut(dir) {
            list.retain(|c| c.name != process_name);
            self.save();
        }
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
