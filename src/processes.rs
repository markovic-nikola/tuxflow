//! Process model for the iced shell: loading (tuxflow.toml or stack
//! detection), spawn settings, and the auto-restart policy — mirrored from
//! the GTK app's process/auto_restart.rs so both shells behave identically.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tuxflow_core::config::loader;
use tuxflow_core::config::projects::SavedProjects;
use tuxflow_core::config::schema::{ProcessCategory, ProcessConfig};
use tuxflow_core::detect::detector;
use tuxflow_core::remote::{self, ProjectLocation};
use tuxflow_core::util::agent_stall::{self, Stall};
use tuxflow_core::util::agents;

// The GTK app's policy constants, verbatim (process/auto_restart.rs).
pub const MAX_RESTART_ATTEMPTS: u32 = 5;
const BASE_DELAY_MS: u64 = 1000;
const MAX_BACKOFF_EXPONENT: u32 = 5;
/// A run this long resets the attempt counter — failures hours apart must
/// not accumulate into a give-up.
const STABLE_RUN_SECS: u64 = 60;

/// How long a failed agent turn waits before "continue" is typed for the
/// user (Settings → Tools → Continue After API Errors): long enough for a
/// dropped link to come back, and for someone at the desk to get there
/// first.
pub const AUTO_CONTINUE_DELAY: Duration = Duration::from_secs(120);
/// Failed turns in a row that get a "continue" before the agent is left
/// to the user — an API that is down fails each one the same way.
pub const AUTO_CONTINUE_MAX: u32 = 3;
/// What is typed.
pub const AUTO_CONTINUE_TEXT: &str = "continue";

/// See [`ProcessEntry::adoptable`]: comfortably past the stop's interrupt
/// grace plus a poll's round trip.
pub const ADOPT_AFTER_END: Duration = Duration::from_secs(15);

/// A throwaway terminal whose shell ends sooner than this on its own
/// keeps its row: it died starting (a missing shell, a refused ssh), and
/// the exit banner explaining why is all the user has to go on.
pub const THROWAWAY_MIN_RUN: Duration = Duration::from_secs(2);

/// Does a throwaway terminal's run, ending in `status` after `run`, take
/// its row with it? Any end the user can cause does — `exit`, Ctrl+D, a
/// last command that failed: a shell's exit code is its last command's,
/// so a non-zero one is no crash. A dropped link does not (`Reconnecting`:
/// the shell still waits in its tmux session on the host), nor does a
/// shell that died starting (see [`THROWAWAY_MIN_RUN`]). Stop disposes
/// without asking this — the user ended it.
pub fn exit_disposes(status: &Status, run: Option<Duration>) -> bool {
    matches!(status, Status::Stopped | Status::Crashed(_))
        && run.is_some_and(|run| run >= THROWAWAY_MIN_RUN)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Status {
    Stopped,
    Running,
    /// Crashed and not coming back (auto-restart off, or gave up).
    Crashed(Option<i32>),
    /// Crashed; restart scheduled (attempt number shown in the sidebar).
    Restarting(u32),
    /// ssh exited 255 — the link dropped, not the command (which is still
    /// alive in its tmux session on the host). Reconnects retry forever.
    Reconnecting(u32),
}

pub struct ProcessEntry {
    pub config: ProcessConfig,
    pub status: Status,
    /// The process's terminal, kept for the entry's whole life once the
    /// first run creates it: a finished run's output stays on screen and
    /// the next run appends below it, as the GTK app's one-VTE-per-process
    /// does. `Some` therefore means "has run", NOT "is running" — ask
    /// `is_running()` for that.
    pub terminal: Option<iced_term::Terminal>,
    /// Subscription identity, one per TERMINAL (not per run): iced would
    /// not start a stream for a new terminal reusing an old id, and a
    /// respawn keeps the stream it already has.
    pub term_id: Option<u64>,
    /// Identity of the current RUN, bumped on every spawn — the terminal
    /// outlives its runs now, so `term_id` can no longer answer "is this
    /// still the run that started the work I'm holding?".
    pub run_id: u64,
    /// ChildExit code observed before the Exit event finalizes the run.
    pub last_exit: Option<i32>,
    /// User pressed stop — the coming exit is expected, not a crash.
    pub stopping: bool,
    pub restart_attempts: u32,
    /// Bumped on every manual action; stale RestartDue timers carry the old
    /// value and are ignored.
    pub restart_generation: u64,
    pub started_at: Option<Instant>,
    /// When the last run ended (stop, exit or crash). Adoption of a
    /// session started elsewhere waits `ADOPT_AFTER_END` past it — see
    /// [`ProcessEntry::adoptable`].
    pub ended_at: Option<Instant>,
    /// Remote projects: pidfile on the host holding this spawn's login-shell
    /// PID (fresh per spawn — kill targets it).
    pub remote_pidfile: Option<String>,
    /// Remote projects: tmux session on the host. Deterministic and kept
    /// across respawns so reconnects and app relaunches reattach.
    pub remote_session: Option<String>,
    /// The last stop's remote kill is fire-and-forget — the next spawn
    /// clears any surviving session inline instead of reattaching to it.
    pub remote_fresh_next: bool,
    /// One-shot browser auto-open, armed only by user-initiated starts
    /// (never auto-restarts or reattaches). Fires once the badge is final
    /// AND the output has gone quiet AND every local port the run printed
    /// answers a connect — or after a 5 s grace for provisional-only badges.
    pub pending_auto_open: bool,
    /// An auto-open timer is scheduled for this run.
    pub auto_open_armed: bool,
    /// Stamp of the newest auto-open timer; a firing with an older stamp
    /// was re-armed by later output and is ignored.
    pub auto_open_epoch: u64,
    /// When this run first showed a port — the quiet period and the
    /// readiness probe both give up (and open anyway) `AUTO_OPEN_CAP`
    /// after it, so a chatty or half-broken run still opens.
    pub auto_open_since: Option<Instant>,
    /// A disconnect notification went out for the current outage — reset
    /// on manual action so the next outage notifies again.
    pub outage_notified: bool,
    /// OSC title the running program last set (carried by the window
    /// title bar — the pane has no toolbar).
    pub title: Option<String>,
    /// One-shot command replacing `config.command` for the NEXT spawn
    /// only (the context menu's "Resume Session" — GTK's
    /// spawn_with_command_override). A later crash restarts the original.
    pub command_override: Option<String>,
    /// Terminal repaints since the last activity sample, and when the most
    /// recent one landed — the raw signal behind `working`.
    pub activity_burst: u32,
    pub last_activity: Option<Instant>,
    /// Agent is producing output right now (core's `util::activity`
    /// hysteresis over the two fields above). Drives the card's sweep.
    pub working: bool,
    /// The idle-silence fallback's edge trigger (GTK's `is_idle` cell):
    /// set when it fires, cleared by the next repaint, so a quiet agent
    /// notifies once per silence rather than once per tick.
    pub idle_notified: bool,
    /// An agent finished its turn, or needs the user, while they were
    /// looking elsewhere — the marker on its row, its card and its avatar.
    /// Set by Claude's hooks (or, without them, the bell or the silence
    /// fallback), cleared once its terminal is on screen in a focused
    /// window, when the user answers from anywhere, or when the run ends.
    pub attention: Option<Attention>,
    /// This run's agent reports through Claude Code hooks
    /// (`mcp::agent_hooks`): its bell and the silence guess are then
    /// redundant, and ignored.
    pub hooked: bool,
    /// The agent is repainting a retry countdown, not working: Claude
    /// Code's own retry line read off the grid on each activity sample
    /// (core `util::agent_stall`). Wins over `working` wherever the
    /// sidebar shows motion — see [`ProcessEntry::busy`].
    pub stall: Option<Stall>,
    /// The agent's last turn ended on an API error ("Connection lost
    /// mid-response"), as its `StopFailure` hook reported: the reason,
    /// until its next prompt, turn end or run. Unlike `attention` it stays
    /// while the user looks — the row keeps saying the agent stopped
    /// short, since the transcript's error line scrolls away.
    pub failure: Option<Failure>,
    /// The agent's last turn ended with work of its own still running in
    /// the background (a shell, a monitor, subagents), as its `Stop` hook
    /// reported. Claude starts a turn when such a task ends by itself, and
    /// that turn's hooks correct it. One the user stops from Claude's
    /// `/tasks` tells nobody, so [`Background::session_file`] is looked at
    /// now and then.
    pub background: Option<Background>,
    /// "continue"s typed for the user since this agent last ended a turn
    /// properly (or its run began) — the count `AUTO_CONTINUE_MAX` caps.
    pub auto_continues: u32,
    /// Made by New Terminal and never saved: the row lasts as long as its
    /// shell. Saving it (the edit form) makes it an ordinary terminal.
    pub throwaway: bool,
    /// This throwaway's run is over and its row goes — set by stop and by
    /// an exit [`exit_disposes`] lets through, cleared by the next spawn,
    /// carried out by `App::sweep_disposed` once the event is handled
    /// (callers of stop and finalize_exit go on using the index).
    pub dispose: bool,
}

/// Work an agent left running when its turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Background {
    /// Claude's own file about the session, on the agent's machine, which
    /// says when nothing is left (`agent_hooks::idle_sessions`).
    pub session_file: Option<String>,
}

/// A turn that ended on an API error.
#[derive(Debug, Clone)]
pub struct Failure {
    /// Claude's error line, cut to its first sentence.
    pub reason: String,
    /// When "continue" gets typed into the agent for the user. `None`:
    /// the setting is off, the error is one a retry can't fix, the cap is
    /// spent, the user wrote to the terminal first, or it has been sent.
    pub continue_at: Option<Instant>,
    /// The countdown was called off because the user started a prompt of
    /// their own — said on the status line, since from outside it looks
    /// exactly like the auto-continue failing.
    pub held_by_user: bool,
}

/// Does this write put text into an agent's prompt? A bracketed paste
/// does; any other escape sequence is a key that moves or reads (arrows,
/// Esc, F-keys, PageUp); control bytes alone (Enter, Tab, Backspace,
/// Ctrl+U) edit or submit nothing new. What is left carries a printable
/// or UTF-8 byte — typing.
pub fn starts_prompt(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"\x1b[200~") {
        return true;
    }
    if bytes.first() == Some(&0x1b) {
        return false;
    }
    bytes.iter().any(|&b| b >= 0x20 && b != 0x7f)
}

/// Why an agent is waiting on the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Attention {
    /// Its turn ended.
    Finished,
    /// A permission dialog or a question — it can't go on without them.
    NeedsYou,
}

impl ProcessEntry {
    pub fn new(config: ProcessConfig) -> Self {
        Self {
            config,
            status: Status::Stopped,
            terminal: None,
            term_id: None,
            run_id: 0,
            last_exit: None,
            stopping: false,
            restart_attempts: 0,
            restart_generation: 0,
            started_at: None,
            ended_at: None,
            remote_pidfile: None,
            remote_session: None,
            remote_fresh_next: false,
            pending_auto_open: false,
            auto_open_armed: false,
            auto_open_epoch: 0,
            auto_open_since: None,
            outage_notified: false,
            title: None,
            command_override: None,
            activity_burst: 0,
            last_activity: None,
            working: false,
            idle_notified: false,
            attention: None,
            hooked: false,
            stall: None,
            failure: None,
            background: None,
            auto_continues: 0,
            throwaway: false,
            dispose: false,
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status, Status::Running)
    }

    /// May a live host session with this entry's name, found by a poll
    /// asked at `asked_at`, be reattached? Someone else started it — the
    /// phone picker runs the launch list's script, which gives the session
    /// the name ▶ would — and the sidebar should show it running.
    ///
    /// Only an entry with nothing in flight: Restarting and Reconnecting
    /// are about to spawn on their own. And only once its last run ended
    /// `ADOPT_AFTER_END` before the question was asked. A stopped run's
    /// session lives on through the stop's ~2 s interrupt grace, and a run
    /// that exited by itself was listed by any poll asked a moment
    /// earlier; reattaching either would `new-session -A` a FRESH run of
    /// the command the user (or the program) just ended. SSH rows run
    /// locally and have no host session.
    pub fn adoptable(&self, asked_at: Instant) -> bool {
        matches!(self.status, Status::Stopped | Status::Crashed(_))
            && self.config.category != ProcessCategory::SSH
            && self
                .ended_at
                .is_none_or(|t| t + ADOPT_AFTER_END <= asked_at)
    }

    /// What to call this process on screen: the OSC title its program set,
    /// falling back to its sidebar label until it sets one (and again if
    /// it clears it).
    pub fn display_title(&self) -> &str {
        self.osc_title().unwrap_or(self.label())
    }

    /// What the sidebar calls this process. An auto-named one (an ad-hoc
    /// terminal, a GTK-era agent) follows its program's OSC title live, as
    /// GTK's rows did; anything else shows the name it was given. GTK also
    /// wrote that title into `display_name`, which nothing updates any
    /// more, so for auto-named rows it is a stale task name and ignored —
    /// and the live title is not saved in its place: it changes through
    /// use, and projects.toml is synced between machines.
    pub fn label(&self) -> &str {
        match self.osc_title() {
            Some(title) if self.config.auto_named => title,
            _ => configured_label(&self.config),
        }
    }

    fn osc_title(&self) -> Option<&str> {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }

    /// The next `working` state, from the repaints counted since the last
    /// sample. Non-agents and anything not running are never working: only
    /// agents get the treatment (GTK samples the same set), and a stopped
    /// terminal's last repaints must not leave the card lit. The retry
    /// line is re-read beside it, and the answer is [`Self::busy`].
    pub fn sample_activity(&mut self) -> bool {
        let events = std::mem::take(&mut self.activity_burst);
        self.working = self.config.category == ProcessCategory::Agent
            && self.is_running()
            && tuxflow_core::util::activity::next_working(
                self.working,
                events,
                self.last_activity.map_or(Duration::MAX, |at| at.elapsed()),
            );
        self.sample_stall();
        self.busy()
    }

    /// Working for real: repainting, and not because of a retry countdown.
    pub fn busy(&self) -> bool {
        self.working && self.stall.is_none()
    }

    /// Rows above the cursor that hold Claude Code's retry line: the line
    /// itself, the input box under it (three rows) and its footer, with a
    /// little room for a wrapped error.
    const STALL_ROWS: usize = 10;

    /// Re-read the retry line. Gated on fresh repaints, not on `working`:
    /// a countdown ticks once a second, under the burst threshold, so a
    /// stall already running when this app attached would never turn
    /// `working` on — while an agent quiet for the whole quiet window has
    /// no countdown running at all. A skipped read (the PTY thread holds
    /// the lock) keeps the last answer.
    fn sample_stall(&mut self) {
        let repainting = self
            .last_activity
            .is_some_and(|at| at.elapsed() < tuxflow_core::util::activity::QUIET_WINDOW);
        if self.config.category != ProcessCategory::Agent || !self.is_running() || !repainting {
            self.stall = None;
            return;
        }
        if let Some(text) = self
            .terminal
            .as_ref()
            .and_then(|t| t.try_recent_text(Self::STALL_ROWS))
        {
            self.stall = agent_stall::detect(&text);
        }
    }

    /// Is this agent's "continue" due? Taken once: the failure stays (its
    /// `UserPromptSubmit` hook clears it when the prompt lands), the timer
    /// does not. Held back while the run is not up — a remote agent
    /// mid-reconnect gets it once its terminal is attached again.
    pub fn take_auto_continue(&mut self) -> bool {
        if !self.is_running() {
            return false;
        }
        let Some(failure) = &mut self.failure else {
            return false;
        };
        if failure.continue_at.is_none_or(|at| Instant::now() < at) {
            return false;
        }
        failure.continue_at = None;
        self.auto_continues += 1;
        true
    }

    /// The setting went off: nothing waiting is sent.
    pub fn cancel_auto_continue(&mut self) {
        if let Some(failure) = &mut self.failure {
            failure.continue_at = None;
        }
    }

    /// The user wrote `bytes` to this terminal. Text or a paste starts a
    /// prompt of theirs, and a "continue" typed after it would send their
    /// half-written prompt, so the countdown stops. Reading keys do not —
    /// Esc, arrows, PageUp, Enter on the empty prompt: someone who looks
    /// at the error and scrolls still gets the continue (until 0.2.50 any
    /// key called it off, which read as the feature not working).
    pub fn user_wrote(&mut self, bytes: &[u8]) {
        if !starts_prompt(bytes) {
            return;
        }
        if let Some(failure) = &mut self.failure
            && failure.continue_at.take().is_some()
        {
            failure.held_by_user = true;
        }
    }

    /// Has this agent been silent for `threshold`? Only a running agent
    /// counts, measured from its last repaint (or its spawn), and only
    /// once per silence — the flag is set HERE, before the caller consults
    /// the focus gate, so a suppressed notification is still consumed
    /// (GTK's `check_agent_silence` flips `is_idle` the same way).
    pub fn take_silence_due(&mut self, threshold: Duration) -> bool {
        if self.config.category != ProcessCategory::Agent
            || !self.is_running()
            || self.idle_notified
        {
            return false;
        }
        let Some(at) = self.last_activity else {
            return false;
        };
        if at.elapsed() < threshold {
            return false;
        }
        self.idle_notified = true;
        true
    }
}

/// TuxFlow's Claude Code plugin, written on this machine once per launch
/// (the first local agent's spawn); `None` when it couldn't be.
fn local_plugin_dir() -> Option<&'static str> {
    static DIR: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        tuxflow_core::mcp::agent_hooks::install_local().map(|d| d.to_string_lossy().into_owned())
    })
    .as_deref()
}

/// `TUXFLOW_PROCESS` and the plugin directory added to an agent's env. A
/// remote agent's plugin is the copy the MCP provisioning keeps on the
/// host, spelled from `~/` (the tmux wrap makes that the host's home). A
/// list the user already set locally keeps its entries.
fn agent_hooks_env(env: &mut std::collections::BTreeMap<String, String>, name: &str, remote: bool) {
    use tuxflow_core::mcp::agent_hooks::{PLUGIN_DIR, PLUGIN_DIRS_ENV, PROCESS_ENV};
    env.insert(PROCESS_ENV.to_string(), name.to_string());
    let ours = if remote {
        format!("~/{PLUGIN_DIR}")
    } else {
        let Some(dir) = local_plugin_dir() else {
            return;
        };
        let theirs = env
            .get(PLUGIN_DIRS_ENV)
            .cloned()
            .or_else(|| std::env::var(PLUGIN_DIRS_ENV).ok())
            .filter(|v| !v.is_empty());
        match theirs {
            Some(theirs) => format!("{dir}:{theirs}"),
            None => dir.to_string(),
        }
    };
    env.insert(PLUGIN_DIRS_ENV.to_string(), ours);
}

/// SSH-category entries are ssh invocations run locally (spawn_settings
/// routes them around the remote wrap), like the GTK app's SSH section.
pub fn entries_from(configs: Vec<ProcessConfig>) -> Vec<ProcessEntry> {
    configs.into_iter().map(ProcessEntry::new).collect()
}

/// Project name + process configs for a local directory: tuxflow.toml when
/// present, stack detection otherwise (conservative variant — same as the
/// GTK app's startup path). Remote projects go through the async core
/// probe instead. The flag says the list was AUTHORED (tuxflow.toml) rather
/// than detected — only a detected one is held to the project's baseline
/// (`SavedProjects::withhold_new_detections`).
pub fn load_local_configs(dir: &Path) -> (String, Vec<ProcessConfig>, bool) {
    match loader::find_config(dir).and_then(|p| loader::load_config(&p).ok()) {
        Some(config) => (config.project.name, config.process, true),
        None => {
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| String::from("project"));
            let processes = detector::detect_stacks_conservative(dir)
                .into_iter()
                .flat_map(|stack| stack.suggested_processes)
                .collect();
            (name, processes, false)
        }
    }
}

/// Overlay per-project persisted state (projects.toml) onto the fresh
/// config/detection list — the GTK load policy, verbatim:
/// - A custom command sharing a detected process's name is the user's EDIT
///   of that process; it overrides the fresh detection (or toggles like
///   open_in_browser would reset on every restart). Other custom commands
///   append.
/// - Auto-detected processes the user deleted stay gone; custom-named ones
///   are immune to the filter.
/// - The saved order wins; names it doesn't know keep their relative order
///   at the end.
pub fn merge_saved(
    mut configs: Vec<ProcessConfig>,
    saved: &SavedProjects,
    key: &str,
) -> Vec<ProcessConfig> {
    let mut custom_names: Vec<String> = Vec::new();
    if let Some(custom) = saved.get_custom_commands(key) {
        for cmd in custom.clone() {
            custom_names.push(cmd.name.clone());
            match configs.iter_mut().find(|c| c.name == cmd.name) {
                Some(existing) => *existing = cmd,
                None => configs.push(cmd),
            }
        }
    }

    configs.retain(|c| custom_names.contains(&c.name) || !saved.is_process_deleted(key, &c.name));

    if let Some(order) = saved.get_process_order(key) {
        let position = |name: &str| order.iter().position(|n| n == name);
        let mut indexed: Vec<(usize, ProcessConfig)> = configs
            .into_iter()
            .enumerate()
            .map(|(i, c)| (position(&c.name).map_or(order.len() + i, |p| p), c))
            .collect();
        indexed.sort_by_key(|(pos, _)| *pos);
        configs = indexed.into_iter().map(|(_, c)| c).collect();
    }
    configs
}

/// Spawn settings for a process, local or remote — the GTK recipes:
///
/// Local: `$SHELL -li -c <command>` (login + interactive so nvm/cargo PATHs
/// from rc files exist), config env overlaid on the parent's, cwd from the
/// config or the project dir. A plain terminal (empty command) gets an
/// interactive login shell instead.
///
/// Remote: the command is wrapped by `remote::wrap_remote_command` — an
/// The environment a run gets: the process's own `env` plus the project's
/// MCP socket, told to the process rather than left to `tuxflow-mcp`'s cwd
/// guess (core `mcp::server::SOCKET_ENV`). On a remote project the value
/// names the HOST-side socket the forward binds, and the SSH category is
/// left alone — that shell is on another machine altogether. Shared by
/// spawns and the host's launch lists, so both start the same process.
pub fn spawn_env(
    location: &ProjectLocation,
    config: &ProcessConfig,
    mcp_socket: Option<&str>,
) -> std::collections::BTreeMap<String, String> {
    let mut env = config.env.clone();
    if let Some(socket) = mcp_socket
        && config.category != ProcessCategory::SSH
    {
        env.insert(
            tuxflow_core::mcp::server::SOCKET_ENV.to_string(),
            socket.to_string(),
        );
        // An agent also gets its name and TuxFlow's Claude Code plugin,
        // whose hooks report over that socket (`mcp::agent_hooks`). The
        // plugin rides the MCP setting: without the socket it could not
        // report anywhere.
        if config.category == ProcessCategory::Agent {
            agent_hooks_env(&mut env, &config.name, location.is_remote());
        }
    }
    env
}

/// What a run executes: the command, with TuxFlow's usage status line
/// passed along when this is an agent and the caller says the machine has
/// no status line of the user's own (`usage_line`; core
/// `usage::with_status_line` leaves anything but Claude Code alone).
/// Shared by spawns and the host's launch lists, like [`spawn_env`].
fn agent_command(config: &ProcessConfig, command: &str, usage_line: bool) -> String {
    if usage_line && config.category == ProcessCategory::Agent {
        tuxflow_core::util::usage::with_status_line(command)
    } else {
        command.to_string()
    }
}

/// Where on the host a remote run starts, and what it runs. A plain
/// terminal on a remote project is a login shell on the host, inside tmux
/// like everything else.
fn remote_dir_and_command(
    location: &ProjectLocation,
    config: &ProcessConfig,
    run_command: &str,
) -> (String, String) {
    let remote_dir = config
        .working_dir
        .clone()
        .unwrap_or_else(|| location.dir_str());
    let command = if run_command.is_empty() {
        String::from("exec \"${SHELL:-/bin/sh}\" -l")
    } else {
        run_command.to_string()
    };
    (remote_dir, command)
}

/// How a client ON the host starts this process (core `remote::launch`):
/// the script a fresh spawn would run there, minus the ssh around it and
/// the pidfile (that only serves hosts without tmux, which have no session
/// for a phone to come back to anyway). `None` for local projects and the
/// SSH category, which run on this machine.
pub fn launch_entry(
    location: &ProjectLocation,
    config: &ProcessConfig,
    mcp_socket: Option<&str>,
    usage_line: bool,
) -> Option<remote::launch::LaunchEntry> {
    if !location.is_remote() || config.category == ProcessCategory::SSH {
        return None;
    }
    let env = spawn_env(location, config, mcp_socket);
    let run = agent_command(config, &config.command, usage_line);
    let (remote_dir, command) = remote_dir_and_command(location, config, &run);
    let session = remote::remote_session_name(&location.key(), &config.name);
    let script = remote::remote_launch_script(&remote_dir, &env, &command, None, &session, false);
    // The same launch around the agent's resume commands, for the picker's
    // "continue" and "pick a conversation" (the desktop's Resume Session
    // spawns the first of them through `command_override`).
    // And around its first message, for a task the phone starts it with.
    let twin = |command: Option<String>| {
        if config.category != ProcessCategory::Agent {
            return None;
        }
        let command = agent_command(config, &command?, usage_line);
        Some(remote::remote_launch_script(
            &remote_dir,
            &env,
            &command,
            None,
            &session,
            false,
        ))
    };
    let resume = twin(agents::resume_command(
        &config.command,
        agents::Resume::Last,
    ));
    let pick = twin(agents::resume_command(
        &config.command,
        agents::Resume::Pick,
    ));
    let task = twin(agents::prompt_file_command(
        &config.command,
        &remote::launch::task_file(&session),
    ));
    Some(remote::launch::LaunchEntry {
        name: config.name.clone(),
        title: configured_label(config).to_string(),
        category: match config.category {
            ProcessCategory::Agent => "agent",
            ProcessCategory::Terminal => "terminal",
            _ => "command",
        }
        .to_string(),
        session,
        script,
        resume,
        pick,
        task,
    })
}

/// A process's label before any OSC title: what it was named, or for
/// auto-named ones the bare name (their `display_name` is a stale GTK-era
/// title — see `ProcessEntry::label`) without GTK's suffix.
pub fn configured_label(config: &ProcessConfig) -> &str {
    match &config.display_name {
        Some(name) if !config.auto_named => name,
        _ if config.auto_named => without_gtk_suffix(&config.name),
        _ => &config.name,
    }
}

/// `claude-ca3b3d9a` → `claude`. GTK named each agent and terminal it made
/// `<kind>-<first group of a v4 uuid>`, and the name stays: it is the key
/// in projects.toml and part of the tmux session name, so renaming would
/// lose every running session. Only the label drops it — a stopped row and
/// the phone (the launch file's title) showed the hex as the agent's name.
/// Names are unique within a project, so two such agents there would both
/// read `claude` until their titles arrive; none of the user's do.
fn without_gtk_suffix(name: &str) -> &str {
    match name.rsplit_once('-') {
        Some((stem, tail))
            if !stem.is_empty()
                && tail.len() == 8
                && tail
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            stem
        }
        _ => name,
    }
}

/// What a project's launch list is built from, hashed without allocating —
/// checked on every event like the MCP snapshots, republished only when it
/// moves. Status is deliberately absent: the list says what CAN start, and
/// the picker asks tmux what is running. The avatar is in by PATH (each run
/// publishes once anyway, and `view`-rate code must not read files).
pub fn launch_fingerprint<'a>(
    project_name: &str,
    mcp_socket: Option<&str>,
    usage_line: bool,
    icon: Option<&std::path::Path>,
    configs: impl Iterator<Item = &'a ProcessConfig>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    project_name.hash(&mut h);
    mcp_socket.hash(&mut h);
    usage_line.hash(&mut h);
    icon.hash(&mut h);
    for c in configs {
        c.name.hash(&mut h);
        configured_label(c).hash(&mut h);
        c.command.hash(&mut h);
        c.working_dir.hash(&mut h);
        c.env.hash(&mut h);
        c.category.hash(&mut h);
    }
    h.finish()
}

/// `exec ssh -t` whose remote side runs the command inside a tmux session
/// (deterministic name, so reconnects/relaunches reattach via
/// `new-session -A`), exit code round-tripping through the session's exit
/// file. Records the spawn's pidfile/session on the entry for kill().
pub fn spawn_settings(
    location: &ProjectLocation,
    entry: &mut ProcessEntry,
    font: iced_term::settings::FontSettings,
    scrollback: usize,
    palette: iced_term::ColorPalette,
    mcp_socket: Option<&str>,
    usage_line: bool,
) -> iced_term::settings::Settings {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
    let config_env = spawn_env(location, &entry.config, mcp_socket);
    let run_command = entry
        .command_override
        .take()
        .unwrap_or_else(|| entry.config.command.clone());
    let config = &entry.config;
    let run_command = agent_command(config, &run_command, usage_line);

    let (args, working_directory, env) = match location {
        ProjectLocation::Ssh { host, .. } if config.category != ProcessCategory::SSH => {
            let (remote_dir, command) = remote_dir_and_command(location, config, &run_command);
            let pidfile = remote::new_remote_pidfile();
            let fresh = std::mem::take(&mut entry.remote_fresh_next);
            let session = entry
                .remote_session
                .clone()
                .unwrap_or_else(|| remote::remote_session_name(&location.key(), &config.name));
            let wrapped = remote::wrap_remote_command(
                host,
                &remote_dir,
                &config_env,
                &command,
                Some(&pidfile),
                &session,
                fresh,
            );
            entry.remote_pidfile = Some(pidfile);
            entry.remote_session = Some(session);
            (
                vec!["-li".into(), "-c".into(), wrapped],
                None,
                std::collections::HashMap::new(),
            )
        }
        _ => {
            let args = if run_command.is_empty() {
                vec!["-l".into()]
            } else {
                vec!["-li".into(), "-c".into(), run_command.clone()]
            };
            let cwd = config
                .working_dir
                .as_ref()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(location.dir_str()));
            let env = config_env
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            (args, Some(cwd), env)
        }
    };

    iced_term::settings::Settings {
        backend: iced_term::settings::BackendSettings {
            program: shell,
            args,
            working_directory,
            env,
            // The user's settings.toml scrollback, via fork patch 9.
            scrolling_history: scrollback.max(1000),
            ..Default::default()
        },
        font,
        theme: iced_term::settings::ThemeSettings::new(Box::new(palette)),
    }
}

/// What a finished run means, and whether a restart gets scheduled.
/// Pure so the whole policy is unit-testable.
///
/// `connection_loss`: exit 255 of a remote (non-SSH-category) process —
/// ssh's own "link died" code, not the command's. The session is still
/// alive on the host, so reconnects retry forever (backoff still capped)
/// and never count toward the give-up limit.
///
/// Returns the new status, the new attempt counter, and the backoff delay
/// when a restart should be scheduled.
pub fn plan_after_exit(
    auto_restart: bool,
    stopping: bool,
    connection_loss: bool,
    exit_code: Option<i32>,
    run_duration: Option<Duration>,
    attempts: u32,
) -> (Status, u32, Option<Duration>) {
    // User-initiated stops and clean exits end the story.
    if stopping || (!connection_loss && exit_code == Some(0)) {
        return (Status::Stopped, 0, None);
    }

    // A stable run forgives past failures.
    let attempts = match run_duration {
        Some(run) if run.as_secs() >= STABLE_RUN_SECS => 0,
        _ => attempts,
    };

    if connection_loss {
        let attempt = attempts + 1;
        return (
            Status::Reconnecting(attempt),
            attempt,
            Some(backoff_delay(attempt)),
        );
    }

    if !auto_restart {
        return (Status::Crashed(exit_code), 0, None);
    }

    let attempt = attempts + 1;
    if attempt > MAX_RESTART_ATTEMPTS {
        return (Status::Crashed(exit_code), attempts, None);
    }

    (
        Status::Restarting(attempt),
        attempt,
        Some(backoff_delay(attempt)),
    )
}

/// 1 s · 2^(attempt−1), capped at 32 s — the GTK app's curve.
pub fn backoff_delay(attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(MAX_BACKOFF_EXPONENT);
    Duration::from_millis(BASE_DELAY_MS * 2u64.pow(exponent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_throwaway_goes_with_any_end_but_a_dropped_link_or_a_failed_start() {
        let lived = Some(THROWAWAY_MIN_RUN);
        // `exit`, Ctrl+D, `exit 1` after a failed command: all the user's.
        assert!(exit_disposes(&Status::Stopped, lived));
        assert!(exit_disposes(&Status::Crashed(Some(1)), lived));
        assert!(exit_disposes(&Status::Crashed(None), lived));
        // The shell waits on the host; the reconnect resumes it.
        assert!(!exit_disposes(&Status::Reconnecting(1), lived));
        assert!(!exit_disposes(&Status::Restarting(1), lived));
        // Died starting: the banner saying why stays readable.
        let brief = Some(THROWAWAY_MIN_RUN - Duration::from_millis(1));
        assert!(!exit_disposes(&Status::Crashed(Some(127)), brief));
        assert!(!exit_disposes(&Status::Stopped, None));
    }

    fn remote_agent() -> (ProjectLocation, ProcessConfig) {
        let location = ProjectLocation::parse("ssh://box/srv/app");
        let mut config = ProcessConfig {
            name: "claude-work".into(),
            command: "claude".into(),
            working_dir: None,
            start_with_project: false,
            auto_restart: false,
            open_in_browser: false,
            restart_when_changed: Vec::new(),
            env: Default::default(),
            category: ProcessCategory::Agent,
            auto_named: false,
            display_name: None,
        };
        config
            .env
            .insert("CLAUDE_CONFIG_DIR".into(), "~/.claude-private".into());
        (location, config)
    }

    fn failed(continue_in: Option<Duration>) -> ProcessEntry {
        let mut entry = ProcessEntry::new(remote_agent().1);
        entry.status = Status::Running;
        let now = Instant::now();
        entry.failure = Some(Failure {
            reason: "Connection lost mid-response".into(),
            // A due time in the past, without subtracting from `now`.
            continue_at: continue_in.map(|d| now + d),
            held_by_user: false,
        });
        entry
    }

    /// "continue" is typed once per failure, only when due, and never
    /// after the user wrote to the terminal.
    #[test]
    fn auto_continue_fires_once_when_due() {
        let mut entry = failed(Some(Duration::ZERO));
        assert!(entry.take_auto_continue());
        assert_eq!(entry.auto_continues, 1);
        assert!(entry.failure.is_some(), "the marker waits for the hook");
        assert!(!entry.take_auto_continue());

        assert!(!failed(Some(AUTO_CONTINUE_DELAY)).take_auto_continue());
        assert!(!failed(None).take_auto_continue());

        let mut switched_off = failed(Some(Duration::ZERO));
        switched_off.cancel_auto_continue();
        assert!(!switched_off.take_auto_continue());
        assert!(!switched_off.failure.as_ref().unwrap().held_by_user);

        // Reading the error does not call it off; starting a prompt does.
        let mut touched = failed(Some(Duration::ZERO));
        for key in [&b"\x1b"[..], b"\x1b[A", b"\x1b[5~", b"\r", b"\x7f", b"\t"] {
            touched.user_wrote(key);
        }
        assert!(touched.failure.as_ref().unwrap().continue_at.is_some());
        touched.user_wrote(b"w");
        assert!(!touched.take_auto_continue());
        assert!(touched.failure.as_ref().unwrap().held_by_user);

        let mut reconnecting = failed(Some(Duration::ZERO));
        reconnecting.status = Status::Stopped;
        assert!(!reconnecting.take_auto_continue());
        reconnecting.status = Status::Running;
        assert!(reconnecting.take_auto_continue());
    }

    /// What counts as starting a prompt: text (any script) and pastes.
    #[test]
    fn starts_prompt_is_text_or_paste() {
        for text in [
            &b"c"[..],
            " ".as_bytes(),
            "ž".as_bytes(),
            b"\x1b[200~hi\x1b[201~",
        ] {
            assert!(starts_prompt(text), "{text:?}");
        }
        for key in [
            &b""[..],
            b"\x1b",
            b"\x1b[B",
            b"\x1bOA",
            b"\x1b[6~",
            b"\r",
            b"\x15",
            b"\x03",
        ] {
            assert!(!starts_prompt(key), "{key:?}");
        }
    }

    /// The phone picker must start what ▶ would: the same tmux session
    /// (or the desktop would not reattach it) and the same environment
    /// (or the agent would run without its hooks, or as the wrong account).
    #[test]
    fn launch_entry_starts_what_a_spawn_would() {
        let (location, config) = remote_agent();
        let socket = "/home/me/.cache/tuxflow/mcp-app.sock";
        let launch = launch_entry(&location, &config, Some(socket), true).unwrap();

        let mut entry = ProcessEntry::new(config.clone());
        let settings = spawn_settings(
            &location,
            &mut entry,
            iced_term::settings::FontSettings::default(),
            1000,
            iced_term::ColorPalette::default(),
            Some(socket),
            true,
        );
        assert_eq!(Some(&launch.session), entry.remote_session.as_ref());
        let spawned = &settings.backend.args[2];
        for word in [
            "CLAUDE_CONFIG_DIR",
            tuxflow_core::mcp::server::SOCKET_ENV,
            tuxflow_core::mcp::agent_hooks::PROCESS_ENV,
            "claude-work",
            launch.session.as_str(),
        ] {
            assert!(launch.script.contains(word), "launch script lacks {word}");
            assert!(spawned.contains(word), "spawn lacks {word}");
        }
        assert_eq!(launch.category, "agent");
        // The twins differ from the fresh launch by the agent's command
        // alone: same session, same environment.
        let first_message = format!("\"$(cat {})\"", remote::launch::task_file(&launch.session));
        for (twin, flag) in [
            (&launch.resume, "--continue"),
            (&launch.pick, "--resume"),
            (&launch.task, first_message.as_str()),
        ] {
            let twin = twin.as_ref().expect("claude has every twin");
            assert_ne!(twin, &launch.script);
            assert_eq!(
                twin.replace(&format!(" {flag}"), ""),
                launch.script,
                "{flag} twin"
            );
        }
        assert!(
            !launch.script.contains("pf="),
            "no pidfile in a host-side launch"
        );
    }

    #[test]
    fn only_remote_non_ssh_processes_are_startable_from_the_host() {
        let (_, mut config) = remote_agent();
        let local = ProjectLocation::parse("/srv/app");
        assert!(launch_entry(&local, &config, None, false).is_none());
        config.category = ProcessCategory::SSH;
        let remote = ProjectLocation::parse("ssh://box/srv/app");
        assert!(launch_entry(&remote, &config, None, false).is_none());
    }

    #[test]
    fn only_idle_entries_whose_run_ended_long_before_the_poll_are_adopted() {
        let asked = Instant::now() + Duration::from_secs(60);
        let mut entry = ProcessEntry::new(remote_agent().1);
        // Never run, stopped or crashed: nothing in flight.
        assert!(entry.adoptable(asked));
        entry.status = Status::Crashed(Some(1));
        assert!(entry.adoptable(asked));
        // About to spawn on their own, or already up.
        for busy in [
            Status::Running,
            Status::Restarting(1),
            Status::Reconnecting(1),
        ] {
            entry.status = busy;
            assert!(!entry.adoptable(asked));
        }
        // A run that ended just before the question: its session may be
        // the one the poll saw, still in the stop's grace.
        entry.status = Status::Stopped;
        entry.ended_at = Some(asked - ADOPT_AFTER_END + Duration::from_secs(1));
        assert!(!entry.adoptable(asked));
        // ...or after it: the reply is older than the stop.
        entry.ended_at = Some(asked + Duration::from_secs(1));
        assert!(!entry.adoptable(asked));
        entry.ended_at = Some(asked - ADOPT_AFTER_END);
        assert!(entry.adoptable(asked));
        // SSH rows run locally — there is no host session to adopt.
        let mut ssh = remote_agent().1;
        ssh.category = ProcessCategory::SSH;
        assert!(!ProcessEntry::new(ssh).adoptable(asked));
    }

    #[test]
    fn launch_fingerprint_ignores_status_but_not_identity() {
        let (_, config) = remote_agent();
        let base = launch_fingerprint("app", None, false, None, [&config].into_iter());
        assert_eq!(
            base,
            launch_fingerprint("app", None, false, None, [&config].into_iter())
        );
        let mut renamed = config.clone();
        renamed.name = "claude-2".into();
        assert_ne!(
            base,
            launch_fingerprint("app", None, false, None, [&renamed].into_iter())
        );
        let mut env = config.clone();
        env.env.insert("X".into(), "1".into());
        assert_ne!(
            base,
            launch_fingerprint("app", None, false, None, [&env].into_iter())
        );
        assert_ne!(
            base,
            launch_fingerprint("app", Some("/s"), false, None, [&config].into_iter())
        );
        assert_ne!(
            base,
            launch_fingerprint("app 2", None, false, None, [&config].into_iter())
        );
        // The usage status line changes what the files run.
        assert_ne!(
            base,
            launch_fingerprint("app", None, true, None, [&config].into_iter())
        );
        // A new avatar goes to the phone.
        assert_ne!(
            base,
            launch_fingerprint(
                "app",
                None,
                false,
                Some(std::path::Path::new("/c/icon.svg")),
                [&config].into_iter()
            )
        );
    }

    #[test]
    fn backoff_curve_matches_gtk_app() {
        assert_eq!(backoff_delay(1), Duration::from_secs(1));
        assert_eq!(backoff_delay(2), Duration::from_secs(2));
        assert_eq!(backoff_delay(3), Duration::from_secs(4));
        assert_eq!(backoff_delay(6), Duration::from_secs(32));
        assert_eq!(backoff_delay(60), Duration::from_secs(32), "capped");
    }

    #[test]
    fn user_stop_is_never_a_crash() {
        let (status, attempts, delay) = plan_after_exit(
            true,
            true,
            false,
            Some(137),
            Some(Duration::from_secs(1)),
            3,
        );
        assert_eq!(status, Status::Stopped);
        assert_eq!(attempts, 0);
        assert!(delay.is_none());
    }

    #[test]
    fn clean_exit_stops() {
        let (status, _, delay) = plan_after_exit(true, false, false, Some(0), None, 0);
        assert_eq!(status, Status::Stopped);
        assert!(delay.is_none());
    }

    #[test]
    fn crash_without_auto_restart_stays_down() {
        let (status, _, delay) = plan_after_exit(false, false, false, Some(1), None, 0);
        assert_eq!(status, Status::Crashed(Some(1)));
        assert!(delay.is_none());
    }

    #[test]
    fn crash_schedules_restart_with_backoff() {
        let (status, attempts, delay) =
            plan_after_exit(true, false, false, Some(1), Some(Duration::from_secs(2)), 0);
        assert_eq!(status, Status::Restarting(1));
        assert_eq!(attempts, 1);
        assert_eq!(delay, Some(Duration::from_secs(1)));

        let (status, attempts, delay) = plan_after_exit(
            true,
            false,
            false,
            Some(1),
            Some(Duration::from_secs(2)),
            attempts,
        );
        assert_eq!(status, Status::Restarting(2));
        assert_eq!(attempts, 2);
        assert_eq!(delay, Some(Duration::from_secs(2)));
    }

    #[test]
    fn stable_run_resets_the_counter() {
        let (status, attempts, delay) = plan_after_exit(
            true,
            false,
            false,
            Some(1),
            Some(Duration::from_secs(STABLE_RUN_SECS)),
            MAX_RESTART_ATTEMPTS,
        );
        assert_eq!(status, Status::Restarting(1));
        assert_eq!(attempts, 1);
        assert_eq!(delay, Some(Duration::from_secs(1)));
    }

    #[test]
    fn gives_up_after_max_attempts() {
        let (status, _, delay) = plan_after_exit(
            true,
            false,
            false,
            Some(1),
            Some(Duration::from_secs(1)),
            MAX_RESTART_ATTEMPTS,
        );
        assert_eq!(status, Status::Crashed(Some(1)));
        assert!(delay.is_none());
    }

    /// A signal-killed child yields Exit without a ChildExit code (spike
    /// finding) — treated as a crash, not a clean stop.
    #[test]
    fn signal_kill_without_code_is_a_crash() {
        let (status, ..) = plan_after_exit(false, false, false, None, None, 0);
        assert_eq!(status, Status::Crashed(None));
    }

    /// Exit 255 on a remote process is the LINK dying, not the command —
    /// reconnects ignore the give-up limit (and the auto_restart flag:
    /// the session is still running on the host either way), with the
    /// backoff cap still applying.
    #[test]
    fn connection_loss_reconnects_forever() {
        let (status, attempts, delay) = plan_after_exit(
            false,
            false,
            true,
            Some(255),
            Some(Duration::from_secs(1)),
            MAX_RESTART_ATTEMPTS + 1,
        );
        assert_eq!(status, Status::Reconnecting(MAX_RESTART_ATTEMPTS + 2));
        assert_eq!(attempts, MAX_RESTART_ATTEMPTS + 2);
        assert_eq!(delay, Some(Duration::from_secs(32)));
    }

    /// Stopping during an outage wins over reconnecting.
    #[test]
    fn user_stop_of_lost_connection_stays_stopped() {
        let (status, ..) = plan_after_exit(true, true, true, Some(255), None, 2);
        assert_eq!(status, Status::Stopped);
    }

    /// The silence fallback fires once per silence, for running agents
    /// only, measured from the last repaint — and a repaint re-arms it.
    #[test]
    fn silence_fallback_fires_once_per_silence() {
        let threshold = Duration::from_secs(20);
        let mut cfg = pc("claude");
        cfg.category = ProcessCategory::Agent;
        let mut entry = ProcessEntry::new(cfg);
        let long_ago = Instant::now() - Duration::from_secs(60);

        // Not running: never.
        entry.last_activity = Some(long_ago);
        assert!(!entry.take_silence_due(threshold));

        entry.status = Status::Running;
        // No repaint recorded yet: nothing to measure from.
        entry.last_activity = None;
        assert!(!entry.take_silence_due(threshold));
        // Recent output: not yet.
        entry.last_activity = Some(Instant::now());
        assert!(!entry.take_silence_due(threshold));
        // Quiet past the threshold: once, then armed off.
        entry.last_activity = Some(long_ago);
        assert!(entry.take_silence_due(threshold));
        assert!(entry.idle_notified);
        assert!(!entry.take_silence_due(threshold), "edge-triggered");
        // A repaint (what the Wakeup arm does) re-arms it.
        entry.idle_notified = false;
        assert!(entry.take_silence_due(threshold));

        // A command, however quiet, is not an agent waiting for input.
        let mut cmd = ProcessEntry::new(pc("dev"));
        cmd.status = Status::Running;
        cmd.last_activity = Some(long_ago);
        assert!(!cmd.take_silence_due(threshold));
    }

    fn pc(name: &str) -> ProcessConfig {
        ProcessConfig {
            name: name.into(),
            command: format!("echo {name}"),
            working_dir: None,
            start_with_project: false,
            auto_restart: false,
            open_in_browser: false,
            restart_when_changed: Vec::new(),
            env: Default::default(),
            category: ProcessCategory::Command,
            auto_named: false,
            display_name: None,
        }
    }

    /// Auto-named rows follow the live OSC title and never show the stale
    /// GTK-era `display_name`; named rows (an SSH connection's typed name)
    /// keep theirs whatever the program sets.
    #[test]
    fn sidebar_label_follows_title_only_when_auto_named() {
        let mut agent = pc("claude");
        agent.auto_named = true;
        agent.display_name = Some("✳ Leaderboard intro copy".into());
        let mut entry = ProcessEntry::new(agent);
        assert_eq!(entry.label(), "claude");
        assert_eq!(configured_label(&entry.config), "claude");
        entry.title = Some("✳ Fix crawler CPU load".into());
        assert_eq!(entry.label(), "✳ Fix crawler CPU load");
        assert_eq!(entry.display_title(), entry.label());

        // GTK's agents carry a uuid group in their name; the label drops it.
        let mut gtk = pc("claude-ca3b3d9a");
        gtk.auto_named = true;
        assert_eq!(configured_label(&gtk), "claude");
        for kept in ["claude-2", "claude-CA3B3D9A", "claude-ca3b3d9", "-ca3b3d9a"] {
            let mut c = pc(kept);
            c.auto_named = true;
            assert_eq!(configured_label(&c), kept);
        }
        let typed = pc("deploy-ca3b3d9a");
        assert_eq!(
            configured_label(&typed),
            "deploy-ca3b3d9a",
            "a name the user typed"
        );

        let mut ssh = pc("ssh-2");
        ssh.display_name = Some("prod".into());
        let mut entry = ProcessEntry::new(ssh);
        entry.title = Some("me@prod: ~".into());
        assert_eq!(entry.label(), "prod");
        assert_eq!(entry.display_title(), "me@prod: ~");
        entry.title = None;
        assert_eq!(entry.display_title(), "prod");
    }

    /// A custom command with a detected process's name is the user's edit —
    /// it must override the fresh detection, or persisted toggles would
    /// reset on every restart.
    #[test]
    fn custom_command_overrides_same_named_detection() {
        // `default()` is unbound, so its setters persist nowhere — which is
        // what makes it safe here. It used to save to the REAL
        // ~/.config/tuxflow/projects.toml and wiped Nikola's actual workspace
        // twice; a test that needs persistence now uses `load_from(tmp)`.
        let mut saved = SavedProjects::default();
        let mut edited = pc("web");
        edited.open_in_browser = true;
        saved
            .custom_commands
            .insert("k".into(), vec![edited, pc("extra")]);

        let merged = merge_saved(vec![pc("web"), pc("api")], &saved, "k");
        let names: Vec<&str> = merged.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["web", "api", "extra"]);
        assert!(merged[0].open_in_browser, "user edit lost to detection");
    }

    /// Deleted auto-detected processes stay gone; custom-named ones are
    /// immune to the filter.
    #[test]
    fn deleted_processes_stay_deleted() {
        let mut saved = SavedProjects::default();
        saved
            .deleted_processes
            .insert("k".into(), vec!["api".into(), "mine".into()]);
        saved.custom_commands.insert("k".into(), vec![pc("mine")]);

        let merged = merge_saved(vec![pc("web"), pc("api")], &saved, "k");
        let names: Vec<&str> = merged.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["web", "mine"]);
    }

    /// What the edit form's rename writes — the old name's deletion
    /// record, the new name as a custom command, the live order saved
    /// under the new name — comes back on the next load as ONE renamed
    /// process in its old slot, not the detected original beside a
    /// renamed copy at the end (where a custom command lands with no
    /// saved order to place it).
    #[test]
    fn a_renamed_detected_process_reloads_renamed_in_place() {
        let mut saved = SavedProjects::default();
        saved.remove_custom_command("k", "web");
        saved.add_deleted_process("k", "web");
        saved.set_process_order("k", vec!["frontend".into(), "api".into()]);
        let mut renamed = pc("frontend");
        renamed.command = "npm run dev".into();
        saved.add_custom_command("k", renamed);

        let merged = merge_saved(vec![pc("api"), pc("web")], &saved, "k");
        let names: Vec<&str> = merged.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["frontend", "api"]);
        assert_eq!(merged[0].command, "npm run dev");
    }

    /// Saved order wins; unknown names keep relative order at the end.
    #[test]
    fn saved_order_applies() {
        let mut saved = SavedProjects::default();
        saved
            .process_order
            .insert("k".into(), vec!["api".into(), "web".into()]);

        let merged = merge_saved(vec![pc("web"), pc("api"), pc("new")], &saved, "k");
        let names: Vec<&str> = merged.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["api", "web", "new"]);
    }

    /// The sidebar changes only when the user changes it: the first load
    /// baselines what detection offers, and a Makefile written afterwards
    /// does not walk in on the next launch — while an enabled (custom)
    /// command, which never passes through the baseline, still loads.
    #[test]
    fn detections_newer_than_the_baseline_are_withheld() {
        let mut saved = SavedProjects::default();
        let mut first = vec![pc("dev")];
        saved.withhold_new_detections("k", &mut first);
        assert_eq!(first.len(), 1, "the baselining load withholds nothing");

        saved
            .custom_commands
            .insert("k".into(), vec![pc("make logs")]);
        let mut later = vec![pc("dev"), pc("make build"), pc("make logs")];
        saved.withhold_new_detections("k", &mut later);
        let merged = merge_saved(later, &saved, "k");
        let names: Vec<&str> = merged.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["dev", "make logs"]);

        // Withheld names never join the baseline, or they would appear on
        // the launch after.
        let mut again = vec![pc("dev"), pc("make build")];
        saved.withhold_new_detections("k", &mut again);
        assert_eq!(again.len(), 1);
    }

    /// A stable connection forgives past outages, like stable runs do.
    #[test]
    fn stable_link_resets_reconnect_counter() {
        let (status, attempts, _) = plan_after_exit(
            false,
            false,
            true,
            Some(255),
            Some(Duration::from_secs(STABLE_RUN_SECS)),
            9,
        );
        assert_eq!(status, Status::Reconnecting(1));
        assert_eq!(attempts, 1);
    }
}
