//! The schedule: dated tasks per project, in `~/.config/tuxflow/schedule.toml`.
//!
//! A synced file like `projects.toml`, saved through
//! [`persist::save_merged`](super::persist::save_merged) — and shaped for
//! it. Tasks are a MAP by id, never a list: the merge goes key by key
//! through tables but replaces a list of tables whole, so a list would let
//! the machine that saves last erase a task the other one added. Ids are
//! the creation time in nanoseconds, which two machines cannot share in
//! practice and which keeps the file in the order tasks were written.
//!
//! Dates are the user's wall clock (`2026-12-14`, `09:00`), not instants:
//! "Monday at nine" means the same on every machine and reads in the file.
//!
//! A host that keeps its own tasks (crate::host, design/host-owned-state.md)
//! is folded in beside the file: its tasks are listed, reminded and changed
//! through the same methods, keyed `ssh://host/dir` like every remote
//! project here, but a change to one becomes an [`Op`] for that host
//! ([`Schedule::take_host_ops`]) instead of a write to this file. The
//! file's own tasks for such a host, the copy it was first imported from,
//! are hidden at once and leave the file when the host has confirmed
//! everything sent to it ([`Schedule::retire_copies`]).
//!
//! Unlike the other synced files this one is re-read while the app runs
//! (every save ends by reading the file back, and the app reloads when the
//! file's mtime moves). That is safe because every change saves at once, so
//! memory never holds an edit the file lacks — and it is needed, because a
//! task added on the laptop has to remind on the desk machine too.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};

use crate::config::persist::{Baseline, config_file, read_toml, save_merged};
use crate::host::{HostState, Mirror, Op};
use crate::util::due::{self, DATE_FORMAT, TIME_FORMAT};

/// How long a finished task stays in the file. It is only SHOWN on the day
/// it was finished; the rest of the month is there so a mistaken tick on
/// another machine can still be found by hand.
pub const DONE_KEPT_DAYS: i64 = 30;

/// How many days ahead a task starts to show on its project's card.
pub const HINT_DAYS: i64 = 7;

/// One task. Every field defaults, because the merge can leave a table
/// holding only the fields one machine touched after another deleted the
/// task — a required field there would fail the WHOLE file's parse and
/// show an empty schedule. Such leftovers are dropped by [`Task::valid`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// `ProjectLocation::key()` of the project it belongs to.
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub title: String,
    /// A few lines on what it involves; absent = none. Kept as typed, line
    /// breaks included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// [`DATE_FORMAT`].
    #[serde(default)]
    pub date: String,
    /// [`TIME_FORMAT`]; absent = any time that day (and no reminder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// The day it was ticked off ([`DATE_FORMAT`]); absent = open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<String>,
}

impl Task {
    pub fn day(&self) -> Option<NaiveDate> {
        due::stored_date(&self.date)
    }

    pub fn clock(&self) -> Option<NaiveTime> {
        self.time.as_deref().and_then(due::stored_time)
    }

    pub fn is_done(&self) -> bool {
        self.done.is_some()
    }

    /// The notes' first line: what a one-line row has room for.
    pub fn notes_line(&self) -> Option<&str> {
        self.notes
            .as_deref()?
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
    }

    pub fn is_late(&self, now: NaiveDateTime) -> bool {
        !self.is_done()
            && self
                .day()
                .is_some_and(|day| due::is_late(day, self.clock(), now))
    }

    /// Whole enough to show: a project, a title and a real date.
    pub fn valid(&self) -> bool {
        !self.project.is_empty() && !self.title.trim().is_empty() && self.day().is_some()
    }

    /// Finished long enough ago to leave the file.
    pub fn expired(&self, today: NaiveDate) -> bool {
        self.done
            .as_deref()
            .and_then(due::stored_date)
            .is_some_and(|done| (today - done).num_days() > DONE_KEPT_DAYS)
    }

    /// Earliest first; within a day, timed tasks before the untimed.
    fn order(&self) -> (Option<NaiveDate>, bool, Option<NaiveTime>) {
        (self.day(), self.clock().is_none(), self.clock())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Schedule {
    /// Always serialized, even empty: a key missing from the merge baseline
    /// is written WHOLE on the next save, which would replace every task
    /// another machine added in the meantime.
    #[serde(default)]
    pub tasks: BTreeMap<String, Task>,
    /// The file every mutation writes to; `None` (what `default()` gives)
    /// means nowhere, as in [`SavedProjects`](super::projects::SavedProjects).
    #[serde(skip)]
    path: Option<PathBuf>,
    #[serde(skip)]
    baseline: Baseline,
    /// The file's mtime as of our last read — see [`Self::changed_on_disk`].
    #[serde(skip)]
    seen: Option<SystemTime>,
    /// The day this instance believes it is: what "finished today" and the
    /// expiry of old finished tasks are judged against.
    #[serde(skip)]
    today: NaiveDate,
    /// Hosts that keep their own tasks, by the alias in their projects'
    /// keys. Never saved here: the host's file is theirs.
    #[serde(skip)]
    hosts: BTreeMap<String, HostTasks>,
}

/// One host's tasks as this desktop sees them ([`Mirror`]).
#[derive(Debug, Clone, Default)]
struct HostTasks {
    mirror: Mirror,
    /// The mirror's view, filed under `ssh://host/dir` keys.
    view: BTreeMap<String, Task>,
}

impl HostTasks {
    fn rebuild(&mut self, host: &str, today: NaiveDate) {
        self.view = self
            .mirror
            .view()
            .tasks
            .into_iter()
            .filter(|(_, task)| task.valid() && !task.expired(today))
            .map(|(id, mut task)| {
                task.project = remote_key(host, &task.project);
                (id, task)
            })
            .collect();
    }
}

/// `ssh://host/dir` → `(host, dir)`: the key a remote project has
/// everywhere on a desktop (core's `ProjectLocation::key`).
pub fn split_remote_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("ssh://")?;
    let slash = rest.find('/')?;
    Some((&rest[..slash], &rest[slash..]))
}

/// Whether `key` names a project on `host`.
pub(crate) fn on_host(key: &str, host: &str) -> bool {
    split_remote_key(key).is_some_and(|(h, _)| h == host)
}

pub(crate) fn remote_key(host: &str, dir: &str) -> String {
    format!("ssh://{host}{dir}")
}

/// Where a task lives.
enum Home {
    Local,
    Host(String),
}

impl Schedule {
    pub fn load() -> Self {
        Self::load_from(config_file("schedule.toml"), due::now_local().date())
    }

    /// Load from an explicit file and bind every later mutation to it — the
    /// only way a test should obtain a `Schedule` it means to change.
    pub fn load_from(path: impl Into<PathBuf>, today: NaiveDate) -> Self {
        let path = path.into();
        let mut schedule: Self = read_toml(&path, "schedule").unwrap_or_default();
        // The baseline is the file AS PARSED, taken before anything is
        // dropped below: what is dropped is then "removed here", and the
        // next save takes it out of the file too.
        schedule.baseline = Baseline::of(&schedule);
        schedule.tasks.retain(|id, task| {
            let keep = task.valid() && !task.expired(today);
            if !task.valid() {
                log::warn!("schedule: dropping incomplete task {id}");
            }
            keep
        });
        schedule.seen = modified(&path);
        schedule.path = Some(path);
        schedule.today = today;
        schedule
    }

    /// Persist, then read the file back: after a save, memory holds what
    /// the file holds, including whatever another machine synced in since
    /// our last read. An unbound instance writes nothing.
    fn save(&mut self) {
        let Some(path) = self.path.clone() else {
            log::error!(
                "Schedule::save() on an unbound instance — ignored. \
                 Use load() in the app, or load_from(tmp, today) in tests."
            );
            return;
        };
        let mut baseline = std::mem::take(&mut self.baseline);
        save_merged(self, &mut baseline, &path, "schedule", &[]);
        self.reread(path);
    }

    /// Take the file as it is now, keeping the hosts (which it never holds).
    fn reread(&mut self, path: PathBuf) {
        let hosts = std::mem::take(&mut self.hosts);
        *self = Self::load_from(path, self.today);
        self.hosts = hosts;
    }

    /// Whether the file moved since we last read it (a sync tool wrote it).
    pub fn changed_on_disk(&self) -> bool {
        self.path
            .as_deref()
            .is_some_and(|path| modified(path) != self.seen)
    }

    /// Take the file as it is now. Loses nothing: every change is saved the
    /// moment it is made.
    pub fn reload(&mut self) {
        if let Some(path) = self.path.clone() {
            self.reread(path);
        }
    }

    /// Tell the schedule the day changed (the app's tick, past midnight).
    pub fn set_today(&mut self, today: NaiveDate) {
        if today == self.today {
            return;
        }
        self.today = today;
        for (host, tasks) in &mut self.hosts {
            tasks.rebuild(host, today);
        }
    }

    /// Every task shown: this file's, except those of a host that keeps
    /// its own, and every such host's.
    pub fn all(&self) -> impl Iterator<Item = (&String, &Task)> {
        self.tasks
            .iter()
            .filter(|(_, task)| !self.host_owned(&task.project))
            .chain(self.hosts.values().flat_map(|host| host.view.iter()))
    }

    pub fn get(&self, id: &str) -> Option<&Task> {
        match self.home(id)? {
            Home::Local => self.tasks.get(id),
            Home::Host(host) => self.hosts.get(&host)?.view.get(id),
        }
    }

    /// Whether `key`'s project is on a host that keeps its own tasks.
    fn host_owned(&self, key: &str) -> bool {
        split_remote_key(key).is_some_and(|(host, _)| self.hosts.contains_key(host))
    }

    fn home(&self, id: &str) -> Option<Home> {
        if let Some((host, _)) = self.hosts.iter().find(|(_, h)| h.view.contains_key(id)) {
            return Some(Home::Host(host.clone()));
        }
        self.tasks
            .get(id)
            .filter(|task| !self.host_owned(&task.project))
            .map(|_| Home::Local)
    }

    /// Queue `op` for `host` and show it at once.
    fn queue(&mut self, host: &str, op: Op) {
        let today = self.today;
        let Some(tasks) = self.hosts.get_mut(host) else {
            return;
        };
        tasks.mirror.queue(op);
        tasks.rebuild(host, today);
    }

    /// File `task` (desktop-keyed) under `id` where its project lives:
    /// this file, or its host as a whole-task write.
    fn put(&mut self, id: &str, mut task: Task) {
        match split_remote_key(&task.project)
            .filter(|(host, _)| self.hosts.contains_key(*host))
            .map(|(host, dir)| (host.to_string(), dir.to_string()))
        {
            Some((host, dir)) => {
                task.project = dir;
                self.queue(
                    &host,
                    Op::SetTask {
                        id: id.to_string(),
                        task,
                    },
                );
            }
            None => {
                self.tasks.insert(id.to_string(), task);
                self.save();
            }
        }
    }

    fn take_out(&mut self, id: &str, home: Home) {
        match home {
            Home::Local => {
                if self.tasks.remove(id).is_some() {
                    self.save();
                }
            }
            Home::Host(host) => self.queue(&host, Op::RemoveTask { id: id.to_string() }),
        }
    }

    /// Add a task; returns its id.
    pub fn add(
        &mut self,
        project: &str,
        title: &str,
        date: NaiveDate,
        time: Option<NaiveTime>,
        notes: &str,
    ) -> String {
        let mut stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        while self.tasks.contains_key(&format!("{stamp:x}"))
            || self.get(&format!("{stamp:x}")).is_some()
        {
            stamp += 1;
        }
        let id = format!("{stamp:x}");
        let task = Task {
            project: project.to_string(),
            title: title.trim().to_string(),
            notes: stored_notes(notes),
            date: date.format(DATE_FORMAT).to_string(),
            time: time.map(|t| t.format(TIME_FORMAT).to_string()),
            done: None,
        };
        match split_remote_key(project).filter(|(host, _)| self.hosts.contains_key(*host)) {
            Some((host, dir)) => {
                let (host, dir) = (host.to_string(), dir.to_string());
                self.queue(
                    &host,
                    Op::AddTask {
                        id: id.clone(),
                        task: Task {
                            project: dir,
                            ..task
                        },
                    },
                );
            }
            None => {
                self.tasks.insert(id.clone(), task);
                self.save();
            }
        }
        id
    }

    /// Rewrite a task's editable fields. False if it is gone.
    pub fn edit(
        &mut self,
        id: &str,
        project: &str,
        title: &str,
        date: NaiveDate,
        time: Option<NaiveTime>,
        notes: &str,
    ) -> bool {
        let (Some(home), Some(old)) = (self.home(id), self.get(id).cloned()) else {
            return false;
        };
        let task = Task {
            project: project.to_string(),
            title: title.trim().to_string(),
            notes: stored_notes(notes),
            date: date.format(DATE_FORMAT).to_string(),
            time: time.map(|t| t.format(TIME_FORMAT).to_string()),
            done: old.done,
        };
        // Moved to a project that lives elsewhere (this file ↔ a host, or
        // another host): out of the old home first, keeping its id.
        let host_of = |key: &str| {
            split_remote_key(key)
                .map(|(host, _)| host.to_string())
                .filter(|host| self.hosts.contains_key(host))
        };
        if host_of(&old.project) != host_of(project) {
            self.take_out(id, home);
        }
        self.put(id, task);
        true
    }

    /// Tick a task off, or open it again. False if it is gone.
    pub fn set_done(&mut self, id: &str, done: bool) -> bool {
        let today = self.today.format(DATE_FORMAT).to_string();
        let done = done.then_some(today);
        match self.home(id) {
            None => false,
            Some(Home::Host(host)) => {
                self.queue(
                    &host,
                    Op::SetDone {
                        id: id.to_string(),
                        done,
                    },
                );
                true
            }
            Some(Home::Local) => {
                if let Some(task) = self.tasks.get_mut(id) {
                    task.done = done;
                }
                self.save();
                true
            }
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let Some(home) = self.home(id) else {
            return false;
        };
        self.take_out(id, home);
        true
    }

    /// Drop every task of a project that left the workspace — on its host
    /// too, when the host keeps its own.
    pub fn forget_project(&mut self, key: &str) {
        if let Some((host, dir)) = split_remote_key(key)
            .filter(|(host, _)| self.hosts.contains_key(*host))
            .map(|(host, dir)| (host.to_string(), dir.to_string()))
        {
            self.queue(&host, Op::ForgetProject { dir });
        }
        let before = self.tasks.len();
        self.tasks.retain(|_, task| task.project != key);
        if self.tasks.len() != before {
            self.save();
        }
    }

    /// Start taking `host`'s tasks from its own file: a connect's answer,
    /// or the copy cached from an earlier run. Unconfirmed changes are kept
    /// and replayed over it. From now on this file's tasks for the host are
    /// hidden.
    pub fn adopt_host(&mut self, host: &str, state: HostState) {
        let today = self.today;
        let tasks = self.hosts.entry(host.to_string()).or_default();
        tasks.mirror.adopt(state);
        tasks.rebuild(host, today);
        self.prune_host(host);
    }

    /// The host answered: `state` replaces what it confirmed unless it is
    /// older (answers can cross), and the ops up to `acked` are done.
    pub fn host_answered(&mut self, host: &str, state: HostState, acked: Option<u64>) {
        let today = self.today;
        let Some(tasks) = self.hosts.get_mut(host) else {
            return;
        };
        tasks.mirror.answered(state, acked);
        tasks.rebuild(host, today);
        self.prune_host(host);
    }

    /// The ops handed to the worker up to `through` did not reach `host`:
    /// they are dropped and the screen goes back to what the host holds.
    /// Returns how many changes were lost.
    pub fn host_refused(&mut self, host: &str, through: u64) -> usize {
        let today = self.today;
        let Some(tasks) = self.hosts.get_mut(host) else {
            return 0;
        };
        let lost = tasks.mirror.refused(through);
        tasks.rebuild(host, today);
        lost
    }

    /// The changes for `host` not yet handed to the worker, marked handed:
    /// `(last sequence number, ops)` — the number goes back with the answer.
    pub fn take_host_ops(&mut self, host: &str) -> Option<(u64, Vec<Op>)> {
        self.hosts.get_mut(host)?.mirror.take()
    }

    /// Whether `host` keeps its own tasks.
    pub fn owns_host(&self, host: &str) -> bool {
        self.hosts.contains_key(host)
    }

    /// Right after [`Self::adopt_host`] for a host this file still held the
    /// tasks of: send what changed here since `first` (what the connect
    /// started the host from) — a task added, edited, ticked or removed
    /// while the connect was under way went to this file, which is hidden
    /// for the host from now on. Only the difference from `first`, so a
    /// change another client made on the host is never undone.
    pub fn carry_local_changes(&mut self, host: &str, first: &HostState) {
        let now = self.local_tasks_for(host);
        let mut ops: Vec<Op> = now
            .tasks
            .iter()
            .filter(|(id, task)| first.tasks.get(*id) != Some(*task))
            .map(|(id, task)| Op::SetTask {
                id: id.clone(),
                task: task.clone(),
            })
            .collect();
        ops.extend(
            first
                .tasks
                .keys()
                .filter(|id| !now.tasks.contains_key(*id))
                .map(|id| Op::RemoveTask { id: id.clone() }),
        );
        for op in ops {
            self.queue(host, op);
        }
    }

    /// Whether this file still holds a copy of tasks `host` keeps now, with
    /// nothing sent there left unconfirmed. Ask after the host ANSWERED: a
    /// cached state alone does not say it still has them.
    pub fn has_copies(&self, host: &str) -> bool {
        self.hosts
            .get(host)
            .is_some_and(|tasks| tasks.mirror.settled())
            && self.tasks.values().any(|task| on_host(&task.project, host))
    }

    /// Take the copies [`Self::has_copies`] tells of out of this file.
    pub fn retire_copies(&mut self, host: &str) {
        if self.has_copies(host) {
            self.tasks.retain(|_, task| !on_host(&task.project, host));
            self.save();
        }
    }

    /// Whether `host` has changes not yet handed to the worker.
    pub fn has_host_ops(&self, host: &str) -> bool {
        self.hosts
            .get(host)
            .is_some_and(|tasks| tasks.mirror.has_unsent())
    }

    /// Hosts that keep their own tasks.
    pub fn owned_hosts(&self) -> impl Iterator<Item = &str> {
        self.hosts.keys().map(String::as_str)
    }

    /// What `host` last confirmed (for the offline copy).
    pub fn host_confirmed(&self, host: &str) -> Option<&HostState> {
        self.hosts.get(host).map(|tasks| tasks.mirror.confirmed())
    }

    /// This file's tasks for `host`, as the host's file keeps them — what a
    /// host that has none yet is started from.
    pub fn local_tasks_for(&self, host: &str) -> HostState {
        let tasks = self
            .tasks
            .iter()
            .filter(|(_, task)| !task.expired(self.today))
            .filter_map(|(id, task)| {
                let (h, dir) = split_remote_key(&task.project)?;
                (h == host).then(|| {
                    (
                        id.clone(),
                        Task {
                            project: dir.to_string(),
                            ..task.clone()
                        },
                    )
                })
            })
            .collect();
        HostState {
            tasks,
            ..HostState::default()
        }
    }

    /// Ask a host to drop finished tasks past their keep, once.
    fn prune_host(&mut self, host: &str) {
        let today = self.today;
        let Some(tasks) = self.hosts.get(host) else {
            return;
        };
        let asked = tasks
            .mirror
            .pending()
            .any(|op| matches!(op, Op::Prune { .. }));
        if !asked && tasks.mirror.confirmed().needs_prune(today) {
            self.queue(
                host,
                Op::Prune {
                    today: today.format(DATE_FORMAT).to_string(),
                },
            );
        }
    }

    /// What the agenda lists, earliest first: every open task, plus the
    /// ones finished today (so a mistaken tick can be undone in place).
    pub fn listed(&self) -> Vec<(&str, &Task)> {
        let today = self.today.format(DATE_FORMAT).to_string();
        let mut tasks: Vec<(&str, &Task)> = self
            .all()
            .filter(|(_, task)| task.done.as_ref().is_none_or(|done| *done == today))
            .map(|(id, task)| (id.as_str(), task))
            .collect();
        tasks.sort_by_key(|(_, task)| task.order());
        tasks
    }

    /// A project's open tasks, earliest first.
    pub fn open_for(&self, key: &str) -> Vec<(&str, &Task)> {
        let mut tasks: Vec<(&str, &Task)> = self
            .all()
            .filter(|(_, task)| task.project == key && !task.is_done())
            .map(|(id, task)| (id.as_str(), task))
            .collect();
        tasks.sort_by_key(|(_, task)| task.order());
        tasks
    }

    /// The project's most pressing open task: the earliest one, which is
    /// the oldest overdue one while anything is overdue.
    pub fn next_for(&self, key: &str) -> Option<(&str, &Task)> {
        self.all()
            .filter(|(_, task)| task.project == key && !task.is_done())
            .min_by_key(|(_, task)| task.order())
            .map(|(id, task)| (id.as_str(), task))
    }

    /// Open tasks whose time passed between two looks at the clock — the
    /// ones to remind about now. Only tasks with a time: one due "some
    /// time that day" has no moment to interrupt at.
    pub fn came_due(&self, prev: NaiveDateTime, now: NaiveDateTime) -> Vec<&Task> {
        self.all()
            .map(|(_, task)| task)
            .filter(|task| !task.is_done())
            .filter(|task| match (task.day(), task.clock()) {
                (Some(day), Some(clock)) => due::came_due(prev, now, day, clock),
                _ => false,
            })
            .collect()
    }

    /// The task a project's card should mention, if any: its next one,
    /// once that is overdue or no more than [`HINT_DAYS`] away.
    pub fn hint_for(&self, key: &str, today: NaiveDate) -> Option<&Task> {
        let (_, task) = self.next_for(key)?;
        let near = (task.day()? - today).num_days() <= HINT_DAYS;
        near.then_some(task)
    }

    /// Open tasks that are late, and open tasks due today that are not.
    pub fn counts(&self, now: NaiveDateTime) -> (usize, usize) {
        let open = || {
            self.all()
                .map(|(_, task)| task)
                .filter(|task| !task.is_done())
        };
        let late = open().filter(|task| task.is_late(now)).count();
        let today = open()
            .filter(|task| task.day() == Some(now.date()) && !task.is_late(now))
            .count();
        (late, today)
    }
}

/// What an agent is handed when the user sends it a task from the
/// schedule: the title, the notes, and the id with the way to tick it off,
/// so the agenda clears itself when the work is done. The tool is named
/// conditionally — an agent without TuxFlow's MCP server still gets a
/// task it can do, and a sentence it can ignore.
pub fn agent_prompt(id: &str, task: &Task) -> String {
    let mut prompt = task.title.trim().to_string();
    if let Some(notes) = task
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        prompt.push_str("\n\n");
        prompt.push_str(notes);
    }
    prompt.push_str(&format!(
        "\n\n(This is task {id} from the user's TuxFlow schedule. When it is done, \
         tick it off with the complete_task tool and that id, if you have it.)"
    ));
    prompt
}

/// Notes as the file holds them: trimmed, and absent rather than empty.
fn stored_notes(notes: &str) -> Option<String> {
    let notes = notes.trim();
    (!notes.is_empty()).then(|| notes.to_string())
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
    }

    fn at(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    fn today() -> NaiveDate {
        day(10)
    }

    fn file() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedule.toml");
        (dir, path)
    }

    #[test]
    fn a_default_instance_is_unbound_and_writes_nothing() {
        let mut schedule = Schedule::default();
        schedule.add("/p", "Ship it", day(14), None, "");
        assert!(!schedule.changed_on_disk());
        schedule.reload();
        assert_eq!(schedule.tasks.len(), 1);
    }

    #[test]
    fn a_task_round_trips_through_the_file() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        let id = schedule.add(
            "ssh://host/srv/shop",
            "  Release 2.6 ",
            day(14),
            Some(at(9, 0)),
            "",
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(&format!("[tasks.{id}]")), "{text}");
        assert!(text.contains("date = \"2026-12-14\""), "{text}");
        assert!(text.contains("time = \"09:00\""), "{text}");

        let again = Schedule::load_from(&path, today());
        let task = &again.tasks[&id];
        assert_eq!(task.title, "Release 2.6");
        assert_eq!(task.project, "ssh://host/srv/shop");
        assert_eq!(task.day(), Some(day(14)));
        assert_eq!(task.clock(), Some(at(9, 0)));
        assert!(!task.is_done());
    }

    #[test]
    fn two_machines_adding_tasks_keep_both() {
        let (_dir, path) = file();
        let mut desk = Schedule::load_from(&path, today());
        let mut laptop = Schedule::load_from(&path, today());
        let a = desk.add("/p", "From the desk", day(14), None, "");
        let b = laptop.add("/p", "From the laptop", day(15), None, "");
        // The laptop's save merged onto the desk's file, and read it back.
        assert!(laptop.tasks.contains_key(&a));
        let merged = Schedule::load_from(&path, today());
        assert!(merged.tasks.contains_key(&a) && merged.tasks.contains_key(&b));
    }

    #[test]
    fn edits_of_different_tasks_on_two_machines_both_land() {
        let (_dir, path) = file();
        let mut desk = Schedule::load_from(&path, today());
        let a = desk.add("/p", "One", day(14), None, "");
        let b = desk.add("/p", "Two", day(15), None, "");
        let mut laptop = Schedule::load_from(&path, today());
        assert!(desk.set_done(&a, true));
        assert!(laptop.edit(&b, "/p", "Two, renamed", day(16), Some(at(8, 30)), ""));
        let merged = Schedule::load_from(&path, today());
        assert!(merged.tasks[&a].is_done());
        assert_eq!(merged.tasks[&b].title, "Two, renamed");
        assert_eq!(merged.tasks[&b].clock(), Some(at(8, 30)));
    }

    #[test]
    fn a_leftover_partial_task_is_ignored_then_cleaned_up() {
        let (_dir, path) = file();
        std::fs::write(
            &path,
            "[tasks.aa]\ndone = \"2026-12-09\"\n\n\
             [tasks.bb]\nproject = \"/p\"\ntitle = \"Real\"\ndate = \"2026-12-14\"\n\n\
             [tasks.cc]\nproject = \"/p\"\ntitle = \"Bad date\"\ndate = \"14.12.\"\n",
        )
        .unwrap();
        let mut schedule = Schedule::load_from(&path, today());
        assert_eq!(schedule.tasks.keys().collect::<Vec<_>>(), ["bb"]);
        // Untouched until something is saved…
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("[tasks.aa]")
        );
        // …and then gone from the file as well.
        schedule.set_done("bb", true);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("tasks.aa") && !text.contains("tasks.cc"),
            "{text}"
        );
        assert!(text.contains("[tasks.bb]"), "{text}");
    }

    #[test]
    fn clearing_a_time_removes_the_key() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        let id = schedule.add("/p", "Timed", day(14), Some(at(9, 0)), "");
        assert!(schedule.edit(&id, "/p", "Timed", day(14), None, ""));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("time"), "{text}");
        assert_eq!(Schedule::load_from(&path, today()).tasks[&id].clock(), None);
    }

    #[test]
    fn notes_keep_their_lines_and_an_emptied_note_leaves_the_file() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        let noted = "Freeze deploys first.\nThen flip DNS, \"TTL\" 300.";
        let id = schedule.add("/p", "Switchover", day(14), None, &format!("\n{noted}\n "));
        let bare = schedule.add("/p", "No notes", day(15), None, "  ");
        let again = Schedule::load_from(&path, today());
        assert_eq!(again.tasks[&id].notes.as_deref(), Some(noted));
        assert_eq!(again.tasks[&id].notes_line(), Some("Freeze deploys first."));
        assert_eq!(again.tasks[&bare].notes, None);
        assert_eq!(again.tasks[&bare].notes_line(), None);

        assert!(schedule.edit(&id, "/p", "Switchover", day(14), None, ""));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("notes ="), "{text}");
    }

    #[test]
    fn a_note_written_on_one_machine_survives_a_tick_on_the_other() {
        let (_dir, path) = file();
        let mut desk = Schedule::load_from(&path, today());
        let id = desk.add("/p", "Switchover", day(14), None, "");
        let mut laptop = Schedule::load_from(&path, today());
        assert!(desk.edit(&id, "/p", "Switchover", day(14), None, "Flip DNS."));
        assert!(laptop.set_done(&id, true));
        let merged = Schedule::load_from(&path, today());
        assert_eq!(merged.tasks[&id].notes.as_deref(), Some("Flip DNS."));
        assert!(merged.tasks[&id].is_done());
    }

    #[test]
    fn done_shows_for_the_day_and_leaves_after_a_month() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        let id = schedule.add("/p", "Ticked", day(9), None, "");
        schedule.set_done(&id, true);
        assert_eq!(schedule.listed().len(), 1);
        assert!(schedule.open_for("/p").is_empty());
        // Opened again in place.
        schedule.set_done(&id, false);
        assert_eq!(schedule.open_for("/p").len(), 1);
        schedule.set_done(&id, true);

        let tomorrow = Schedule::load_from(&path, day(11));
        assert!(tomorrow.tasks.contains_key(&id));
        assert!(tomorrow.listed().is_empty());

        let later = today() + chrono::Duration::days(DONE_KEPT_DAYS + 1);
        assert!(Schedule::load_from(&path, later).tasks.is_empty());
    }

    #[test]
    fn the_next_task_is_the_earliest_open_one() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        schedule.add("/p", "Next week", day(14), None, "");
        let untimed = schedule.add("/p", "Today, any time", day(10), None, "");
        let timed = schedule.add("/p", "Today at three", day(10), Some(at(15, 0)), "");
        schedule.add("/other", "Elsewhere", day(1), None, "");
        assert_eq!(
            schedule.next_for("/p").map(|(id, _)| id),
            Some(timed.as_str())
        );
        schedule.set_done(&timed, true);
        assert_eq!(
            schedule.next_for("/p").map(|(id, _)| id),
            Some(untimed.as_str())
        );
        let late = schedule.add("/p", "Overdue", day(8), None, "");
        assert_eq!(
            schedule.next_for("/p").map(|(id, _)| id),
            Some(late.as_str())
        );
        assert_eq!(schedule.next_for("/none"), None);

        let titles: Vec<&str> = schedule
            .open_for("/p")
            .iter()
            .map(|(_, t)| t.title.as_str())
            .collect();
        assert_eq!(titles, ["Overdue", "Today, any time", "Next week"]);
    }

    #[test]
    fn reminders_are_for_open_timed_tasks_whose_time_just_passed() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        schedule.add("/p", "At three", day(10), Some(at(15, 0)), "");
        schedule.add("/p", "At four", day(10), Some(at(16, 0)), "");
        schedule.add("/p", "Some time today", day(10), None, "");
        let done = schedule.add("/p", "At three, done", day(10), Some(at(15, 0)), "");
        schedule.set_done(&done, true);
        let between = |from: NaiveTime, to: NaiveTime| -> Vec<&str> {
            schedule
                .came_due(today().and_time(from), today().and_time(to))
                .iter()
                .map(|task| task.title.as_str())
                .collect()
        };
        assert_eq!(between(at(14, 59), at(15, 0)), ["At three"]);
        assert!(between(at(15, 0), at(15, 1)).is_empty());
        assert_eq!(between(at(14, 0), at(17, 0)).len(), 2);
    }

    #[test]
    fn a_card_mentions_only_what_is_near() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        schedule.add("/far", "In two weeks", day(24), None, "");
        schedule.add("/near", "In a week", day(17), None, "");
        schedule.add("/late", "Last week", day(3), None, "");
        let done = schedule.add("/done", "Finished", day(10), None, "");
        schedule.set_done(&done, true);
        let title = |key| {
            schedule
                .hint_for(key, today())
                .map(|task| task.title.as_str())
        };
        assert_eq!(title("/far"), None);
        assert_eq!(title("/near"), Some("In a week"));
        assert_eq!(title("/late"), Some("Last week"));
        assert_eq!(title("/done"), None);
    }

    #[test]
    fn counts_split_late_from_still_due_today() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        schedule.add("/p", "Two days ago", day(8), None, "");
        schedule.add("/p", "This morning", day(10), Some(at(9, 0)), "");
        schedule.add("/p", "This afternoon", day(10), Some(at(15, 0)), "");
        schedule.add("/p", "Some time today", day(10), None, "");
        schedule.add("/p", "Next week", day(14), None, "");
        let done = schedule.add("/p", "Done already", day(10), None, "");
        schedule.set_done(&done, true);
        assert_eq!(schedule.counts(today().and_time(at(11, 0))), (2, 2));
    }

    #[test]
    fn a_removed_project_takes_its_tasks() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        schedule.add("/gone", "A", day(14), None, "");
        schedule.add("/gone", "B", day(15), None, "");
        let kept = schedule.add("/kept", "C", day(16), None, "");
        schedule.forget_project("/gone");
        let again = Schedule::load_from(&path, today());
        assert_eq!(again.tasks.keys().collect::<Vec<_>>(), [&kept]);
    }

    #[test]
    fn a_change_from_outside_is_noticed_and_picked_up() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        schedule.add("/p", "Ours", day(14), None, "");
        assert!(!schedule.changed_on_disk());

        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(
            "\n[tasks.ff]\nproject = \"/p\"\ntitle = \"Synced in\"\ndate = \"2026-12-15\"\n",
        );
        std::fs::write(&path, text).unwrap();
        // Same-tick writes can share an mtime on coarse filesystems.
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();

        assert!(schedule.changed_on_disk());
        schedule.reload();
        assert!(schedule.tasks.contains_key("ff"));
        assert!(!schedule.changed_on_disk());
    }

    #[test]
    fn saving_without_a_change_leaves_the_file_byte_identical() {
        let (_dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        let id = schedule.add("/p", "Same", day(14), Some(at(9, 0)), "");
        let before = std::fs::read(&path).unwrap();
        assert!(schedule.edit(&id, "/p", "Same", day(14), Some(at(9, 0)), ""));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    // ---- a host that keeps its own tasks ----

    const APP: &str = "ssh://vps/srv/app";

    /// A schedule with one local task and one task for `vps` in the file,
    /// then `vps` folded in from the state its import would have made.
    fn with_host() -> (tempfile::TempDir, Schedule, String, String) {
        let (dir, path) = file();
        let mut schedule = Schedule::load_from(&path, today());
        let local = schedule.add("/home/me/site", "Local one", day(12), None, "");
        let remote = schedule.add(APP, "Renew cert", day(14), Some(at(9, 0)), "");
        let mut first = schedule.local_tasks_for("vps");
        first.generation = 1;
        schedule.adopt_host("vps", first);
        (dir, schedule, local, remote)
    }

    #[test]
    fn a_hosts_tasks_are_imported_by_directory_and_shown_by_key() {
        let (_dir, schedule, _, remote) = with_host();
        let first = schedule.local_tasks_for("vps");
        assert_eq!(first.tasks[&remote].project, "/srv/app");
        // Shown once — the host's copy, the file's own hidden — under the key.
        assert_eq!(schedule.listed().len(), 2);
        assert_eq!(schedule.get(&remote).unwrap().project, APP);
        assert_eq!(schedule.open_for(APP).len(), 1);
    }

    #[test]
    fn changes_to_a_hosts_task_become_ops_and_leave_the_file_alone() {
        let (_dir, mut schedule, _, remote) = with_host();
        let path = schedule.path.clone().unwrap();
        let before = std::fs::read(&path).unwrap();

        assert!(schedule.set_done(&remote, true));
        let added = schedule.add(APP, "Rotate keys", day(15), None, "");
        assert!(schedule.edit(&added, APP, "Rotate all keys", day(16), None, "first"));
        // Shown at once...
        assert!(schedule.get(&remote).unwrap().is_done());
        assert_eq!(schedule.get(&added).unwrap().title, "Rotate all keys");
        // ...as ops for the host, the file untouched.
        let (through, ops) = schedule.take_host_ops("vps").unwrap();
        assert_eq!(through, 3);
        assert!(
            matches!(&ops[0], Op::SetDone { id, done: Some(d) } if *id == remote && d == "2026-12-10")
        );
        assert!(matches!(&ops[1], Op::AddTask { task, .. } if task.project == "/srv/app"));
        assert!(
            matches!(&ops[2], Op::SetTask { task, .. } if task.notes.as_deref() == Some("first"))
        );
        assert!(schedule.take_host_ops("vps").is_none());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn the_hosts_answer_confirms_and_unconfirmed_changes_stay_on_top() {
        let (_dir, mut schedule, _, remote) = with_host();
        schedule.set_done(&remote, true);
        let (through, ops) = schedule.take_host_ops("vps").unwrap();
        schedule.remove(&remote); // after the batch went out
        let mut host = schedule.host_confirmed("vps").unwrap().clone();
        host.apply_all(&ops);
        schedule.host_answered("vps", host.clone(), Some(through));
        // The removal is not confirmed yet and still shows.
        assert!(schedule.get(&remote).is_none());
        // An older answer arriving late changes nothing.
        let mut stale = host.clone();
        stale.generation = 0;
        stale.tasks.clear();
        schedule.host_answered("vps", stale, None);
        assert_eq!(schedule.host_confirmed("vps").unwrap(), &host);
    }

    #[test]
    fn a_refused_batch_falls_back_to_what_the_host_holds() {
        let (_dir, mut schedule, _, remote) = with_host();
        schedule.remove(&remote);
        let (through, _) = schedule.take_host_ops("vps").unwrap();
        assert_eq!(schedule.host_refused("vps", through), 1);
        assert_eq!(schedule.get(&remote).unwrap().title, "Renew cert");
    }

    #[test]
    fn moving_a_task_between_this_file_and_a_host_keeps_its_id() {
        let (_dir, mut schedule, local, _) = with_host();
        assert!(schedule.edit(&local, APP, "Local one", day(12), None, ""));
        assert_eq!(schedule.get(&local).unwrap().project, APP);
        assert!(!schedule.tasks.contains_key(&local));
        let (_, ops) = schedule.take_host_ops("vps").unwrap();
        assert!(matches!(&ops[..], [Op::SetTask { id, .. }] if *id == local));
        // And back.
        assert!(schedule.edit(&local, "/home/me/site", "Local one", day(12), None, ""));
        assert_eq!(schedule.tasks[&local].project, "/home/me/site");
        let (_, ops) = schedule.take_host_ops("vps").unwrap();
        assert!(matches!(&ops[..], [Op::RemoveTask { id }] if *id == local));
    }

    #[test]
    fn a_reload_of_the_file_keeps_the_hosts() {
        let (_dir, mut schedule, _, remote) = with_host();
        schedule.reload();
        schedule.add("/home/me/site", "Another", day(13), None, "");
        assert_eq!(schedule.get(&remote).unwrap().project, APP);
        assert_eq!(schedule.listed().len(), 3);
    }

    #[test]
    fn forgetting_a_project_on_a_host_tells_the_host() {
        let (_dir, mut schedule, _, _) = with_host();
        schedule.forget_project(APP);
        assert!(schedule.open_for(APP).is_empty());
        let (_, ops) = schedule.take_host_ops("vps").unwrap();
        assert!(matches!(&ops[..], [Op::ForgetProject { dir }] if dir == "/srv/app"));
    }

    #[test]
    fn a_host_holding_long_finished_tasks_is_asked_to_prune_once() {
        let (_dir, mut schedule, _, _) = with_host();
        let mut host = schedule.host_confirmed("vps").unwrap().clone();
        host.tasks.insert(
            "old".into(),
            Task {
                project: "/srv/app".into(),
                title: "Done long ago".into(),
                date: "2026-10-01".into(),
                done: Some("2026-10-01".into()),
                ..Task::default()
            },
        );
        host.generation = 2;
        schedule.host_answered("vps", host.clone(), None);
        schedule.host_answered("vps", host, None);
        let (_, ops) = schedule.take_host_ops("vps").unwrap();
        assert!(matches!(&ops[..], [Op::Prune { today }] if today == "2026-12-10"));
        // Never shown meanwhile.
        assert!(schedule.get("old").is_none());
    }

    #[test]
    fn the_files_copies_leave_once_the_host_confirmed_everything() {
        let (_dir, mut schedule, local, remote) = with_host();
        let path = schedule.path.clone().unwrap();
        schedule.set_done(&remote, true);
        // A change on its way: a refusal could still need the copy.
        schedule.retire_copies("vps");
        assert!(schedule.tasks.contains_key(&remote));

        let (through, ops) = schedule.take_host_ops("vps").unwrap();
        let mut host = schedule.host_confirmed("vps").unwrap().clone();
        host.apply_all(&ops);
        schedule.host_answered("vps", host, Some(through));
        assert!(!schedule.has_copies("other"));
        schedule.retire_copies("vps");
        assert!(!schedule.has_copies("vps"));
        let on_disk = Schedule::load_from(&path, today());
        assert_eq!(on_disk.tasks.keys().collect::<Vec<_>>(), [&local]);
        // Still shown, from the host.
        assert!(schedule.get(&remote).unwrap().is_done());
    }

    #[test]
    fn remote_keys_split_into_host_and_directory() {
        assert_eq!(split_remote_key(APP), Some(("vps", "/srv/app")));
        assert_eq!(split_remote_key("/home/me/site"), None);
        assert_eq!(split_remote_key("ssh://vps"), None);
    }

    #[test]
    fn changes_made_here_while_a_host_connected_are_carried_to_it() {
        let (dir, path) = file();
        let _dir = dir;
        let mut schedule = Schedule::load_from(&path, today());
        let kept = schedule.add(APP, "Kept", day(14), None, "");
        let ticked = schedule.add(APP, "Ticked", day(14), None, "");
        let dropped = schedule.add(APP, "Dropped", day(14), None, "");
        let first = schedule.local_tasks_for("vps");
        // Meanwhile, here: one added, one ticked, one removed.
        let added = schedule.add(APP, "Added meanwhile", day(15), None, "");
        schedule.set_done(&ticked, true);
        schedule.remove(&dropped);
        // And on the host another client already removed "Kept".
        let mut host = first.clone();
        host.tasks.remove(&kept);
        host.generation = 4;
        schedule.adopt_host("vps", host);
        schedule.carry_local_changes("vps", &first);

        let (_, ops) = schedule.take_host_ops("vps").unwrap();
        assert_eq!(ops.len(), 3, "{ops:?}");
        assert!(
            ops.iter()
                .any(|op| matches!(op, Op::SetTask { id, .. } if *id == added))
        );
        assert!(
            ops.iter().any(
                |op| matches!(op, Op::SetTask { id, task } if *id == ticked && task.is_done())
            )
        );
        assert!(
            ops.iter()
                .any(|op| matches!(op, Op::RemoveTask { id } if *id == dropped))
        );
        // The other client's removal stands.
        assert!(schedule.get(&kept).is_none());
        assert!(schedule.get(&added).is_some());
    }
}
