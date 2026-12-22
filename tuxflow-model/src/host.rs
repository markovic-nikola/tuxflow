//! A host's own copy of its remote projects' data: `host.toml` in
//! `$XDG_DATA_HOME/tuxflow` ON THE HOST, owned by the `tuxflow-host` binary
//! and changed only through [`apply`] and [`import`]. Desktops and the
//! phone are its clients (design/host-owned-state.md).
//!
//! It holds the host's tasks and, since format 2, its projects' definitions
//! (name, icon, commands, order, deletions, detection baseline): what a
//! project IS, while how one desktop arranges its sidebar stays on that
//! desktop. Everything is keyed by the project's absolute DIRECTORY on the
//! host, never a desktop's `ssh://alias/dir` key: the host does not know
//! which alias a client used.
//!
//! The same [`HostState::apply`] runs in two places: in the binary, under
//! the file's lock, and on a desktop, which replays its not-yet-confirmed
//! ops over the last state the host sent so the screen never waits on ssh.
//! One function, so the two can never disagree about what an op does.
//!
//! Nothing here reads the clock: a host's time zone is not the user's (a
//! VPS runs in UTC), so any op that needs a date carries the client's.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::config::persist::try_write_toml;
use crate::config::schedule::{Task, agent_prompt};
use crate::config::schema::ProcessConfig;
use crate::util::due;

/// The file's shape. A binary refuses to WRITE a file of a newer format
/// (an older TuxFlow's binary would drop what it does not know), and the
/// desktop never installs an older binary over a newer one.
///
/// 2: projects (2026-12-20). A format-1 binary would read such a file,
/// ignore `projects` and write it back without them.
pub const FORMAT: u32 = 2;

/// Overrides where the file lives — tests and the e2e sandbox.
pub const DIR_ENV: &str = "TUXFLOW_HOST_DIR";

const STATE_FILE: &str = "host.toml";
const LOCK_FILE: &str = "host.lock";

/// Copies of the file kept beside it, in `backups/`: the host's file is the
/// one real copy of its projects and tasks (each desktop's offline cache is
/// the only other), so a bad batch — every project removed by a confused
/// client — must be recoverable by hand ([`restore`]). One copy per
/// [`BACKUP_EVERY`] of changes, the newest [`BACKUPS_KEPT`] kept.
pub const BACKUP_DIR: &str = "backups";
pub const BACKUPS_KEPT: usize = 7;
/// Under a day, so a desk used at about the same hour each day gets one
/// copy a day. Elapsed time only: no date is read or named, so the rule
/// that the host never judges by its own calendar stands.
pub const BACKUP_EVERY: Duration = Duration::from_secs(20 * 3600);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostState {
    #[serde(default)]
    pub format: u32,
    /// +1 on every change that changed something: what clients poll, and
    /// how a desktop tells a stale answer from a newer one.
    #[serde(default)]
    pub generation: u64,
    /// The projects are the host's: set by the first desktop to bring its
    /// definitions ([`Op::ImportProjects`]). From then on a project missing
    /// here was removed. (Before the tables: TOML writes plain values
    /// first.)
    #[serde(default, skip_serializing_if = "is_false")]
    pub projects_imported: bool,
    /// By id, as in `schedule.toml`; `project` is the directory.
    #[serde(default)]
    pub tasks: BTreeMap<String, Task>,
    /// By directory.
    #[serde(default)]
    pub projects: BTreeMap<String, HostProject>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One project's definition: what `projects.toml` holds per `ssh://` key
/// on a desktop that keeps it itself (`SavedProjects`), field for field.
/// Absent and empty are kept apart where the desktop tells them apart
/// (no order recorded vs an empty one; no detection baseline yet).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProject {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The icon's absolute path on the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_order: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_processes: Vec<String>,
    /// The names detection had offered at the project's first load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_detected: Option<Vec<String>>,
    /// Last: a list of tables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_commands: Vec<ProcessConfig>,
}

/// One change. Applying it twice is harmless, and an op whose task is gone
/// is skipped rather than failing the batch: another client got there
/// first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// A new task; nothing happens if the id exists.
    AddTask {
        id: String,
        task: Task,
    },
    /// The task as the client's card says, whole — added again if it was
    /// deleted meanwhile.
    SetTask {
        id: String,
        task: Task,
    },
    /// Ticked off on `done` (the client's day), or opened again with none.
    SetDone {
        id: String,
        done: Option<String>,
    },
    RemoveTask {
        id: String,
    },
    /// Every task of a project that left the workspace.
    ForgetProject {
        dir: String,
    },
    /// Finished tasks older than `DONE_KEPT_DAYS` before `today` leave.
    Prune {
        today: String,
    },
    /// A project joins the host's list (nothing if it is there).
    AddProject {
        dir: String,
    },
    /// A project leaves, with its tasks.
    RemoveProject {
        dir: String,
    },
    SetName {
        dir: String,
        name: Option<String>,
    },
    SetIcon {
        dir: String,
        icon: Option<String>,
    },
    SetProcessOrder {
        dir: String,
        order: Vec<String>,
    },
    MarkDeleted {
        dir: String,
        process: String,
    },
    UnmarkDeleted {
        dir: String,
        process: String,
    },
    /// Only while the project has no baseline: a second desktop loading it
    /// at the same time loses harmlessly.
    RecordBaseline {
        dir: String,
        names: Vec<String>,
    },
    /// A custom command, replacing the one of the same name.
    PutCommand {
        dir: String,
        command: ProcessConfig,
    },
    RemoveCommand {
        dir: String,
        name: String,
    },
    SetDisplayName {
        dir: String,
        process: String,
        display_name: String,
    },
    /// A desktop's definitions, sent once by each desktop when it first
    /// finds the host keeping them: projects the host lacks are added, the
    /// ones it has are left as they are — the host's copy is never
    /// overwritten by a desktop's older one.
    ImportProjects {
        projects: BTreeMap<String, HostProject>,
    },
}

impl Op {
    /// Whether a phone may send it (`apply --tasks-only`, the picker's
    /// `--apply`): a change to one task, whole enough to show. Nothing that
    /// drops a project's tasks or prunes — those follow the desktop's
    /// project list and its clock.
    pub fn for_phone(&self) -> bool {
        match self {
            Op::AddTask { task, .. } | Op::SetTask { task, .. } => task.valid(),
            Op::SetDone { done, .. } => done
                .as_deref()
                .is_none_or(|d| due::stored_date(d).is_some()),
            Op::RemoveTask { .. } => true,
            _ => false,
        }
    }
}

impl HostState {
    /// Apply one op; whether it changed anything.
    pub fn apply(&mut self, op: &Op) -> bool {
        // An edit to a project another client removed is dropped, not a
        // way to bring it back.
        let project =
            |state: &mut HostState, dir: &str, change: &dyn Fn(&mut HostProject) -> bool| {
                state.projects.get_mut(dir).is_some_and(change)
            };
        match op {
            Op::AddProject { dir } => {
                if self.projects.contains_key(dir) {
                    return false;
                }
                self.projects.insert(dir.clone(), HostProject::default());
                true
            }
            Op::RemoveProject { dir } => {
                let before = self.tasks.len();
                self.tasks.retain(|_, task| task.project != *dir);
                self.projects.remove(dir).is_some() || self.tasks.len() != before
            }
            Op::SetName { dir, name } => {
                project(self, dir, &|p| replace(&mut p.name, name.clone()))
            }
            Op::SetIcon { dir, icon } => {
                project(self, dir, &|p| replace(&mut p.icon, icon.clone()))
            }
            Op::SetProcessOrder { dir, order } => project(self, dir, &|p| {
                replace(&mut p.process_order, Some(order.clone()))
            }),
            Op::MarkDeleted { dir, process } => project(self, dir, &|p| {
                let new = !p.deleted_processes.contains(process);
                if new {
                    p.deleted_processes.push(process.clone());
                }
                new
            }),
            Op::UnmarkDeleted { dir, process } => project(self, dir, &|p| {
                let before = p.deleted_processes.len();
                p.deleted_processes.retain(|n| n != process);
                p.deleted_processes.len() != before
            }),
            Op::RecordBaseline { dir, names } => project(self, dir, &|p| {
                let first = p.known_detected.is_none();
                if first {
                    p.known_detected = Some(names.clone());
                }
                first
            }),
            Op::PutCommand { dir, command } => project(self, dir, &|p| match p
                .custom_commands
                .iter_mut()
                .find(|c| c.name == command.name)
            {
                Some(existing) if existing == command => false,
                Some(existing) => {
                    *existing = command.clone();
                    true
                }
                None => {
                    p.custom_commands.push(command.clone());
                    true
                }
            }),
            Op::RemoveCommand { dir, name } => project(self, dir, &|p| {
                let before = p.custom_commands.len();
                p.custom_commands.retain(|c| c.name != *name);
                p.custom_commands.len() != before
            }),
            Op::SetDisplayName {
                dir,
                process,
                display_name,
            } => project(self, dir, &|p| match p
                .custom_commands
                .iter_mut()
                .find(|c| c.name == *process)
            {
                Some(c) if c.display_name.as_deref() != Some(display_name) => {
                    c.display_name = Some(display_name.clone());
                    true
                }
                _ => false,
            }),
            Op::ImportProjects { projects } => {
                let mut changed = !std::mem::replace(&mut self.projects_imported, true);
                for (dir, p) in projects {
                    if !self.projects.contains_key(dir) {
                        self.projects.insert(dir.clone(), p.clone());
                        changed = true;
                    }
                }
                changed
            }
            Op::AddTask { id, task } => {
                if self.tasks.contains_key(id) || !task.valid() {
                    return false;
                }
                self.tasks.insert(id.clone(), task.clone());
                true
            }
            Op::SetTask { id, task } => {
                if !task.valid() || self.tasks.get(id) == Some(task) {
                    return false;
                }
                self.tasks.insert(id.clone(), task.clone());
                true
            }
            Op::SetDone { id, done } => match self.tasks.get_mut(id) {
                Some(task) if task.done != *done => {
                    task.done.clone_from(done);
                    true
                }
                _ => false,
            },
            Op::RemoveTask { id } => self.tasks.remove(id).is_some(),
            Op::ForgetProject { dir } => {
                let before = self.tasks.len();
                self.tasks.retain(|_, task| task.project != *dir);
                self.tasks.len() != before
            }
            Op::Prune { today } => {
                let Some(today) = due::stored_date(today) else {
                    return false;
                };
                let before = self.tasks.len();
                self.tasks.retain(|_, task| !task.expired(today));
                self.tasks.len() != before
            }
        }
    }

    /// Apply a batch; whether anything changed. The generation moves once
    /// per batch that changed something.
    pub fn apply_all(&mut self, ops: &[Op]) -> bool {
        let mut changed = false;
        for op in ops {
            changed |= self.apply(op);
        }
        if changed {
            self.generation += 1;
        }
        changed
    }

    /// Whether this file still has finished tasks past their keep, as of
    /// `today` — a client then sends [`Op::Prune`].
    pub fn needs_prune(&self, today: chrono::NaiveDate) -> bool {
        self.tasks.values().any(|task| task.expired(today))
    }
}

/// What every command answers: the state, or that the host has none yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub exists: bool,
    #[serde(default)]
    pub state: HostState,
    /// What handing each task to an agent types (`agent_prompt`), by id:
    /// only when asked for (`get --prompts`, the phone's), so the text is
    /// built in one place for every client.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub prompts: BTreeMap<String, String>,
}

impl Snapshot {
    /// [`Self::prompts`] filled in for every task.
    pub fn with_prompts(mut self) -> Self {
        self.prompts = self
            .state
            .tasks
            .iter()
            .map(|(id, task)| (id.clone(), agent_prompt(id, task)))
            .collect();
        self
    }
}

/// A desktop's picture of one host: the state the host last confirmed,
/// and this desktop's changes it has not confirmed yet, replayed on top by
/// the same [`HostState::apply`] the host runs — so a change shows at once
/// and the host's answer can only agree with it. The schedule and the
/// project list each keep one per host (`Schedule`, `SavedProjects`).
#[derive(Debug, Clone, Default)]
pub struct Mirror {
    confirmed: HostState,
    /// `(sequence number, op)`, oldest first, until the host confirms them.
    pending: Vec<(u64, Op)>,
    next_seq: u64,
    /// The last sequence number handed to the worker.
    sent: u64,
}

impl Mirror {
    pub fn new(state: HostState) -> Self {
        Mirror {
            confirmed: state,
            ..Mirror::default()
        }
    }

    /// What the host last confirmed.
    pub fn confirmed(&self) -> &HostState {
        &self.confirmed
    }

    /// [`Self::confirmed`] with the unconfirmed changes applied.
    pub fn view(&self) -> HostState {
        let mut state = self.confirmed.clone();
        for (_, op) in &self.pending {
            state.apply(op);
        }
        state
    }

    /// Take `state` as confirmed whatever its generation (a connect, the
    /// offline copy); unconfirmed changes are kept.
    pub fn adopt(&mut self, state: HostState) {
        self.confirmed = state;
    }

    pub fn queue(&mut self, op: Op) {
        self.next_seq += 1;
        self.pending.push((self.next_seq, op));
    }

    pub fn pending(&self) -> impl Iterator<Item = &Op> {
        self.pending.iter().map(|(_, op)| op)
    }

    /// The host answered: `state` replaces what it confirmed unless it is
    /// older (answers can cross), and the ops up to `acked` are done.
    pub fn answered(&mut self, state: HostState, acked: Option<u64>) {
        if state.generation >= self.confirmed.generation {
            self.confirmed = state;
        }
        if let Some(acked) = acked {
            self.pending.retain(|(seq, _)| *seq > acked);
        }
    }

    /// The ops handed over up to `through` did not reach the host: dropped.
    /// How many there were.
    pub fn refused(&mut self, through: u64) -> usize {
        let before = self.pending.len();
        self.pending.retain(|(seq, _)| *seq > through);
        before - self.pending.len()
    }

    /// The changes not yet handed to the worker, marked handed:
    /// `(last sequence number, ops)` — the number goes back with the answer.
    pub fn take(&mut self) -> Option<(u64, Vec<Op>)> {
        let ops: Vec<Op> = self
            .pending
            .iter()
            .filter(|(seq, _)| *seq > self.sent)
            .map(|(_, op)| op.clone())
            .collect();
        if ops.is_empty() {
            return None;
        }
        self.sent = self.next_seq;
        Some((self.next_seq, ops))
    }

    /// The host has confirmed every change made here.
    pub fn settled(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn has_unsent(&self) -> bool {
        self.next_seq > self.sent
    }
}

/// `tuxflow-host apply`'s input.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyRequest {
    pub ops: Vec<Op>,
}

/// `tuxflow-host version`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub version: String,
    pub format: u32,
}

/// Where the file lives on this machine: [`DIR_ENV`], else
/// `$XDG_DATA_HOME/tuxflow`. Data, not config: people sync `~/.config`
/// between machines, and one host's file must never reach another host.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(DIR_ENV) {
        return PathBuf::from(dir);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from(".local/share"))
        .join("tuxflow")
}

/// A shell command printing the file as it is on the host, or nothing:
/// for a client that reads it inside a round trip it makes anyway (the
/// desktop's project probe). The same place [`data_dir`] names.
pub const READ_COMMAND: &str = "cat \"${TUXFLOW_HOST_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/tuxflow}/host.toml\" 2>/dev/null";

/// The file's text, as [`READ_COMMAND`] or [`read`] got it.
pub fn parse(text: &str) -> Result<HostState, String> {
    toml::from_str(text).map_err(|e| e.to_string())
}

/// The file as it is now, without the lock: the rename that writes it is
/// atomic, so a reader never sees half of one.
pub fn read(dir: &Path) -> Result<Snapshot, String> {
    let path = dir.join(STATE_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Snapshot::default()),
        Err(e) => return Err(format!("reading {}: {e}", path.display())),
    };
    let state = parse(&text).map_err(|e| format!("parsing {}: {e}", path.display()))?;
    Ok(Snapshot {
        exists: true,
        state,
        prompts: BTreeMap::new(),
    })
}

/// Apply `ops` under the lock and write the result. Refused when there is
/// no file yet — only [`import`] creates one, so a phone cannot start an
/// empty file ahead of the desktop whose tasks it should begin from — and
/// when the file is of a newer format than this binary knows.
pub fn apply(dir: &Path, ops: &[Op]) -> Result<Snapshot, String> {
    let _lock = lock(dir)?;
    let mut snapshot = read(dir)?;
    if !snapshot.exists {
        return Err("no host state yet: open this host's projects in TuxFlow on a desktop".into());
    }
    writable(&snapshot.state)?;
    let before = snapshot.state.generation;
    if snapshot.state.apply_all(ops) {
        snapshot.state.format = FORMAT;
        back_up(dir, before, SystemTime::now(), false);
        try_write_toml(&snapshot.state, &dir.join(STATE_FILE))?;
    }
    Ok(snapshot)
}

/// Put a backup (or any copy of the file) back, by hand: `tuxflow-host
/// restore <file>`. Its generation is lifted past the current file's, or
/// every client — which ignores an answer older than what it holds — would
/// go on showing the state being replaced. The current file is backed up
/// first, whatever the last backup's age, so a restore can be undone.
pub fn restore(dir: &Path, from: &Path) -> Result<Snapshot, String> {
    let _lock = lock(dir)?;
    let text =
        std::fs::read_to_string(from).map_err(|e| format!("reading {}: {e}", from.display()))?;
    let mut state = parse(&text).map_err(|e| format!("parsing {}: {e}", from.display()))?;
    writable(&state)?;
    let current = read(dir)?;
    if current.exists {
        back_up(dir, current.state.generation, SystemTime::now(), true);
    }
    state.generation = state.generation.max(current.state.generation) + 1;
    state.format = FORMAT;
    try_write_toml(&state, &dir.join(STATE_FILE))?;
    Ok(Snapshot {
        exists: true,
        state,
        prompts: BTreeMap::new(),
    })
}

/// Copy the file as it is (at `generation`) into [`BACKUP_DIR`] when the
/// newest copy there is [`BACKUP_EVERY`] old, or `always`; then drop all
/// but the newest [`BACKUPS_KEPT`]. Never fails the change it precedes: a
/// full disk the write itself survives must not refuse a task tick, so a
/// failure is only said on stderr.
fn back_up(dir: &Path, generation: u64, now: SystemTime, always: bool) {
    if let Err(e) = try_back_up(dir, generation, now, always) {
        eprintln!("tuxflow-host: backup skipped: {e}");
    }
}

fn try_back_up(dir: &Path, generation: u64, now: SystemTime, always: bool) -> std::io::Result<()> {
    let backups = dir.join(BACKUP_DIR);
    std::fs::create_dir_all(&backups)?;
    let mut kept = backup_files(&backups)?;
    let newest = kept
        .iter()
        .filter_map(|(_, path)| path.metadata().ok()?.modified().ok())
        .max();
    let due = always
        || newest.is_none_or(|at| now.duration_since(at).is_ok_and(|age| age >= BACKUP_EVERY));
    if !due {
        return Ok(());
    }
    let copy = backups.join(format!("host.{generation}.toml"));
    std::fs::copy(dir.join(STATE_FILE), &copy)?;
    // The copy's age is what the next change measures; `copy` keeps the
    // source's times on some filesystems, so stamp it.
    File::options().write(true).open(&copy)?.set_modified(now)?;
    kept.retain(|(_, path)| *path != copy);
    kept.push((generation, copy));
    kept.sort();
    let surplus = kept.len().saturating_sub(BACKUPS_KEPT);
    for (_, old) in kept.drain(..surplus) {
        std::fs::remove_file(old)?;
    }
    Ok(())
}

/// `host.<generation>.toml` in `backups`, by generation.
fn backup_files(backups: &Path) -> std::io::Result<Vec<(u64, PathBuf)>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(backups)? {
        let path = entry?.path();
        let generation = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("host.")?.strip_suffix(".toml")?.parse().ok());
        if let Some(generation) = generation {
            found.push((generation, path));
        }
    }
    found.sort();
    Ok(found)
}

/// Create the file from a client's first state (its tasks for this host).
/// Refused once a file exists: a second desktop must not push its older
/// copy over the first's.
pub fn import(dir: &Path, first: &HostState) -> Result<Snapshot, String> {
    let _lock = lock(dir)?;
    if read(dir)?.exists {
        return Err("host state exists already".into());
    }
    let mut state = HostState {
        format: FORMAT,
        generation: 1,
        ..HostState::default()
    };
    if first.projects_imported {
        state.apply(&Op::ImportProjects {
            projects: first.projects.clone(),
        });
    }
    // Through apply, so what an import may hold is what an op may write.
    for (id, task) in &first.tasks {
        state.apply(&Op::AddTask {
            id: id.clone(),
            task: task.clone(),
        });
    }
    try_write_toml(&state, &dir.join(STATE_FILE))?;
    Ok(Snapshot {
        exists: true,
        state,
        prompts: BTreeMap::new(),
    })
}

fn writable(state: &HostState) -> Result<(), String> {
    if state.format > FORMAT {
        return Err(format!(
            "host state is format {}, this tuxflow-host knows {FORMAT}: update TuxFlow",
            state.format
        ));
    }
    Ok(())
}

/// `*slot = new`; whether that changed it.
fn replace<T: PartialEq>(slot: &mut T, new: T) -> bool {
    let changed = *slot != new;
    *slot = new;
    changed
}

/// Held until dropped. A file of its own, so the lock never sits on the
/// file the rename replaces.
fn lock(dir: &Path) -> Result<File, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let path = dir.join(LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("opening {}: {e}", path.display()))?;
    file.lock()
        .map_err(|e| format!("locking {}: {e}", path.display()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(project: &str, title: &str, date: &str) -> Task {
        Task {
            project: project.into(),
            title: title.into(),
            date: date.into(),
            ..Task::default()
        }
    }

    fn add(id: &str, t: Task) -> Op {
        Op::AddTask {
            id: id.into(),
            task: t,
        }
    }

    fn command(name: &str, line: &str) -> ProcessConfig {
        toml::from_str(&format!("name = {name:?}\ncommand = {line:?}\n")).unwrap()
    }

    fn with_project(dir: &str) -> HostState {
        let mut state = HostState::default();
        state.apply(&Op::AddProject { dir: dir.into() });
        state
    }

    #[test]
    fn project_ops_change_the_definition_and_skip_a_removed_project() {
        let mut state = with_project("/srv/app");
        assert!(state.apply(&Op::SetName {
            dir: "/srv/app".into(),
            name: Some("App".into()),
        }));
        assert!(state.apply(&Op::PutCommand {
            dir: "/srv/app".into(),
            command: command("dev", "npm run dev"),
        }));
        assert!(!state.apply(&Op::PutCommand {
            dir: "/srv/app".into(),
            command: command("dev", "npm run dev"),
        }));
        assert!(state.apply(&Op::SetDisplayName {
            dir: "/srv/app".into(),
            process: "dev".into(),
            display_name: "Vite".into(),
        }));
        assert!(state.apply(&Op::MarkDeleted {
            dir: "/srv/app".into(),
            process: "test".into(),
        }));
        assert!(state.apply(&Op::RecordBaseline {
            dir: "/srv/app".into(),
            names: vec!["dev".into()],
        }));
        // The baseline never grows.
        assert!(!state.apply(&Op::RecordBaseline {
            dir: "/srv/app".into(),
            names: vec!["dev".into(), "lint".into()],
        }));
        let app = &state.projects["/srv/app"];
        assert_eq!(app.name.as_deref(), Some("App"));
        assert_eq!(app.custom_commands[0].display_name.as_deref(), Some("Vite"));
        assert_eq!(app.deleted_processes, ["test"]);
        assert_eq!(
            app.known_detected.as_deref(),
            Some(&["dev".to_string()][..])
        );

        // An edit to a project another client removed does not bring it back.
        assert!(!state.apply(&Op::SetName {
            dir: "/srv/gone".into(),
            name: Some("Ghost".into()),
        }));
        assert!(!state.projects.contains_key("/srv/gone"));
    }

    #[test]
    fn removing_a_project_takes_its_tasks() {
        let mut state = with_project("/srv/app");
        state.apply(&add("1", task("/srv/app", "a", "2026-12-21")));
        state.apply(&add("2", task("/srv/other", "b", "2026-12-21")));
        assert!(state.apply(&Op::RemoveProject {
            dir: "/srv/app".into(),
        }));
        assert!(state.projects.is_empty());
        assert_eq!(state.tasks.keys().collect::<Vec<_>>(), ["2"]);
    }

    #[test]
    fn importing_projects_adds_what_the_host_lacks_and_keeps_its_own() {
        let mut state = with_project("/srv/app");
        state.apply(&Op::SetName {
            dir: "/srv/app".into(),
            name: Some("Host's".into()),
        });
        let mut theirs = BTreeMap::new();
        theirs.insert(
            "/srv/app".to_string(),
            HostProject {
                name: Some("Desktop's older".into()),
                ..HostProject::default()
            },
        );
        theirs.insert("/srv/new".to_string(), HostProject::default());
        assert!(state.apply_all(&[Op::ImportProjects {
            projects: theirs.clone()
        }]));
        assert!(state.projects_imported);
        assert_eq!(state.projects["/srv/app"].name.as_deref(), Some("Host's"));
        assert!(state.projects.contains_key("/srv/new"));
        // Nothing new the second time: no generation spent.
        let generation = state.generation;
        assert!(!state.apply_all(&[Op::ImportProjects { projects: theirs }]));
        assert_eq!(state.generation, generation);
    }

    #[test]
    fn a_format_1_file_is_read_and_written_as_the_current_format() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(STATE_FILE),
            "format = 1\ngeneration = 3\n[tasks]\n",
        )
        .unwrap();
        let snapshot = apply(
            dir.path(),
            &[
                Op::ImportProjects {
                    projects: BTreeMap::from([("/srv/app".to_string(), HostProject::default())]),
                },
                Op::PutCommand {
                    dir: "/srv/app".into(),
                    command: command("dev", "npm run dev"),
                },
            ],
        )
        .unwrap();
        assert_eq!(snapshot.state.generation, 4);
        let back = read(dir.path()).unwrap();
        assert_eq!(back.state.format, FORMAT);
        assert!(back.state.projects_imported);
        assert_eq!(
            back.state.projects["/srv/app"].custom_commands[0].command,
            "npm run dev"
        );
    }

    #[test]
    fn a_phone_may_not_change_projects() {
        for op in [
            Op::AddProject {
                dir: "/srv/app".into(),
            },
            Op::RemoveProject {
                dir: "/srv/app".into(),
            },
            Op::PutCommand {
                dir: "/srv/app".into(),
                command: command("x", "rm -rf ~"),
            },
            Op::ImportProjects {
                projects: BTreeMap::new(),
            },
        ] {
            assert!(!op.for_phone(), "{op:?}");
        }
    }

    fn imported(dir: &Path) {
        import(dir, &HostState::default()).unwrap();
    }

    fn backups(dir: &Path) -> Vec<u64> {
        backup_files(&dir.join(BACKUP_DIR))
            .unwrap_or_default()
            .into_iter()
            .map(|(generation, _)| generation)
            .collect()
    }

    #[test]
    fn a_change_is_backed_up_about_once_a_day_and_seven_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        imported(dir.path());
        // The first change copies the file as it was before it.
        apply(dir.path(), &[add("1", task("/srv/app", "a", "2026-12-21"))]).unwrap();
        assert_eq!(backups(dir.path()), [1]);
        // The next ones, moments later, do not.
        apply(dir.path(), &[add("2", task("/srv/app", "b", "2026-12-21"))]).unwrap();
        assert_eq!(backups(dir.path()), [1]);

        let mut now = SystemTime::now();
        for generation in 3..=12 {
            now += BACKUP_EVERY;
            back_up(dir.path(), generation, now, false);
        }
        assert_eq!(backups(dir.path()), [6, 7, 8, 9, 10, 11, 12]);
        // Not yet due again.
        back_up(dir.path(), 13, now + BACKUP_EVERY / 2, false);
        assert_eq!(backups(dir.path()).len(), BACKUPS_KEPT);
        assert_eq!(backups(dir.path()).last(), Some(&12));
    }

    #[test]
    fn a_restore_lifts_the_generation_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        imported(dir.path());
        apply(
            dir.path(),
            &[add("1", task("/srv/app", "keep", "2026-12-21"))],
        )
        .unwrap();
        let good = dir.path().join("good.toml");
        std::fs::copy(dir.path().join(STATE_FILE), &good).unwrap();
        apply(dir.path(), &[Op::RemoveTask { id: "1".into() }]).unwrap();
        let lost = read(dir.path()).unwrap().state;
        assert!(lost.tasks.is_empty());

        let back = restore(dir.path(), &good).unwrap();
        assert!(back.state.tasks.contains_key("1"));
        // Past what every client holds, or they would ignore it.
        assert_eq!(back.state.generation, lost.generation + 1);
        assert_eq!(read(dir.path()).unwrap().state, back.state);
        // The state it replaced is among the backups.
        assert!(backups(dir.path()).contains(&lost.generation));
    }

    #[test]
    fn apply_is_refused_until_an_import_creates_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let err = apply(dir.path(), &[add("1", task("/srv/app", "x", "2026-12-21"))]);
        assert!(err.unwrap_err().contains("no host state yet"));
        assert!(!read(dir.path()).unwrap().exists);
    }

    #[test]
    fn import_creates_the_file_once_and_a_second_import_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = HostState::default();
        first
            .tasks
            .insert("1".into(), task("/srv/app", "Renew cert", "2026-12-22"));
        let made = import(dir.path(), &first).unwrap();
        assert!(made.exists);
        assert_eq!(made.state.format, FORMAT);
        assert_eq!(made.state.generation, 1);
        assert_eq!(made.state.tasks["1"].title, "Renew cert");

        let mut stale = HostState::default();
        stale
            .tasks
            .insert("9".into(), task("/srv/app", "old", "2026-12-01"));
        assert!(import(dir.path(), &stale).is_err());
        assert_eq!(read(dir.path()).unwrap().state, made.state);
    }

    #[test]
    fn an_import_keeps_only_tasks_an_op_could_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = HostState::default();
        first
            .tasks
            .insert("1".into(), task("/srv/app", "", "2026-12-22"));
        first
            .tasks
            .insert("2".into(), task("/srv/app", "ok", "someday"));
        first
            .tasks
            .insert("3".into(), task("/srv/app", "ok", "2026-12-22"));
        let made = import(dir.path(), &first).unwrap();
        assert_eq!(made.state.tasks.keys().collect::<Vec<_>>(), ["3"]);
    }

    #[test]
    fn a_batch_moves_the_generation_once_and_only_when_something_changed() {
        let dir = tempfile::tempdir().unwrap();
        import(dir.path(), &HostState::default()).unwrap();
        let after = apply(
            dir.path(),
            &[
                add("1", task("/srv/app", "a", "2026-12-21")),
                add("2", task("/srv/app", "b", "2026-12-22")),
            ],
        )
        .unwrap();
        assert_eq!(after.state.generation, 2);
        assert_eq!(after.state.tasks.len(), 2);
        // Replayed: nothing new, no new generation, file untouched.
        let again = apply(dir.path(), &[add("1", task("/srv/app", "a", "2026-12-21"))]).unwrap();
        assert_eq!(again.state.generation, 2);
        assert_eq!(read(dir.path()).unwrap().state, again.state);
    }

    #[test]
    fn ops_on_a_task_that_is_gone_are_skipped_and_the_rest_still_apply() {
        let mut state = HostState::default();
        let changed = state.apply_all(&[
            Op::SetDone {
                id: "ghost".into(),
                done: Some("2026-12-20".into()),
            },
            Op::RemoveTask { id: "ghost".into() },
            add("1", task("/srv/app", "a", "2026-12-21")),
        ]);
        assert!(changed);
        assert_eq!(state.tasks.len(), 1);
    }

    #[test]
    fn set_task_writes_the_card_whole_and_brings_back_a_deleted_task() {
        let mut state = HostState::default();
        let card = Task {
            notes: Some("call them first".into()),
            ..task("/srv/app", "Renew", "2026-12-22")
        };
        assert!(state.apply(&Op::SetTask {
            id: "1".into(),
            task: card.clone()
        }));
        assert_eq!(state.tasks["1"], card);
        assert!(!state.apply(&Op::SetTask {
            id: "1".into(),
            task: card
        }));
    }

    #[test]
    fn done_and_forget_and_prune() {
        let mut state = HostState::default();
        state.apply(&add("1", task("/srv/app", "a", "2026-11-01")));
        state.apply(&add("2", task("/srv/other", "b", "2026-11-02")));
        state.apply(&add("3", task("/srv/app", "c", "2026-12-21")));
        assert!(state.apply(&Op::SetDone {
            id: "1".into(),
            done: Some("2026-11-01".into())
        }));
        let today = due::stored_date("2026-12-20").unwrap();
        assert!(state.needs_prune(today));
        assert!(state.apply(&Op::Prune {
            today: "2026-12-20".into()
        }));
        assert!(!state.tasks.contains_key("1"));
        assert!(!state.needs_prune(today));
        assert!(state.apply(&Op::ForgetProject {
            dir: "/srv/app".into()
        }));
        assert_eq!(state.tasks.keys().collect::<Vec<_>>(), ["2"]);
    }

    #[test]
    fn a_newer_format_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(STATE_FILE),
            format!("format = {}\ngeneration = 7\n[tasks]\n", FORMAT + 1),
        )
        .unwrap();
        let err = apply(dir.path(), &[add("1", task("/srv/app", "a", "2026-12-21"))]);
        assert!(err.unwrap_err().contains("update TuxFlow"));
        let text = std::fs::read_to_string(dir.path().join(STATE_FILE)).unwrap();
        assert!(text.starts_with(&format!("format = {}", FORMAT + 1)));
    }

    #[test]
    fn ops_travel_as_tagged_json() {
        let op = Op::SetDone {
            id: "1".into(),
            done: None,
        };
        let json = serde_json::to_string(&op).unwrap();
        assert_eq!(json, r#"{"op":"set_done","id":"1","done":null}"#);
        assert_eq!(serde_json::from_str::<Op>(&json).unwrap(), op);
    }

    #[test]
    fn a_phone_may_change_tasks_and_nothing_else() {
        let task = Task {
            project: "/srv/app".into(),
            title: "Renew".into(),
            date: "2026-12-22".into(),
            ..Task::default()
        };
        let id = || "1".to_string();
        assert!(
            Op::AddTask {
                id: id(),
                task: task.clone()
            }
            .for_phone()
        );
        assert!(
            Op::SetTask {
                id: id(),
                task: task.clone()
            }
            .for_phone()
        );
        assert!(
            Op::SetDone {
                id: id(),
                done: Some("2026-12-20".into())
            }
            .for_phone()
        );
        assert!(
            Op::SetDone {
                id: id(),
                done: None
            }
            .for_phone()
        );
        assert!(Op::RemoveTask { id: id() }.for_phone());
        assert!(
            !Op::ForgetProject {
                dir: "/srv/app".into()
            }
            .for_phone()
        );
        assert!(
            !Op::Prune {
                today: "2026-12-20".into()
            }
            .for_phone()
        );
        // Half a task, or a day that is not one, is refused.
        let titleless = Task {
            title: " ".into(),
            ..task.clone()
        };
        assert!(
            !Op::AddTask {
                id: id(),
                task: titleless
            }
            .for_phone()
        );
        assert!(
            !Op::SetDone {
                id: id(),
                done: Some("today".into())
            }
            .for_phone()
        );
    }

    #[test]
    fn prompts_come_only_when_asked_for() {
        let mut state = HostState::default();
        state.tasks.insert(
            "7".into(),
            Task {
                project: "/srv/app".into(),
                title: "Renew".into(),
                date: "2026-12-22".into(),
                ..Task::default()
            },
        );
        let plain = Snapshot {
            exists: true,
            state,
            prompts: BTreeMap::new(),
        };
        assert!(!serde_json::to_string(&plain).unwrap().contains("prompts"));
        let asked = plain.with_prompts();
        assert!(asked.prompts["7"].starts_with("Renew\n\n(This is task 7"));
    }
}
