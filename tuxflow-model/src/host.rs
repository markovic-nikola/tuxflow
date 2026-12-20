//! A host's own copy of its remote projects' data: `host.toml` in
//! `$XDG_DATA_HOME/tuxflow` ON THE HOST, owned by the `tuxflow-host` binary
//! and changed only through [`apply`] and [`import`]. Desktops and the
//! phone are its clients (design/host-owned-state.md).
//!
//! Phase 2 holds tasks only. Each [`Task`]'s `project` is the project's
//! absolute DIRECTORY on the host, never a desktop's `ssh://alias/dir` key:
//! the host does not know which alias a client used.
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

use serde::{Deserialize, Serialize};

use crate::config::persist::try_write_toml;
use crate::config::schedule::{Task, agent_prompt};
use crate::util::due;

/// The file's shape. A binary refuses to WRITE a file of a newer format
/// (an older TuxFlow's binary would drop what it does not know), and the
/// desktop never installs an older binary over a newer one.
pub const FORMAT: u32 = 1;

/// Overrides where the file lives — tests and the e2e sandbox.
pub const DIR_ENV: &str = "TUXFLOW_HOST_DIR";

const STATE_FILE: &str = "host.toml";
const LOCK_FILE: &str = "host.lock";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostState {
    #[serde(default)]
    pub format: u32,
    /// +1 on every change that changed something: what clients poll, and
    /// how a desktop tells a stale answer from a newer one.
    #[serde(default)]
    pub generation: u64,
    /// By id, as in `schedule.toml`; `project` is the directory.
    #[serde(default)]
    pub tasks: BTreeMap<String, Task>,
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
            Op::ForgetProject { .. } | Op::Prune { .. } => false,
        }
    }
}

impl HostState {
    /// Apply one op; whether it changed anything.
    pub fn apply(&mut self, op: &Op) -> bool {
        match op {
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

/// The file as it is now, without the lock: the rename that writes it is
/// atomic, so a reader never sees half of one.
pub fn read(dir: &Path) -> Result<Snapshot, String> {
    let path = dir.join(STATE_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Snapshot::default()),
        Err(e) => return Err(format!("reading {}: {e}", path.display())),
    };
    let state: HostState =
        toml::from_str(&text).map_err(|e| format!("parsing {}: {e}", path.display()))?;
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
    if snapshot.state.apply_all(ops) {
        snapshot.state.format = FORMAT;
        try_write_toml(&snapshot.state, &dir.join(STATE_FILE))?;
    }
    Ok(snapshot)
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
        tasks: BTreeMap::new(),
    };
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
            "format = 2\ngeneration = 7\n[tasks]\n",
        )
        .unwrap();
        let err = apply(dir.path(), &[add("1", task("/srv/app", "a", "2026-12-21"))]);
        assert!(err.unwrap_err().contains("update TuxFlow"));
        let text = std::fs::read_to_string(dir.path().join(STATE_FILE)).unwrap();
        assert!(text.starts_with("format = 2"));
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
