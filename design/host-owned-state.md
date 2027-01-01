# Host-owned state for remote projects

Status: proposal (2026-12-20). Nothing here is built yet.

## The problem

A remote project lives on its host, but everything TuxFlow knows about it
lives on the desktop:

- its definition in `~/.config/tuxflow/projects.toml`, keyed `ssh://host/dir`
  (`names`, `icons`, `process_order`, `deleted_processes`,
  `custom_commands`, `known_detected`);
- its tasks in `~/.config/tuxflow/schedule.toml`, keyed the same way.

The host only ever holds copies the desktop pushes there (launch lists, the
sidebar order, rendered icons), and desktops agree with each other only
through whatever syncs `~/.config/tuxflow` (dotfiles, Syncthing). Three
things follow:

1. **The phone sees only copies.** It talks to the host's picker and nothing
   else, so anything the desktop hasn't published (tasks, for one) does not
   exist for it, and it can change nothing that the desktop owns.
2. **Nothing works with the desktop closed.** An agent's `list_tasks` goes
   through the reverse-forwarded socket to the desktop app; with the app
   closed there is no answer.
3. **Two desktops are kept in step by file sync, not by the host.**
   `persist::save_merged` exists so two running desktops do not revert each
   other's edits, and the same remote project reached through two different
   ssh aliases is two unrelated keys.

## The decision

**A remote project's data lives on its host. Desktops and the phone are
clients of it.** A desktop keeps only how *it* shows the project.

| Data | Today | Moves to |
|---|---|---|
| Which projects exist on the host | `projects.toml` `directories` | **host** |
| Display name, icon ref | `projects.toml` `names`, `icons` | **host** |
| Custom commands, deleted processes, process order | `projects.toml` | **host** |
| Detection baseline (`known_detected`) | `projects.toml` | **host** |
| Tasks | `schedule.toml` | **host** |
| `tuxflow.toml` in the project | host (project dir) | unchanged |
| Sidebar position (manual order across ALL projects) | `projects.toml` `directories` | stays (desktop) |
| Sidebar open/closed (`expanded`) | `projects.toml` | stays (desktop) |
| `last_used`, window geometry | `state.toml` | stays (desktop) |
| Launch lists, order file, `icon.png` | host (published copies) | unchanged for now (see "Out of scope") |

Rule of thumb: what the project **is** goes to the host; how one desktop
**arranges** it stays on that desktop. Local projects are untouched.

### Level 1, not a daemon

Nothing runs on the host between calls. A small binary, `tuxflow-host`, owns
one file and changes it on request; every client calls it over the ssh
connection it already has. A long-running service (`tuxflowd`) is a later
step, taken only when a feature needs something running while no client is
connected (push alerts with the app closed would be the first). It would
grow out of the same binary.

## On the host

### The file

`$XDG_DATA_HOME/tuxflow/host.toml` (default `~/.local/share/tuxflow/`).
Data dir, not config: people sync `~/.config/tuxflow` between machines, and
a host's file must never travel to another host.

```toml
format = 1            # the file's shape; a binary refuses a newer one
generation = 412      # +1 on every change; clients poll it

[projects."/home/user/projects/app"]
name = "app"
icon = "/home/user/projects/app/public/favicon.svg"
process_order = ["dev", "claude"]
deleted_processes = ["queue"]
known_detected = ["dev", "build", "queue"]

[[projects."/home/user/projects/app".custom_commands]]
name = "claude"
command = "claude"
category = "agent"

[tasks."1766230000000000000"]
project = "/home/user/projects/app"
title = "Renew the TLS cert"
date = "2026-12-22"
time = "09:00"
```

- Keyed by **absolute directory**, not `ssh://alias/dir`: the host doesn't
  know which alias a client used, and this makes two aliases for one host
  the same project.
- `custom_commands` is today's `ProcessConfig` list, unchanged.
- Tasks keep today's `Task` shape and stay a **map by id**. Their `project`
  is the directory.
- Written with `persist::write_toml` (tmp + rename), so a reader never sees
  half a file.

### `tuxflow-host`

Installed as `~/.local/bin/tuxflow-host`, beside `tuxflow-agents` and
`tuxflow-mcp`.

```
tuxflow-host version                 {"version":"0.3.0","format":1}
tuxflow-host get [--since <gen>]     the state as JSON; nothing if not newer
tuxflow-host apply                   ops on stdin (JSON), all or none;
                                     prints the new state as JSON
tuxflow-host import                  first state on stdin; refused once the file exists
```

`apply` on a host with no file yet is refused: the file is created only by
`import`, so a phone can never create an empty one ahead of the desktop
whose tasks it should start from.

`apply` takes the lock (std `File::lock` on `host.lock`), reads the file,
applies the batch, bumps `generation`, writes, unlocks. One batch is atomic,
and clients never overwrite fields they didn't touch.

The ops mirror the setters the desktop already calls (`SavedProjects` and
`Schedule`), so call sites keep their shape:

| Op | Fields |
|---|---|
| `add_project` | dir |
| `remove_project` | dir (also removes its tasks, as `forget_project` does today) |
| `set_name`, `set_icon` | dir, value / none |
| `set_process_order` | dir, names |
| `mark_deleted`, `unmark_deleted` | dir, process |
| `record_baseline` | dir, names. Only if the project has none yet, so a second desktop loses the race harmlessly |
| `put_command`, `remove_command`, `set_display_name` | dir, `ProcessConfig` / name |
| `add_task` | id, task. A no-op when the id exists, so a replayed batch adds nothing twice |
| `set_task` | id, task. Writes the task whole, adding it if it was deleted meanwhile (the task card's "save what it says") |
| `set_done` | id, the day it was done or none |
| `remove_task` | id |
| `forget_project` | dir. Removes the project's tasks, as `Schedule::forget_project` does |
| `prune` | `today`. Drops done tasks past `DONE_KEPT_DAYS` |

An op on a task that is gone is skipped, not an error: another client got
there first, and the batch's other ops still apply.

**The host never reads its own clock for dates.** A VPS usually runs in UTC,
and the schedule's dates are the user's wall clock. Any op that judges a
date carries the client's `today` (`set_done`'s day, `prune`); `due.rs`
already takes it as an argument everywhere except `now_local`. Whether a
date is acceptable at all (MCP refuses the past) stays with the client that
asks, as it does today.

### Code layout

`tuxflow-core` pulls in tokio, rmcp, syntect (C, Oniguruma), notify and
ureq, which are too heavy and too hard to cross-compile for a small static
host binary. The data model doesn't need any of them: `config/schema.rs`,
`config/persist.rs`, `config/schedule.rs`, `config/projects.rs` and
`util/due.rs` use only serde, toml, chrono and dirs. So:

- new crate **`tuxflow-model`**: those modules plus the host file and its
  ops. `tuxflow-core` depends on it and re-exports the modules at their
  current paths, so the app's imports don't move;
- new crate **`tuxflow-host`**: the binary, a thin CLI over `tuxflow-model`.

The rules then exist once: the desktop parses the host file with the same
code the binary writes it with, and the schedule rules stay in `due.rs`.

### Getting the binary onto the host

- **Build:** `release.yml` builds `tuxflow-host` as a static musl binary for
  `x86_64` (decided 2026-12-20: x86_64 only for now; `aarch64` later with
  `cargo-zigbuild`, as no C dependency is left to cross-compile). About
  1–2 MB.
- **Ship:** inside the .deb and the tarball at
  `/usr/lib/tuxflow/host/<arch>/tuxflow-host`. Not `include_bytes!`, which
  would add both architectures to the desktop binary and make building the
  app depend on a cross build. The desktop looks next to its own exe, and in
  a checkout under `target/<triple>/release/`. `TUXFLOW_HOST_BIN` overrides
  both, for e2e and development.
- **Install:** with the picker, once per host per app run (`ensure_picker`'s
  queue). One round trip asks `uname -m` and `tuxflow-host version`; the
  desktop uploads over the mux connection (`cat > tmp; chmod; mv`), and only
  if the installed copy is missing or **older**. Never downgrade: with two
  desktops on different releases, installing every run would flip the
  binary back and forth. So the CLI and the JSON may only grow, never
  change meaning, and `format` guards the file: a binary refuses to write
  a file of a newer format and says to update TuxFlow.
- **No binary for the host's architecture** (an unusual arch, or a dev
  build without the musl targets): that host stays **desktop-owned**,
  exactly as today, and the phone's tasks feature is simply absent there
  (the picker's `can` doesn't list it). This fallback is today's code, not
  new code. It does mean `SavedProjects` keeps handling `ssh://` keys for
  such hosts.

## On the desktop

### Reading

- Phase 2 (tasks only) reads with `tuxflow-host get` in the same round trip
  that checks the installed binary, and then on every refresh. Phase 4 adds
  project definitions, which a project's load needs: there `host.toml` joins
  the probe's batched snapshot (`fs::snapshot_many`) as one more file, parsed
  on the desktop with `tuxflow-model`, so loading costs no extra round trip.
- Each host gets a **`HostStore`** in `App`: the last state the host
  confirmed, its `generation`, and ops sent but not yet confirmed.
- **Refresh:** every 30 s (beside `ScheduleTick`), one
  `tuxflow-host get --since <gen>` per host with a Ready project. It
  prints nothing when unchanged, so it is cheap. Every `apply` reply carries
  the new state as well, so the desktop's own changes refresh at once.
- **Offline view:** the last confirmed state is kept per host in
  `$XDG_STATE_HOME/tuxflow/hosts/<host>.toml`, so the sidebar and agenda
  still draw while a host is unreachable. This is a cache, never written
  back to the host (but see the migration notes on recovery).

### Writing

- A facade with `SavedProjects`' method names (`set_name`,
  `add_custom_command`, `withhold_new_detections`, …) routes by key: local
  keys go to `SavedProjects` as today; keys on a host with a store become an
  op. The ~45 call sites change their receiver, not their shape. The
  `Schedule` setters get the same treatment.
- An op updates the `HostStore` at once (the UI never waits on ssh) and
  queues to a per-host worker, which sends ops in order, one batch per
  round trip. This is the same worker pattern as `launch::submit`.
- Confirmed: the reply's state replaces the store and any still-queued ops
  are replayed on top. Refused (e.g. a duplicate name another client added
  a moment ago): the state is re-read and a toast says what didn't save.
- **Host unreachable:** forms for that host's projects refuse to save and
  say why. No persistent offline queue. An unreachable remote project can't
  load or run anyway, and replaying edits made hours ago into a file other
  clients have changed since is worse than refusing them.

### Membership and the sidebar

`directories` stays the desktop's ordering of all its projects. Against a
host's state, after a successful read:

- a project on the host but not in `directories` is placed like a newly
  added one (`place_new_project`), because another client added it;
- an `ssh://` entry in `directories` whose directory the host doesn't list
  is dropped, because another client removed it. Only after a successful
  answer, never on unreachable.

### Schedule

The agenda becomes the local `schedule.toml` plus every host's tasks. The
digest the chrome reads (`schedule_counts`, `schedule_hints`) is rebuilt
from all sources, and reminders fire for host tasks the same way. The
30 s host refresh replaces the mtime reload for those tasks.

### MCP

An agent's `list_tasks`/`add_task`/`complete_task` keep going to the
desktop app, which now changes the host store instead of `schedule.toml`.
Answering them on the host while the desktop is closed is a later step
("Later").

## The phone

- **Picker:** two new modes under `--serve`, both straight pass-throughs to
  `tuxflow-host`. `--state` prints `get`. `--apply` reads ops on stdin and
  passes them on only if every op is on the phone's whitelist: the four task
  ops at first, nothing that changes a project definition. `tasks` joins
  `can` only when `tuxflow-host` is installed, so a phone on a host without
  it never offers the feature. That is additive, so `APP_PROTOCOL` stays.
- **App:**
  - an agenda screen grouped like the desktop's (Overdue / This week / later
    weeks), with the overdue and today count on a top-bar button;
  - a due line under each project in the agent list;
  - a task sheet with Done, Hand to agent, and Add.

  Adding uses Android's date picker, and every op carries the phone's
  `today`.
- **Hand to agent** (running agent): the existing `--send <id> text` with
  the prompt `tasks::agent_prompt` builds. The state JSON carries that
  prompt per task, so the text is built in one place.
- **Grouping:** the week groups depend on today, so they can't be computed
  ahead of time. Kotlin gets a port of `due::bucket`/`is_late` (a few
  lines), and both it and the Rust are tested against one shared fixture of
  (today, date) → group cases in the repo.

## Migration

A host gets its store the first time a desktop that has the binary connects
to it:

1. The probe finds no `host.toml`.
2. The desktop sends `tuxflow-host import` with everything it holds for that
   host: its `ssh://` entries from `projects.toml` and their tasks from
   `schedule.toml`, re-keyed by directory.
3. `import` is refused once the file exists. So when two desktops race,
   one imports and the other just reads, and a second desktop never pushes
   its older copy over the first's.
   A host whose file predates project definitions (imported by phase 2 for
   tasks alone) gets them through `ImportProjects` instead, sent once by
   each desktop that finds the host keeping projects: it adds the projects
   the host lacks and never touches one it has.
4. From then on the desktop ignores its `projects.toml` and `schedule.toml`
   entries for that host (it keeps `directories` and `expanded`). It
   **left them in the files, frozen**, for the first releases, so a desktop
   still on an older one kept working from a stale copy instead of an empty
   one. Since phase 5 they are removed once the host has confirmed
   everything this desktop sent it.

**Recovery** is the same path: a host reinstalled without its file gets the
import again, from the first desktop to connect. That desktop's offline
cache (`hosts/<host>.toml`) is what it is started from. This matters because the host file is now the one
real copy. Today `projects.toml` is backed up wherever the user syncs it;
after the move, each desktop's cache is the copy.

## Known limits

- **Two aliases for one host on one desktop.** The first alias to connect
  imports its tasks, and the file then exists, so the other alias's local
  tasks are never imported (they are only in the copy phase 5 keeps, see Phases). Today
  those are separate projects anyway; merging them would need an import
  that adds missing ids, which could also resurrect tasks another client
  deleted.

## Rejected alternatives

- **No binary: the desktop edits `host.toml` by compare-and-swap over
  ssh** (read with `generation`, write back only if unchanged, retry). This
  works for the desktop, but the phone would need the same edits, which
  means task logic in Kotlin and locking in the bash picker: two more copies
  of rules that live in Rust today.
- **Python on the host** (it's already required by the MCP shim). No
  architecture problem, but the schedule rules, the date handling and the
  config types would exist twice.
- **The relay from the first plan:** the desktop publishes a copy, and the
  phone writes requests to an inbox the desktop drains. Less to ship, but
  the desktop stays the owner, so with it closed the phone's changes just
  wait, and agents still can't reach tasks.
- **A daemon now.** Everything above works without one. A daemon brings
  service lifecycle, client/daemon version matching and restarts that must
  not take sessions down, for features nobody has asked for yet.

## Phases

Each phase ships on its own and leaves the app working.

1. **Model split.** `tuxflow-model` takes the data modules and `tuxflow-core`
   re-exports them. No behaviour change.
2. **Binary and tasks on the host.** `tuxflow-host` with the task ops;
   release builds and packaging; install; `HostStore`, refresh and offline
   cache; migration of tasks only; agenda and reminders across sources.
   This proves the shipping pipeline on the smallest surface. *Built
   2026-12-20 on branch `host-state`.*
3. **Phone tasks.** The picker's `--state`/`--apply`, and the agenda, due
   lines, task sheet and hand-to-agent in the app. *Built 2026-12-20: the
   whitelist lives in `tuxflow-host apply --tasks-only` (`Op::for_phone`)
   rather than in the picker, and the sheet can also delete.*
4. **Project definitions on the host.** The project ops, the facade over the
   ~45 call sites, membership reconciliation, migration of `projects.toml`
   entries. *Built 2026-12-20: the facade is `SavedProjects` itself,
   routing by key, so no call site changed. A host already imported for
   tasks gets the definitions through `Op::ImportProjects`, which only adds
   what the host lacks (see Migration). A definition another client changes
   reaches a loaded project at its next load.*
5. **Retire the frozen copies.** *Built 2026-12-22, two releases after 4:
   a host's entries leave `projects.toml` and `schedule.toml` after it
   answers with nothing of ours left unconfirmed, and both files are first
   kept as they were in `$XDG_STATE_HOME/tuxflow/before-host-move/<host>/`.
   A desktop with no cached state no longer has a stale copy to load by, so
   it takes the host's file from the project's probe.*

### Later, each only when wanted

- Agents' task tools answered on the host while the desktop is closed (the
  `tuxflow-mcp` shim calls `tuxflow-host` when the app's socket is down).
- Task reminders on the phone through `AlarmManager`, from the state it
  already has.
- Hand a task to a STOPPED agent from the phone: start it with the prompt on
  its command line (a launch-file twin; keys typed into a starting agent are
  lost, so it can't be start-then-type). *Built 2027-01-01: the twin reads
  the prompt from a file the picker fills from `tuxflow-host prompt <id>`,
  since it is written before anyone knows the task.*
- Launch lists built on the host from `host.toml` instead of being pushed
  by the desktop. Today they depend on desktop-side settings (spawn env, the
  usage status line, the MCP socket), which would have to move too.
- `tuxflowd`, if something needs to run between client calls.

## Out of scope

- **Local projects:** they still live in `projects.toml`/`schedule.toml`.
- **Launch lists, the order file and icons:** still published by the
  desktop, as today.
- **Settings (`settings.toml`):** global and per desktop.

## Tests

- **`tuxflow-model`:** every op; a batch is all or nothing; `import` refused
  once the file exists; `record_baseline` first-wins; a newer `format`
  refused; `prune` and `add_task` judged by the `today` they are given,
  never the host clock.
- **`tuxflow-host`:** the CLI against a temporary `HOME`, including two
  `apply` processes at once (the lock).
- **`agents_picker_test`:** `--state`/`--apply` pass through; an op off the
  whitelist is refused; `can` lists `tasks` only with the binary present.
- **E2E (remote scenario):**
  - the desktop installs the binary on the sandbox host and imports existing
    tasks;
  - a task added on the desktop shows up in `--state` through the phone's
    restricted key;
  - `--apply set_done` from that key shows up on the desktop after a
    refresh;
  - a relaunch reads from the host, not from this desktop's files, which no
    longer hold a copy.
- **Android:** state parsing and the shared grouping fixture.

## Open questions

Decided 2026-12-20: x86_64 hosts only for now, and hosts without the
binary keep the desktop-owned fallback.

1. **Frozen copies:** how many releases before phase 5 deletes them?
   *Decided 2026-12-22: two (v0.2.63 moved them, v0.2.65 was out).*
2. **Backups:** the host file becomes the source of truth, and each
   desktop's cache is the only other copy. Enough, or should
   `tuxflow-host` keep a few rotated backups beside the file? *Decided
   2026-12-20: it keeps them — a copy in `backups/` before a change at
   most every 20 h, the newest 7, and `tuxflow-host restore <file>` puts
   one back under a newer generation.*
