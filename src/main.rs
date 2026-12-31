//! TuxFlow — the iced shell, the app since the GTK exit.
//!
//! `tuxflow [path | file:///path | ssh://host/dir]…`. Projects come from
//! `~/.config/tuxflow/projects.toml` (plus any CLI args, which persist),
//! each with its own process list (config or detection, overlaid with the
//! user's custom commands/deletions/order — same policy as the GTK app),
//! ports, tunnels and poll cadence. Add project / add command / add agent
//! run as inline forms; closing a project detaches its remote sessions.

mod add_project;
mod add_ssh;
mod avatar_png;
mod badged;
mod dnd;
mod edit_project;
mod fonts;
mod git_view;
mod instance;
mod keys;
mod mcp;
mod notify;
mod processes;
mod reveal;
mod schedule_view;
mod scheme;
mod settings_ui;
mod status_dot;
mod theme;
mod usage_ring;
mod widgets;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use alacritty_terminal::event::Event as AEvent;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::ClipboardType;
use iced::widget::{button, column, container, row, scrollable, text, text_editor, text_input};
use iced::{Element, Length, Size, Subscription, Task};
use iced_term::{BackendCommand, SearchDirection, TerminalView};
use tuxflow_core::config::projects::SavedProjects;
use tuxflow_core::config::schedule::{Schedule, split_remote_key};
use tuxflow_core::config::schema::{ProcessCategory, ProcessConfig};
use tuxflow_core::config::ssh;
use tuxflow_core::config::state::LocalState;
use tuxflow_core::detect::detector;
use tuxflow_core::host::HostState;
use tuxflow_core::remote::host_store::{self, Connected};
use tuxflow_core::remote::probe::ProbeError;
use tuxflow_core::remote::tunnel::TunnelManager;
use tuxflow_core::remote::{self, LiveSession, ProjectLocation};
use tuxflow_core::util::activity;
use tuxflow_core::util::agents::{self, Resume, resume_command};
use tuxflow_core::util::banner;
use tuxflow_core::util::due;
use tuxflow_core::util::icon_detector;
use tuxflow_core::util::port_detector::{self, PortDetector, remap_url_port, rewrite_clicked_url};
use tuxflow_core::util::update::{self, InstallKind, UpdateInfo};
use tuxflow_core::util::usage::{self, AccountUsage};
use tuxflow_core::util::watch::{self, WatchSet};

use keys::{AppAction, AppKeys};
use processes::{Attention, ProcessEntry, Status, plan_after_exit};
use status_dot::{Light, spinner, status_dot};
use theme::{CRASHED, LOCAL_ACCENT, accent_for, pal};
use tuxflow_core::config::settings::AppSettings;
use widgets::{form_card, tip, tip_after};

/// Ports-poll cadence: fast while a run is settling (a new forward just
/// opened), backed off once nothing new appears (GTK behavior).
const POLL_FAST: Duration = Duration::from_secs(2);
const POLL_SLOW: Duration = Duration::from_secs(30);
/// Provisional badges get this long to firm up before auto-open fires.
const AUTO_OPEN_GRACE: Duration = Duration::from_secs(5);
/// A final badge opens only once the run has printed nothing for this
/// long: `php artisan serve` announces its port seconds before the Vite
/// beside it is listening, and a page opened in between loads with no
/// stylesheets and dead script tags. Every output batch re-arms it.
const AUTO_OPEN_QUIET: Duration = Duration::from_millis(1500);
/// The quiet period and the readiness probe stop deferring the open this
/// long after the first port appeared — a run that logs continuously, or
/// whose asset server never binds, still gets its page.
const AUTO_OPEN_CAP: Duration = Duration::from_secs(10);
/// How long a readiness connect may take before the port counts as down.
const AUTO_OPEN_PROBE_TIMEOUT: Duration = Duration::from_millis(300);
/// Pause between readiness probes while a port is still down.
const AUTO_OPEN_PROBE_RETRY: Duration = Duration::from_millis(500);
/// How often the remote MCP sockets are asked whether anything answers.
const MCP_HEALTH_INTERVAL: Duration = Duration::from_secs(30);
/// How often each host is asked which TuxFlow sessions are alive, so one
/// started there (the phone picker) shows up running without a relaunch.
const SESSIONS_POLL_INTERVAL: Duration = Duration::from_secs(10);
/// How often the schedule looks at the clock (and at its file): the most
/// a reminder runs late, and how soon a task synced in from another
/// machine shows up.
const SCHEDULE_TICK: Duration = Duration::from_secs(30);

/// How long a host that could not be reached waits before the next try to
/// make it keep its own tasks (`App::sync_host_stores`).
const HOST_RETRY: Duration = Duration::from_secs(60);
/// How long a status-chip fetch may stay "in flight" before the next
/// fetch tick ignores it. Core kills a git call at `GIT_TIMEOUT`, so a
/// guard this old belongs to a report that was lost, not one still due.
const FETCH_GUARD_EXPIRY: Duration =
    tuxflow_core::remote::git::GIT_TIMEOUT.saturating_add(Duration::from_secs(30));

/// Pause between background fetch passes over the projects not on
/// screen — what keeps a switch's first ↓ current.
const GIT_SWEEP_INTERVAL: Duration = Duration::from_secs(300);
/// The first pass waits out the launch burst of probes and reattaches.
const GIT_SWEEP_START: Duration = Duration::from_secs(20);

/// Frame cadence shared by every [`Anim`] ramp — ~60fps.
const FRAME: Duration = Duration::from_millis(16);
/// The sidebar cluster's slide-in (design round F).
const HOVER_SLIDE_MS: f32 = 140.0;
/// The gap a drop target opens on its targeted edge: GTK's 2px border +
/// 2px padding (the GTK stylesheet's `.drop-target-above/-below`).
const DROP_GAP: f32 = 4.0;
/// The sidebar's collapse/expand glide. Longer than the hover glide: it
/// moves the whole window's layout, and Adwaita's own flap takes ~200ms.
const SIDEBAR_SLIDE_MS: f32 = 180.0;

/// One pass of the working-agent sweep across a project card. Slow: this
/// says "something is thinking", it is not a progress bar.
const SWEEP_MS: f32 = 2600.0;
/// Its own cadence, a third of [`FRAME`]'s. The glides last 140–180 ms;
/// this chain runs for as long as an agent stays busy, which can be
/// minutes, and every frame repaints the WHOLE window — where GTK's
/// equivalent spinner is a 14 px cairo widget that redraws alone. Measured
/// on a release build under llvmpipe, against the same app with the sweep
/// off and a terminal printing at 20 Hz beside it: 30 fps cost ~25 % of a
/// core, 20 fps ~9 %. A soft band with no edges, crossing in 2.6 s, moves
/// ~7 px per frame here — there is nothing at 30 fps worth triple that.
const SWEEP_FRAME: Duration = Duration::from_millis(50);

/// GTK sidebar parity: AdwOverlaySplitView sizes the sidebar at a quarter
/// of the window, clamped to the GTK app's min/max (window.rs: 220–400).
const SIDEBAR_FRACTION: f32 = 0.25;
const SIDEBAR_MIN: f32 = 220.0;
const SIDEBAR_MAX: f32 = 400.0;
/// Width of the collapsed icon rail, and so the floor of the collapse
/// glide: 16px icon + 7px button padding either side + 4px rail padding.
const SIDEBAR_RAIL: f32 = 38.0;
/// The first usage read: late enough for the startup probes to have
/// delivered the remote projects whose machines it asks.
const USAGE_FIRST_READ: Duration = Duration::from_secs(8);
const USAGE_CARD_WIDTH: f32 = 380.0;

/// The sidebar's category sections, in the order they are drawn. This is
/// the single source for both the render loop and [`App::switch_targets`],
/// which numbers the Ctrl+1..9 hints by position in the drawn sequence —
/// the two orders diverging is exactly what makes a row advertise a chord
/// that lands somewhere else. GTK keeps the same pair in sync by hand
/// (`project_list.rs`'s `categories` vs `running_names_in_sidebar_order`,
/// each carrying a comment pointing at the other); here there is one array.
const SIDEBAR_CATEGORIES: [ProcessCategory; 4] = [
    ProcessCategory::Agent,
    ProcessCategory::Command,
    ProcessCategory::Terminal,
    ProcessCategory::SSH,
];

/// How many processes the digit switcher can reach — Ctrl+1..9.
const SWITCH_SLOTS: usize = 9;

/// The id of a project's card in the sidebar list (see `RevealProject`).
fn sidebar_card_id(project: u64) -> iced::widget::Id {
    iced::widget::Id::from(format!("sidebar-project-{project}"))
}

/// Entry indices of one project's rows in the order the sidebar draws
/// them: grouped by category, each keeping its saved order.
fn sidebar_order(entries: &[ProcessEntry]) -> impl Iterator<Item = usize> + '_ {
    SIDEBAR_CATEGORIES.iter().flat_map(move |cat| {
        (0..entries.len()).filter(move |&i| entries[i].config.category == *cat)
    })
}

/// The word on the separator a new run starts under, read off the status
/// the run is REPLACING — the entry is still wearing the outgoing run's
/// state when [`App::start`] asks.
fn run_label(status: &Status) -> &'static str {
    match status {
        Status::Reconnecting(_) => "reconnecting",
        Status::Restarting(_) => "auto-restart",
        _ => "restarted",
    }
}

/// The switcher sequence over a workspace's per-project entry lists. Split
/// out of [`App::switch_targets`] so the ordering rules can be tested
/// without standing up a live workspace.
fn switch_targets_of<'a>(
    projects: impl IntoIterator<Item = &'a [ProcessEntry]>,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (pidx, entries) in projects.into_iter().enumerate() {
        for i in sidebar_order(entries) {
            if entries[i].is_running() {
                out.push((pidx, i));
                if out.len() == SWITCH_SLOTS {
                    return out;
                }
            }
        }
    }
    out
}

/// A 0..1 progress ramp advanced by a self-scheduling chain of frame
/// ticks — iced 0.14 has no animation driver, so this is the same
/// sleep-and-re-fire idiom the restart timers use.
///
/// Generation-stamped because a ramp restarted mid-flight (toggle the
/// sidebar twice quickly, sweep across two rows) leaves the previous
/// chain in flight: without the stamp both chains keep firing and the
/// ramp advances at double speed, then keeps ticking after it settles.
#[derive(Default)]
struct Anim {
    t: f32,
    stamp: u64,
}

impl Anim {
    /// Restart from zero. The returned generation is what the tick chain
    /// must carry back; anything else is stale by definition.
    fn start(&mut self) -> u64 {
        self.restart_at(0.0)
    }

    /// Restart so the ramp's EASED position lands on `f` — for reversing
    /// a glide in flight without the widget jumping. The ease has to be
    /// inverted to get there: `1 - t` would not do, since
    /// `eased(1 - t) != 1 - eased(t)` (mirroring t=0.5 lands on 0.75, not
    /// the 0.25 the reversal needs).
    fn restart_at(&mut self, f: f32) -> u64 {
        self.t = 1.0 - (1.0 - f.clamp(0.0, 1.0)).sqrt();
        self.stamp += 1;
        self.stamp
    }

    /// Advance one frame. `false` means stop scheduling — either the tick
    /// was stale or the ramp has arrived.
    fn tick(&mut self, generation: u64, span_ms: f32) -> bool {
        if generation != self.stamp || self.t >= 1.0 {
            return false;
        }
        self.t = (self.t + FRAME.as_millis() as f32 / span_ms).min(1.0);
        self.t < 1.0
    }

    fn settled(&self) -> bool {
        self.t >= 1.0
    }

    /// Ease-out (quadratic): quick off the mark, gentle into the seat.
    fn eased(&self) -> f32 {
        let t = self.t.clamp(0.0, 1.0);
        1.0 - (1.0 - t) * (1.0 - t)
    }
}

/// The working-agent sweep: the shared phase driving every card whose
/// agent is producing output — a breath in a BACKGROUND card's border
/// ring, and on the ACTIVE card only, a band of light crossing its wash
/// ([`theme::project_card`]). Same tick-chain idiom as [`Anim`] and
/// generation-stamped for the same reason, but it LOOPS rather than
/// settling — and it is linear, since an ease would make a repeating pass
/// lurch at the seam. Also instanced as `sync_spin`, the phase behind
/// the status bar's sync spinner — same mechanics, different audience.
#[derive(Default)]
struct Sweep {
    phase: f32,
    stamp: u64,
    running: bool,
}

impl Sweep {
    /// Begin a chain, or `None` if one is already in flight.
    fn start(&mut self) -> Option<u64> {
        if self.running {
            return None;
        }
        self.running = true;
        self.phase = 0.0;
        self.stamp += 1;
        Some(self.stamp)
    }

    /// Advance one frame. `None` means the tick was stale; otherwise the
    /// bool says whether the phase wrapped — the moment cards that have
    /// gone quiet may drop out, since the band is off-card there and their
    /// light goes out at the edge instead of mid-pass.
    fn tick(&mut self, generation: u64) -> Option<bool> {
        if generation != self.stamp {
            return None;
        }
        self.phase += SWEEP_FRAME.as_millis() as f32 / SWEEP_MS;
        Some(if self.phase >= 1.0 {
            self.phase -= 1.0;
            true
        } else {
            false
        })
    }
}

/// The clipboard handle that owns a staged composer attachment. See
/// `composer_deliver`.
static STAGING_CLIPBOARD: std::sync::Mutex<Option<arboard::Clipboard>> =
    std::sync::Mutex::new(None);

/// Pause after each attachment's Ctrl+V so the agent ingests the staged
/// image before the clipboard is overwritten or the text lands (GTK's
/// INGEST_MS).
const COMPOSER_INGEST: Duration = Duration::from_millis(400);

fn main() -> iced::Result {
    env_logger::init();
    // GTK's HANDLES_OPEN: a second launch hands its projects to the
    // running window and exits. Keys are normalized HERE, against this
    // process's cwd — the instance would resolve a relative path against
    // its own.
    //
    // Options are answered before that: every argument is otherwise a
    // project, so `tuxflow --version` used to hand the running window a
    // project called "--version" and save it into projects.toml.
    // The first option decides; the rest are not read.
    if let Some(arg) = std::env::args().skip(1).find(|a| a.starts_with('-')) {
        match arg.as_str() {
            "-V" | "--version" => println!("tuxflow {}", env!("CARGO_PKG_VERSION")),
            "-h" | "--help" => println!(
                "Usage: tuxflow [PROJECT]...\n\n  PROJECT  a directory, a file:// URI or ssh://host/dir\n\n  -V, --version  print the version\n  -h, --help     print this help"
            ),
            _ => {
                eprintln!("tuxflow: unknown option '{arg}' (try --help)");
                std::process::exit(2);
            }
        }
        return Ok(());
    }
    let keys: Vec<String> = std::env::args()
        .skip(1)
        .map(|a| normalize_key(&a))
        .collect();
    if let instance::Claim::Forwarded = instance::claim(&keys) {
        return Ok(());
    }
    // Ahead of anything that touches iced's font system: its scan of
    // every installed font is what a first launch after boot waits on,
    // and this makes that scan cheap from a cold cache.
    fonts::warm_page_cache();
    // What Settings' font pickers list, ready before the first open.
    fonts::preload_families();
    // VTE set TERM for its children silently; on this stack it is the
    // embedder's job (spike finding — top/less break without it).
    alacritty_terminal::tty::setup_env();

    // GTK parity: reopen with the last session's geometry, saved on close.
    // Position is X11 — Wayland ignores Specific placement and only honors
    // size and maximized. A saved position is passed even when maximized so
    // the window maximizes on the monitor it was closed on.
    let window = LocalState::load().window;
    iced::application(App::new, App::update_and_sweep, App::view)
        .theme(|_: &App| {
            if theme::pal().light {
                iced::Theme::Light
            } else {
                iced::Theme::Dark
            }
        })
        // The pane carries no toolbar, so the window title says what it
        // used to: which project, and what the selected process calls
        // itself right now (its OSC title, else its configured name).
        // Capped — agents write whole sentences into the OSC title.
        .title(|app: &App| match app.active_project() {
            Some(p) => match p.entries.get(p.selected) {
                Some(entry) => format!(
                    "TuxFlow - {}: {}",
                    p.name,
                    entry.display_title().chars().take(70).collect::<String>()
                ),
                None => format!("TuxFlow - {}", p.name),
            },
            None => String::from("TuxFlow"),
        })
        .window(iced::window::Settings {
            size: Size {
                width: window.width.max(1) as f32,
                height: window.height.max(1) as f32,
            },
            maximized: window.maximized,
            position: match (window.x, window.y) {
                (Some(x), Some(y)) => {
                    iced::window::Position::Specific(iced::Point::new(x as f32, y as f32))
                }
                _ => iced::window::Position::Default,
            },
            // WM_CLASS on X11, app_id on Wayland: the desktop file's
            // basename, so the shell pairs the window with its launcher
            // entry and icon (StartupWMClass says the same).
            platform_specific: iced::window::settings::PlatformSpecific {
                application_id: String::from("com.tuxflow.TuxFlow"),
                ..Default::default()
            },
            ..Default::default()
        })
        .exit_on_close_request(false)
        .subscription(App::subscription)
        .run()
}

/// A pasted image waiting on the composer: where it lives on the machine
/// the agent runs on, the pixels (re-staged as the local clipboard at send
/// time), and the chip's thumbnail.
#[derive(Clone, Debug)]
struct Attachment {
    path: String,
    width: u32,
    height: u32,
    rgba: std::sync::Arc<Vec<u8>>,
    thumb: iced::widget::image::Handle,
}

/// One release check on a worker (15-min cache in core). The install-kind
/// probe (`dpkg -S`) rides the same worker so the card knows its buttons
/// before it opens.
fn update_check_task() -> Task<Event> {
    Task::perform(
        tokio::task::spawn_blocking(|| {
            let info = update::check_for_update(VERSION)?;
            let can_install =
                info.deb_url.is_some() && matches!(update::install_kind(), InstallKind::Deb);
            Some((info, can_install))
        }),
        |joined| Event::UpdateChecked(joined.ok().flatten()),
    )
}

/// Serve the single-instance socket: each accepted connection is one
/// launch's keys. Ends at once when this process is not the instance.
fn instance_stream() -> impl iced::futures::Stream<Item = Vec<String>> + Send {
    // `accept` must be the ASYNC one. A blocking accept parked on
    // `spawn_blocking` never returns, and a tokio runtime being dropped
    // waits for every blocking task that has started — so closing the
    // window tore everything down and then left the process alive forever,
    // still holding its tunnels and whatever terminals were running. An
    // async accept is simply cancelled with the runtime. Only the exchange
    // itself blocks, and that is bounded by `read_request`'s timeout.
    iced::futures::stream::unfold(None::<tokio::net::UnixListener>, |listener| async move {
        let listener = match listener {
            Some(l) => l,
            None => {
                let l = instance::take_listener()?;
                l.set_nonblocking(true).ok()?;
                tokio::net::UnixListener::from_std(l).ok()?
            }
        };
        loop {
            let (stream, _) = listener.accept().await.ok()?;
            let exchange = tokio::task::spawn_blocking(move || {
                let mut stream = stream.into_std()?;
                stream.set_nonblocking(false)?;
                let keys = instance::read_request(&mut stream)?;
                instance::ack(&mut stream);
                std::io::Result::Ok(keys)
            });
            match exchange.await {
                Ok(Ok(keys)) => return Some((keys, Some(listener))),
                Ok(Err(e)) => log::warn!("instance request unreadable: {e}"),
                Err(_) => return None,
            }
        }
    })
}

enum Phase {
    /// Remote probe in flight on a worker.
    Loading,
    Ready,
    /// Probe failed; bool = retryable (host unreachable vs bad project).
    Failed(String, bool),
}

/// One open project: its own processes, port knowledge, tunnels and poll
/// cadence. `id` is stable across closes — timer events must never land on
/// whatever project inherited a vec index.
struct ProjectState {
    id: u64,
    location: ProjectLocation,
    name: String,
    phase: Phase,
    entries: Vec<ProcessEntry>,
    selected: usize,
    expanded: bool,
    ports: PortDetector,
    tunnels: Option<TunnelManager>,
    port_map: HashMap<u16, u16>,
    poll_interval: Duration,
    poll_chain_started: bool,
    terminals_created: usize,
    git: Option<tuxflow_core::remote::git::GitStatus>,
    /// Working-tree line counts behind the status bar's changes chip.
    /// Separate from `git` because it costs its own round trips — the
    /// porcelain status can't produce `+N −M`.
    diffstat: tuxflow_core::remote::git::DiffStat,
    /// When the status shown in `git`/`diffstat` was read. Polls run
    /// side by side (the plain poll beside a fetch, a tick beside a sync's
    /// settle) and land in any order, so a report read EARLIER than the
    /// one shown is dropped (`apply_git`): a plain poll that read the refs
    /// before a fetch moved them, landing after it, put ↓0 back over the
    /// fetch's ↓1 until the next tick 20 s later.
    git_read_at: Option<Instant>,
    /// The project's avatar, resolved once at load; None falls back to the
    /// initials square. Already checked to exist — `view` runs every frame
    /// and must never stat the disk.
    icon: Option<PathBuf>,
    /// The pre-merge config list the load produced (tuxflow.toml's authored
    /// processes, or detection). Edit Project resolves its Hidden and
    /// Detected groups from this — GTK keeps its load-time stacks for the
    /// same job, because re-detecting a REMOTE project live would be an ssh
    /// round trip mid-dialog (local projects re-detect live on top of it).
    detected_configs: Vec<ProcessConfig>,
    /// Everything the load-time detection found BEFORE the conservative
    /// trim — remote only (a local project re-detects live when the edit
    /// form opens). The add flow offers this full list, so a process
    /// deselected there is in `deleted_processes` with no copy anywhere
    /// else; without this pool Edit Project's Hidden group could not show
    /// it, and the user's "hidden" list came up shorter than what they
    /// had deselected.
    detected_full: Vec<ProcessConfig>,
    /// The card is riding the working-agent sweep. Set when an agent here
    /// starts producing output, cleared only at a pass boundary — see
    /// [`Sweep::tick`].
    sweeping: bool,
    /// Whether the project sat in the running TIER at the last look —
    /// [`App::refresh_recent_order`] stamps `last_used` and re-sorts the
    /// sidebar on the flip, GTK's `refresh_project_running_state`. Starts
    /// false, so a project loading with live sessions (reattach) flips and
    /// stamps like a start, while a project loading idle stamps nothing —
    /// stamping at load would re-date every project and wipe the saved
    /// recency order.
    was_running: bool,
    /// Hash of the last tmux buffer the clipboard bridge published for
    /// this project (primed at open with whatever a previous session left
    /// on the host). The bridge's hash gate — see
    /// [`remote::tmux_buffer_publishable`].
    clip_seen: u64,
    /// The project's MCP server while Settings → Integrations has it on:
    /// started at boot (before the first spawn, so every process is born
    /// knowing its socket), stopped with the project or the setting.
    mcp: Option<McpLink>,
    /// What this remote project's launch list on the host was last built
    /// from ([`processes::launch_fingerprint`]); 0 = never published.
    launch_fingerprint: u64,
}

/// One project's live MCP server: the socket, the bridge its snapshots
/// are written through, and the command stream's abort handle.
struct McpLink {
    handle: tuxflow_core::mcp::server::McpServerHandle,
    bridge: tuxflow_core::mcp::bridge::McpBridge,
    commands: iced::task::Handle,
    /// What the snapshot table was last built from — see
    /// [`App::sync_mcp_snapshots`].
    fingerprint: u64,
}

impl ProjectState {
    fn key(&self) -> String {
        self.location.key()
    }

    /// Forward, 1:1, ports the host saw `session`'s process tree listen on
    /// (`ensure_exact`): remote dev servers bake their own port into URLs
    /// they serve. A taken local port is a hard failure by design, not a
    /// remap. Returns whether a new forward opened.
    fn forward_exact(&mut self, session: &str, ports: &[u16]) -> bool {
        let Some(tunnels) = &mut self.tunnels else {
            return false;
        };
        let mut opened = false;
        for &port in ports {
            if self.port_map.contains_key(&port) {
                continue;
            }
            match tunnels.ensure_exact(port) {
                Some(local) => {
                    self.port_map.insert(port, local);
                    opened = true;
                    log::info!("exact forward {port} for {session}");
                }
                None => log::warn!("exact forward for {port} failed — local port taken"),
            }
        }
        opened
    }

    fn running(&self) -> usize {
        self.entries.iter().filter(|e| e.is_running()).count()
    }

    /// Whether the card should read as live. Wider than [`running`], which
    /// feeds the counter pill: GTK's `project_has_running` counts
    /// `Restarting` too, and a `Reconnecting` remote process is the same
    /// case — its tmux session is alive on the host, only the link is
    /// down, so the card must not go dark mid-reconnect.
    fn has_running(&self) -> bool {
        self.entries.iter().any(|e| {
            matches!(
                e.status,
                Status::Running | Status::Restarting(_) | Status::Reconnecting(_)
            )
        })
    }

    /// At least one agent in here is producing output right now.
    fn agent_working(&self) -> bool {
        self.entries.iter().any(|e| e.busy())
    }
}

struct ProcessForm {
    name: String,
    command: String,
    working_dir: String,
    agent: bool,
    /// The user has edited the name, so an agent-preset pick must stop
    /// rewriting it. Without this, choosing a preset after naming the
    /// process silently discards the name.
    name_touched: bool,
    start_with_project: bool,
    auto_restart: bool,
    open_in_browser: bool,
    /// Comma-separated `restart_when_changed` globs, as typed; parsed on
    /// submit by core's `parse_patterns` (GTK's Watch Patterns row).
    watch: String,
    /// Some((project id, entry index)) when editing an existing process.
    editing: Option<(u64, usize)>,
    original_category: ProcessCategory,
    /// Why the last submit was refused (duplicate name, empty fields).
    /// Cleared on the next edit of any text field — a refusal with no
    /// message is a dead button, and taking the form down with everything
    /// typed in it is worse.
    error: Option<String>,
    /// A scheduled task (its id) the agent being added starts with: the
    /// task card's "Add agent", for a project that had none.
    hand_task: Option<String>,
}

struct App {
    projects: Vec<ProjectState>,
    /// Index of the project owning the main pane.
    active: usize,
    saved: SavedProjects,
    app_keys: AppKeys,
    /// The shared settings.toml — this shell's single authority. The
    /// settings view mutates it and saves immediately on every change,
    /// like the GTK dialog's per-row save points.
    settings: AppSettings,
    /// Machine-local state (geometry, recency, sidebar groups) — kept out
    /// of the synced settings/projects files; see core `config::state`.
    state: LocalState,
    /// When the app was open before this launch: a session on a host newer
    /// than this was started while it was closed.
    opened_after: Option<SystemTime>,
    /// Settings view state; `Some` = the main pane shows settings.
    settings_ui: Option<settings_ui::State>,
    /// Git Changes view state; `Some` = the main pane shows it. Like
    /// settings, it takes the pane rather than floating over it — a diff
    /// wants the whole window, and GTK's dialog opens at the parent's
    /// full size for the same reason.
    git_ui: Option<git_view::State>,
    /// Every project's dated tasks (core `config::schedule`), a synced
    /// file of its own.
    schedule: Schedule,
    /// Schedule view state; `Some` = the main pane shows the agenda.
    schedule_ui: Option<schedule_view::State>,
    /// The wall clock as the schedule last read it. `view` runs every
    /// frame and must not ask for the local time each one; what "today"
    /// is only has to follow the clock to the minute.
    now_local: due::NaiveDateTime,
    /// (overdue, due today) over every project — the header button's dot
    /// and tooltip. Kept by [`App::schedule_changed`].
    schedule_counts: (usize, usize),
    /// Each project's next due task as its sidebar card and the status
    /// bar word it, by project id. Kept with the counts: the sidebar is
    /// redrawn up to 20 times a second and must not sort tasks each time.
    schedule_hints: HashMap<u64, DueHint>,
    /// Up to when reminders have been given. Apart from `now_local`, which
    /// every change to the schedule moves: only the tick moves this one,
    /// so a task falling due between two ticks is never stepped over.
    schedule_reminded: due::NaiveDateTime,
    /// Projects whose one-click status-bar sync (fetch + ff-pull + push)
    /// is still owed something, by project id: the sync command itself,
    /// and then the settle window until the follow-up poll the sync
    /// launched repaints the counters (`GitSyncSettled`). The chip wears
    /// the spinner — counters hidden, click dead — through BOTH: showing
    /// the pre-sync numbers next to a spinner reads as "the sync did
    /// nothing", and releasing at sync-done redisplays exactly those
    /// numbers for the second or two the refresh takes, a stale flash
    /// (GTK's `set_git_syncing(false)` rides its refresh callback for the
    /// same reason). Keyed rather than a bare bool because a remote sync
    /// takes seconds and the user can switch projects under it — an
    /// unkeyed flag put the spinner on project B's chip and hung B's repo
    /// name on A's failure notice.
    git_syncing: std::collections::HashSet<u64>,
    /// Hold-to-talk relays by TERMINAL id (core `remote/hold.rs`): a held
    /// Space in a remote agent terminal is generated on the host, not
    /// forwarded byte-by-byte — see fork patch 22 for why.
    hold_relays: HashMap<u64, remote::hold::HoldRelay>,
    /// Hosts whose clipboard-bridge prime is in flight — projects opening
    /// meanwhile wait for its answer instead of asking again.
    clip_priming: std::collections::HashSet<String>,
    /// What the hosts' sidebar-order files were last written from
    /// ([`Self::sync_launch_order`]); 0 = never.
    launch_order: u64,
    /// Where each host stands with keeping its own tasks
    /// (design/host-owned-state.md), by alias. Absent = not asked yet.
    host_links: HashMap<String, HostLink>,
    /// What a connect under way started a host from, for a host whose
    /// tasks were still in this desktop's file: what changed here
    /// meanwhile is sent after it (`Schedule::carry_local_changes`).
    host_first: HashMap<String, HostState>,
    /// The sync spinner's phase: a second [`Sweep`] chain at the same
    /// 20 fps cadence, alive only while `git_syncing` is non-empty. One
    /// chain serves however many syncs overlap.
    sync_spin: Sweep,
    /// Projects with a status-chip `git fetch` in flight, by id, with
    /// when it started. Without the fetch the chip's ↓ can never light up
    /// on its own — `branch.ab` counts against the last-FETCHED upstream
    /// ref. Guarded because a down remote host blocks each git call ~10 s
    /// (GTK's poller keeps one in-flight flag for the same reason):
    /// skipping a tick is free, stacking another blocked worker is not.
    /// The start time is the guard's escape hatch: an entry older than
    /// `FETCH_GUARD_EXPIRY` is treated as gone. A fetch that never
    /// reported back would otherwise exclude its project from fetching
    /// for the rest of the session — the chip keeps its branch name and
    /// its counters from the plain polls, and the ↓ for a teammate's push
    /// simply never appears, with nothing to say why.
    git_fetching: std::collections::HashMap<u64, Instant>,
    /// GitTick firings so far — every third one fetches (the 20 s local
    /// tick at GTK's 60 s "poll git pull indicator" cadence).
    git_ticks: u64,
    /// Identifies the open Git Changes view's poll chain, so a rapid
    /// close-and-reopen doesn't leave two of them polling one view.
    git_tick_stamp: u64,
    /// Seed for each add-project form's generation stamps, strided so no
    /// two form instances ever share a stamp value — an in-flight listing
    /// or probe outlives its form, and must not be accepted by the next one.
    add_form_epoch: u64,
    /// A (heading, body) message awaiting an OK — GTK's AlertDialog for
    /// things that failed but need no decision.
    notice: Option<(String, String)>,
    /// What an agent just did on this machine over MCP (clipboard, a
    /// delivered file) — a corner card that asks nothing and leaves on its
    /// own.
    toast: Option<Toast>,
    /// Names each toast, so an expiry timer only takes down its own.
    toast_serial: u64,
    /// A file drag is over the window.
    file_hover: bool,
    /// The status bar's update chip state.
    update_badge: UpdateBadge,
    /// The update card, when one of its stages is up.
    update_card: Option<UpdateCard>,
    /// Agent subscription limits, one entry per account (merged over
    /// machines): what the header ring and its card draw.
    usage: Vec<AccountUsage>,
    /// The last answer of each machine (`None` = this one), merged into
    /// `usage`; kept apart so one machine's fresh answer replaces only
    /// its own.
    usage_by_machine: BTreeMap<Option<String>, Vec<AccountUsage>>,
    /// Per machine that has answered: does the user keep a Claude Code
    /// status line of their own there? Only a known `false` lets TuxFlow
    /// pass its own to that machine's agents (`usage_line_for`).
    usage_own_status_line: BTreeMap<Option<String>, bool>,
    /// When each machine was last asked: several agents finishing together
    /// share one read (`usage::MIN_GAP`).
    usage_asked: BTreeMap<Option<String>, Instant>,
    /// Reads in flight, for the card's "Reading…".
    usage_pending: usize,
    usage_read_at: Option<Instant>,
    /// The usage card is up.
    usage_open: bool,
    /// A dpkg-owned binary with a .deb on the release: the card can
    /// install in place. Probed with the check.
    update_can_install: bool,
    /// The message box under an agent terminal — multi-line, like GTK's
    /// TextView: Enter sends, Shift+Enter breaks the line.
    composer: text_editor::Content,
    /// Pending image attachments — chips above the composer, delivered
    /// ahead of the text on send.
    composer_attachments: Vec<Attachment>,
    /// (project id, term id) the attachments were pasted for. Paths are
    /// machine-specific, so a selection change drops them (GTK's
    /// `context` on the composer bar).
    composer_context: Option<(u64, u64)>,
    /// Header toggle (GTK: the AdwOverlaySplitView sidebar). Runtime-only,
    /// like GTK — a fresh launch always shows the sidebar.
    sidebar_visible: bool,
    /// The collapse/expand glide toward whatever `sidebar_visible` now
    /// says. Until it settles the sidebar is mid-flight, not at either end.
    sidebar_anim: Anim,
    /// Sidebar filter (GTK: the header search toggle + SearchEntry).
    filter_open: bool,
    /// The desktop's light/dark preference (portal), for the System scheme.
    /// None = no portal answered; the shell stays dark then.
    system_light: Option<bool>,
    filter_query: String,
    filter_input: iced::widget::Id,
    /// Which sidebar row the pointer is on: (project id, process index),
    /// index None = the project header. Drives the cluster slide-in.
    hovered_row: Option<(u64, Option<usize>)>,
    hover_anim: Anim,
    /// A sidebar drag in progress (see [`Drag`]).
    drag: Option<Drag>,
    /// Generation of the drag auto-scroll tick chain (the restart-timer
    /// idiom: a tick carrying an old stamp stops).
    drag_tick: u64,
    /// The sidebar list's scrollable, addressed by drag auto-scroll.
    sidebar_scroll: iced::widget::Id,
    /// Ctrl is down right now, so the rows the digit switcher can reach are
    /// wearing their keycaps. Nothing about the chords depends on this — it
    /// only decides whether the sidebar is currently answering "which one
    /// is 3?", which is why it can be dropped on focus loss without care.
    ctrl_held: bool,
    /// Shift is down — read at the search bar's submit, which is how a
    /// text_input's Enter (it carries no modifiers) becomes GTK's
    /// Shift+Enter "previous match".
    shift_held: bool,
    /// The window has keyboard focus — GTK's `window.is_active()`, half of
    /// the notification focus gate. Starts false: the WM's focus-in lands
    /// as a Focused event once the window is mapped, and until then
    /// "not looking at it" is the assumption that lets a bell through.
    window_focused: bool,
    /// Shared by every card riding it, so their bands stay in step.
    sweep: Sweep,
    /// Last pointer position in window coords — where a right-click's
    /// context menu opens (mouse_area reports no position itself).
    cursor: iced::Point,
    /// An open right-click menu (GTK's sidebar popovers).
    context_menu: Option<MenuTarget>,
    /// A pending destructive action awaiting its GTK-style confirmation.
    confirm: Option<ConfirmAction>,
    search_open: bool,
    search_query: String,
    search_hit: Option<bool>,
    search_input: iced::widget::Id,
    palette_open: bool,
    palette_query: String,
    palette_index: usize,
    palette_input: iced::widget::Id,
    /// The palette's result list, addressed by `palette_snap`.
    palette_scroll: iced::widget::Id,
    add_project: Option<add_project::State>,
    add_command: Option<ProcessForm>,
    /// The Add SSH Connection form; `Some` = the main pane shows it.
    add_ssh: Option<add_ssh::State>,
    /// Edit Project form; `Some` = the main pane shows it. Mutually
    /// exclusive with the two add forms, like the GTK dialogs they port.
    edit_project: Option<edit_project::State>,
    /// Live inner size (resize events); the sidebar takes a fraction of
    /// the width (GTK parity). The *position* is never tracked from Moved
    /// events — those carry the client-area point while restore sets the
    /// frame origin, so a save/restore cycle through them drifts the
    /// window by the WM's frame extents. Saves query
    /// `window::position()` (winit outer_position) instead.
    window_size: Size,
    /// Bumped on every move/resize; the debounced save only fires for the
    /// newest generation, so a drag writes once, not per pixel.
    geometry_gen: u64,
    next_project_id: u64,
    next_term_id: u64,
}

/// A sidebar drag from press to release — GTK's DragSource/DropTarget pair
/// as app state, since iced widgets can neither start a drag nor accept
/// one. A press on a row opens a CANDIDATE; travelling past
/// [`dnd::DRAG_THRESHOLD`] makes it a drag (until then a release is a
/// click, which the row's button handles as usual).
#[derive(Debug, Clone, Copy)]
struct Drag {
    /// The row being dragged: (project id, process index / None = header).
    source: (u64, Option<usize>),
    /// Window-space press position, for the threshold.
    origin: iced::Point,
    /// Pointer offset inside the row and the row's size — the ghost is
    /// drawn at `pointer - offset`, so it lifts off exactly where the row
    /// was and stays under the grab point.
    grab: dnd::Grab,
    active: bool,
    /// The slot the pointer is over — a LEGAL target row and which half.
    /// Illegal rows (another project's process, a process over a header)
    /// never get here, so no indicator promises a drop that would be
    /// refused.
    over: Option<((u64, Option<usize>), dnd::Over)>,
    /// Pointer distances to the sidebar's visible edges, for auto-scroll;
    /// None while the pointer is off the list.
    edges: Option<dnd::Edges>,
}

/// A right-click's target row: process index, or None for the project
/// header. `at` is the click position (menus open at the pointer).
#[derive(Debug, Clone, Copy)]
struct MenuTarget {
    project: u64,
    index: Option<usize>,
    at: iced::Point,
}

/// Destructive sidebar actions ask first, like GTK's AlertDialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfirmAction {
    RemoveProject(u64),
    DeleteProcess { project: u64, index: usize },
}

/// The running binary's version — what the release check compares
/// against. One workspace version, so this is the .deb's too.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the status bar's update chip means, and so what a click opens
/// (GTK's `UpdateBadge`).
#[derive(Clone)]
enum UpdateBadge {
    Hidden,
    /// A newer release exists upstream; click to see notes and install.
    Available(UpdateInfo),
    /// The newer release is already installed — this window is just still
    /// running the old code. Click goes straight to the restart prompt.
    RestartRequired,
}

/// The update card's stages — GTK's `update_dialog` as one overlay card:
/// notes + install, the blocking download/install (which ends in the
/// restart), and the restart offer for an update installed behind our back.
#[derive(Clone)]
enum UpdateCard {
    /// Release notes with Later / View release / Install and restart —
    /// the last only when `can_install` (a dpkg-owned binary and a .deb
    /// on the release).
    Available { info: UpdateInfo, can_install: bool },
    /// Download + `pkexec apt-get install` running on a worker. No
    /// buttons: nothing here can be cancelled from our side.
    Installing,
    /// The new version is on disk without our asking (the system's software
    /// manager), or our own restart failed: Later / Restart now.
    Installed,
}

/// Probe success: project name if configured, process configs, live tmux
/// sessions, and whatever the icon plan fetched. Failure: message +
/// whether it's worth retrying.
type ProbeResult = Result<ProbeOk, (String, bool)>;

fn flatten_stacks(stacks: Vec<detector::DetectedStack>) -> Vec<ProcessConfig> {
    stacks
        .into_iter()
        .flat_map(|s| s.suggested_processes)
        .collect()
}

/// The probe's payload — a struct rather than a tuple because the icon made
/// it four wide and `p.2` stopped saying anything.
#[derive(Debug, Clone)]
struct ProbeOk {
    name: Option<String>,
    /// What the project loads with: an authored `tuxflow.toml`'s processes,
    /// or the CONSERVATIVE detection subset.
    configs: Vec<ProcessConfig>,
    /// `configs` came from a `tuxflow.toml`, so it is not held to the
    /// project's detection baseline (`load_local_configs`' flag).
    authored: bool,
    /// Everything detection found, conservative or not — the pool Edit
    /// Project resolves the Hidden group from (see `detected_full`).
    detected_full: Vec<ProcessConfig>,
    live_sessions: Vec<LiveSession>,
    /// The host's own file, read in the same round trip.
    host_state: Option<HostState>,
    /// The icon plan's result — a copy pulled into `~/.cache/tuxflow/icons/`
    /// and its host ref, when the saved entry alone doesn't give one here.
    icon: Option<remote::icon::Fetched>,
}

/// One command-palette row's target. GTK's palette is a flat list of
/// action items (`New …`, Stop/Restart all), navigation items (one per
/// process) and project items; the iced palette had only the middle tier.
#[derive(Debug, Clone)]
enum PaletteEntry {
    Action(PaletteAction),
    Process { project: u64, index: usize },
    Project(u64),
}

#[derive(Debug, Clone)]
enum PaletteAction {
    /// Index into `agents::AGENT_PRESETS` — opens the agent form with
    /// that preset picked.
    NewAgent(usize),
    NewCustomAgent,
    NewCommand,
    NewTerminal,
    NewSsh,
    NewProject(add_project::Kind),
    OpenSchedule,
    NewTask,
    /// Every project's running processes, not the active card's.
    StopAll,
    RestartAll,
}

/// A palette row as listed: GTK's category chip, the label the query is
/// matched against, and what picking it does.
#[derive(Debug, Clone)]
struct PaletteRow {
    category: &'static str,
    label: String,
    entry: PaletteEntry,
}

#[derive(Debug, Clone)]
enum Event {
    Terminal(iced_term::Event),
    WindowResized(Size),
    /// A Moved event arrived — only ever a trigger for the debounced
    /// save, never a position source (see `window_size` field comment).
    WindowMoved,
    /// A file dragged from a file manager landed on the window (one event
    /// per file). Goes to the terminal on the pane: its path typed for a
    /// local project, uploaded first for a remote one.
    FileDropped(std::path::PathBuf),
    /// A file drag entered (true) or left (false) the window — the pane
    /// says whether it would take the drop.
    FileHover(bool),
    /// A dropped file never reached the host — said out loud, since the
    /// user is otherwise left waiting for a path that will not appear.
    FileUploadFailed(String),
    WindowCloseRequested(iced::window::Id),
    WindowClose {
        id: iced::window::Id,
        maximized: bool,
        position: Option<iced::Point>,
    },
    /// Debounced geometry persistence — `make dev-iced` kills the process
    /// on rebuild, so waiting for a clean close would lose every move.
    GeometrySettled(u64),
    SaveGeometry {
        maximized: bool,
        position: Option<iced::Point>,
    },
    /// Post-launch placement correction (GTK's restore_window_placement
    /// trick): measure where the frame actually landed and fix the delta.
    RestoreSettle,
    /// Re-request maximize once the window is mapped (the pre-map hint
    /// is dropped on X11).
    RestoreMaximize,
    RestoreMeasured {
        id: iced::window::Id,
        actual: Option<iced::Point>,
    },
    OpenSettings,
    /// The header's calendar button and its chord: open the schedule, or
    /// close it when it is the view showing.
    ToggleSchedule,
    /// Open the schedule, on one project's tasks when given its id.
    OpenSchedule(Option<u64>),
    ScheduleMsg(schedule_view::Msg),
    /// The host answered whether a stopped agent's session is alive there,
    /// asked before starting it with a scheduled task (`hand_task`).
    HandTaskChecked {
        project: u64,
        name: String,
        /// The start-with-the-task command line, for when it is not.
        command: String,
        /// The task's title, for the toast.
        title: String,
        alive: bool,
    },
    /// The schedule's look at the clock, every [`SCHEDULE_TICK`].
    ScheduleTick,
    /// Claude sessions, by their files, that have nothing running any more.
    BackgroundOver(Vec<String>),
    /// A host was asked to keep its own data (`host_store::connect`).
    HostConnected {
        host: String,
        result: Result<Connected, String>,
    },
    /// A batch of task changes reached a host, or did not; `through` is the
    /// last change it carried.
    HostApplied {
        host: String,
        /// The last task change and project change it carried, if any.
        tasks_through: Option<u64>,
        projects_through: Option<u64>,
        result: Result<HostState, String>,
    },
    /// A host's tasks as of the tick; None = unchanged.
    HostRefreshed {
        host: String,
        result: Result<Option<HostState>, String>,
    },
    ToggleSidebar,
    ToggleFilter,
    FilterInput(String),
    SettingsMsg(settings_ui::Msg),
    Probed {
        project: u64,
        result: ProbeResult,
    },
    /// The microphone bridge for a freshly probed remote project reported
    /// (up, refused, or timed out). Carries the probe's live sessions, since
    /// the boot that reattaches them waited on this.
    MicBridgeReady {
        project: u64,
        live_sessions: Vec<LiveSession>,
        result: Result<(), String>,
    },
    /// The desktop's light/dark preference changed (portal signal).
    SystemScheme(bool),
    /// A mouse press landed on the terminal pane — GTK's auto-hide trigger
    /// (Settings → Sidebar): clicking into the terminal collapses the
    /// sidebar to the rail, where its toggle still lives.
    TerminalPressed,
    /// An agent's tool call on a project's MCP socket (start / stop /
    /// restart / read logs). The reply travels back inside the request.
    McpCommand {
        project: u64,
        request: mcp::Request,
    },
    /// Settings → Remote Microphone switched on: one (host, reason) per
    /// bridge that could not be brought up.
    MicBridgeReport(Vec<(String, String)>),
    /// A debounced batch of paths changed under a local project that has
    /// `restart_when_changed` patterns (the watcher subscription).
    FilesChanged {
        project: u64,
        paths: Vec<PathBuf>,
    },
    RetryProbe(u64),
    SelectProcess {
        project: u64,
        index: usize,
    },
    Start {
        project: u64,
        index: usize,
    },
    Stop {
        project: u64,
        index: usize,
    },
    Restart {
        project: u64,
        index: usize,
    },
    /// Project-header cluster (GTK's hover controls): start every
    /// process marked start_with_project / restart / stop the running.
    StartAll(u64),
    RestartAll(u64),
    StopAll(u64),
    /// Scroll the sidebar so the project's card is in view — sent after a
    /// start the user asked for, one update later so the recent-first
    /// reorder (top of `update`) has already moved the card.
    RevealProject(u64),
    /// Pointer entered/left a sidebar row (index None = project header).
    RowEnter {
        project: u64,
        index: Option<usize>,
    },
    RowExit {
        project: u64,
        index: Option<usize>,
    },
    /// One frame of the cluster slide-in.
    HoverTick(u64),
    /// A left press on a sidebar row: a drag candidate (GTK's DragSource
    /// `prepare`). Becomes a drag once the pointer travels past
    /// [`dnd::DRAG_THRESHOLD`]; released before that it was a click, and
    /// the row's button already got it.
    DragPress {
        row: (u64, Option<usize>),
        grab: dnd::Grab,
    },
    /// The pointer is over a row's upper (`before`) or lower half while a
    /// drag is active — GTK's DropTarget `motion`.
    DragOver {
        row: (u64, Option<usize>),
        over: dnd::Over,
    },
    /// Pointer distance to the sidebar's visible edges while dragging,
    /// None off the list.
    DragEdges(Option<dnd::Edges>),
    /// One frame of drag auto-scroll.
    DragTick(u64),
    /// Left button released anywhere: the drop, or the end of a click.
    PointerReleased,
    /// The window lost focus: a held Ctrl comes back up unseen, and a
    /// drag's release will never arrive.
    WindowUnfocused,
    /// The window gained focus — the other edge of the notification gate.
    WindowFocused,
    /// One frame of the sidebar's collapse/expand glide.
    SidebarTick(u64),
    /// Fixed-interval sample of which agents are producing output.
    ActivityTick,
    /// One frame of the working-agent sweep.
    SweepTick(u64),
    /// One frame of the sync chip's spinner.
    SyncSpinTick(u64),
    CursorMoved(iced::Point),
    /// The modifier set changed — Ctrl reveals/hides the sidebar's
    /// keycaps, Shift decides the search bar's submit direction.
    ModifiersHeld(iced::keyboard::Modifiers),
    /// Right-click on a sidebar row (index None = project header).
    OpenContextMenu {
        project: u64,
        index: Option<usize>,
    },
    CloseContextMenu,
    /// A picked menu item: close the menu, then run the wrapped event.
    MenuAction(Box<Event>),
    /// GTK menu backings without a button elsewhere.
    CopyText(String),
    OpenInEditor(u64),
    ToggleProcessAt {
        project: u64,
        index: usize,
    },
    /// Restart an agent into an earlier conversation: the latest one
    /// (`Resume::Last`) or the agent's own chooser (`Resume::Pick`).
    ResumeAgentAt {
        project: u64,
        index: usize,
        how: Resume,
    },
    EditProcessAt {
        project: u64,
        index: usize,
    },
    /// Destructive actions route through a confirmation card first.
    ConfirmRequest(ConfirmAction),
    ConfirmCancel,
    ConfirmProceed,
    AddTerminal(u64),
    ToggleExpanded(u64),
    /// Keyed by TERMINAL, not entry index: the sidebar can be reordered
    /// while a backoff runs, and an index would fire the restart — or the
    /// auto-open below — at whichever row moved into its slot.
    RestartDue {
        term: u64,
        generation: u64,
    },
    GitTick,
    /// Background fetch of the projects NOT on screen, one after the
    /// other; `None` starts a pass (see `git_sweep_step`).
    GitSweep(Option<u64>),
    /// 30 s chain: are the remote MCP sockets still answered?
    McpHealthTick,
    /// 10 s chain: which sessions are alive on each remote host?
    SessionsTick,
    /// `usage::POLL_INTERVAL` chain: re-read every machine's agent usage.
    UsageTick,
    /// An agent on these machines finished a turn `usage::AFTER_TURN` ago.
    UsageAfterTurn(BTreeSet<Option<String>>),
    /// One machine's answer; `None` = it could not be asked.
    UsageRead(Option<String>, Option<usage::Reading>),
    /// The header ring was pressed.
    ToggleUsage,
    CloseUsage,
    UsageRefresh,
    /// One host's answer; `asked_at` is when the question left, for
    /// [`ProcessEntry::adoptable`].
    SessionsListed {
        host: String,
        asked_at: Instant,
        sessions: Vec<LiveSession>,
    },
    GitPolled {
        project: u64,
        /// When the status was read: see `ProjectState::git_read_at`.
        read_at: Instant,
        status: Option<tuxflow_core::remote::git::GitStatus>,
        diffstat: tuxflow_core::remote::git::DiffStat,
        /// This poll ran `git fetch` first — its arrival releases the
        /// project's `git_fetching` guard.
        fetched: bool,
    },
    /// Status-bar sync chip: fetch, ff-pull if behind, push if ahead.
    GitSync,
    GitSynced {
        project: u64,
        result: Result<(), String>,
    },
    /// The follow-up poll a finished sync launched has landed: repaint
    /// the counters and let the spinner yield to them. Distinct from
    /// [`Event::GitPolled`] so a poll already in flight at click time —
    /// the 20 s tick, a switch — can't end the settle early still
    /// carrying pre-sync numbers.
    GitSyncSettled {
        project: u64,
        read_at: Instant,
        status: Option<tuxflow_core::remote::git::GitStatus>,
        diffstat: tuxflow_core::remote::git::DiffStat,
    },
    /// Status-bar changes chip → the Git Changes view.
    OpenGitChanges,
    GitMsg(git_view::Msg),
    /// Status-bar Clear: empty the selected terminal's grid, child intact.
    ClearTerminal,
    NoticeDismiss,
    /// A toast's time is up; ignored unless it is still the one showing.
    ToastExpire(u64),
    ToastDismiss,
    /// A toast's button: open the delivered file, or the folder it is in.
    ToastOpen(std::path::PathBuf),
    /// An agent's `send_file` settled (the agent has its answer already).
    FileReceived {
        project: String,
        result: Result<std::path::PathBuf, String>,
    },
    /// A release check answered (a newer version, or nothing). Carries
    /// whether this binary can be upgraded in place.
    UpdateChecked(Option<(UpdateInfo, bool)>),
    /// `update::RECHECK_INTERVAL` after the last answer: ask again, so a
    /// window open for days still learns about a release.
    UpdateRecheck,
    /// The 30 s readlink of /proc/self/exe (release builds only).
    BinaryReplacedTick,
    /// The status-bar chip was clicked.
    OpenUpdateCard,
    UpdateCardDismiss,
    UpdateViewRelease,
    UpdateInstall,
    UpdateInstalled(Result<(), String>),
    UpdateRestart,
    /// The relauncher is armed; close the window through the normal path.
    UpdateQuit(Option<iced::window::Id>),
    PortsPollTick(u64),
    PortsPolled {
        project: u64,
        session_ports: HashMap<String, Vec<u16>>,
    },
    /// The tmux clipboard bridge answered: the newest paste buffer on the
    /// project's host, fetched after a selection gesture or an explicit
    /// copy. The staleness gates run when this lands, not at fetch time.
    TmuxClipFetched {
        project: u64,
        route: remote::ClipRoute,
        buf: Option<remote::TmuxBuffer>,
    },
    /// Startup prime for the bridge's hash gate — whatever buffer a
    /// previous session left on the host must not be publishable as a
    /// fresh selection by the first gesture.
    TmuxClipPrimed {
        host: String,
        hash: Option<u64>,
    },
    /// The auto-open timer fired: probe the run's ports before opening.
    AutoOpenDue {
        term: u64,
        generation: u64,
        epoch: u64,
    },
    /// The host answered for a remote run: what its process tree listens
    /// on, and whether a Vite in it has yet to bind. None when there is no
    /// tree to walk (no tmux on the host) or ssh failed.
    AutoOpenHostProbed {
        term: u64,
        generation: u64,
        epoch: u64,
        listeners: Option<remote::ports::RunListeners>,
    },
    /// The readiness probe answered — `ready` when every port accepted.
    AutoOpenProbed {
        term: u64,
        generation: u64,
        epoch: u64,
        ready: bool,
    },
    /// An edit in the composer. A paste of NOTHING is the image route: an
    /// image-only clipboard reads as "" on X11 (fork patch 15), and that
    /// becomes an attachment chip instead of an empty edit.
    ComposerAction(text_editor::Action),
    /// Ctrl+V in the composer: read the clipboard ourselves. The editor's
    /// own Paste publishes nothing when the read yields no text, so an
    /// image-only clipboard would be a dead chord.
    ComposerPaste,
    /// The clipboard's text, if it had any: paste it; otherwise the image
    /// route (an image-only clipboard reads as "" or None, patch 15).
    ComposerClipboard(Option<String>),
    ComposerSend,
    /// The paste worker materialized an image on the agent's machine.
    ComposerAttach {
        project: u64,
        term: u64,
        result: Result<Attachment, String>,
    },
    ComposerRemoveAttachment(usize),
    /// One step of a composed send: deliver the next attachment, or the
    /// text once they are all in. `after` = at least one attachment went
    /// before the text.
    ComposerDeliver {
        project: u64,
        term: u64,
        run: u64,
        remaining: std::collections::VecDeque<Attachment>,
        text: String,
        after: bool,
    },
    /// A remote attachment was staged as the host's clipboard shim.
    ComposerStaged {
        project: u64,
        term: u64,
        run: u64,
        remaining: std::collections::VecDeque<Attachment>,
        text: String,
        result: Result<(), String>,
    },
    /// The Enter that submits a composed message, a beat after the text.
    ComposerEnter {
        project: u64,
        term: u64,
        run: u64,
    },
    /// A second `tuxflow [keys…]` launch handed over its projects (empty
    /// = a bare launch: raise the window).
    InstanceOpen(Vec<String>),
    /// A desktop notification about this terminal's process was clicked.
    NotificationClicked(u64),
    SearchQueryChanged(String),
    SearchStep(SearchDirection),
    /// Enter in the search field: next match, or previous with Shift held.
    SearchSubmit,
    SearchClose,
    PaletteInput(String),
    PaletteSubmit,
    /// A palette row picked by click.
    PaletteActivate(PaletteEntry),
    /// The palette dismissed without a pick: a press on its backdrop, or
    /// the Esc its own input consumed.
    PaletteClose,
    /// Ignored-status keys — the widget consumed everything it wanted
    /// (Ctrl+Shift+V with text on the clipboard never reaches here).
    Hotkey(iced::keyboard::Event),
    /// The image-paste worker finished: bytes to feed the terminal that
    /// initiated the paste (a typed path, or Ctrl+V for agents).
    ImagePasted {
        project: u64,
        term: u64,
        /// The run that asked for the paste — the terminal outlives its
        /// runs, so its id alone no longer says the paste is still wanted.
        run: u64,
        result: Result<Vec<u8>, String>,
    },
    /// The status bar's open-in-browser button: the (tunnel-mapped) URL.
    OpenBadge,
    /// The row context menu's "Open in Browser" — any process, not just
    /// the selected.
    OpenBadgeFor {
        project: u64,
        index: usize,
    },
    OpenAddProject,
    AddProjectMsg(add_project::Msg),
    /// Add a command (or agent) to a project — the form writes into
    /// whatever project is active, so it names the one it was raised on.
    OpenAddCommand {
        project: u64,
        agent: bool,
    },
    OpenEditProcess,
    /// GTK's "New SSH connection" — the form is raised on a project like
    /// the other creators, so it names one.
    OpenAddSsh(u64),
    AddSshMsg(add_ssh::Msg),
    AddCommandName(String),
    AddCommandCommand(String),
    /// Index into `agents::AGENT_PRESETS`.
    AgentPreset(usize),
    FormWorkingDir(String),
    FormWatch(String),
    FormToggleStartWith(bool),
    FormToggleAutoRestart(bool),
    FormToggleOpenBrowser(bool),
    DeleteProcess,
    AddCommandSubmit,
    AddCommandCancel,
    /// The project context menu's Edit Project — GTK's dialog as a
    /// full-pane view.
    OpenEditProject(u64),
    EditProjectMsg(edit_project::Msg),
    /// A remote project's live re-detection for its open Edit Project form.
    EditProjectDetected {
        project: u64,
        stamp: u64,
        full: Vec<ProcessConfig>,
    },
}

impl App {
    fn new() -> (Self, Task<Event>) {
        let settings = AppSettings::load();
        fonts::apply_ui_family(&settings.appearance.ui_font_family);
        // Must reach the mic module before any project registers its host,
        // or the first load would skip bridging (GTK's window does the same
        // before it builds anything).
        remote::mic::set_enabled(settings.tools.remote_microphone);
        // The scheme goes in BEFORE the accents: the same accent name is a
        // different hex per scheme, and set_accents reads the palette.
        // The desktop's preference as last heard: asking the portal here
        // would hold the window back for as long as the portal takes to
        // start (see scheme.rs). `scheme::watch` below brings the real
        // answer as an event.
        let mut state = LocalState::load();
        let opened_after = state.last_open();
        state.mark_open();
        let system_light = state.system_light;
        theme::set_scheme(effective_light(&settings.appearance.theme, system_light));
        theme::set_accents(
            &settings.appearance.local_accent_color,
            &settings.appearance.remote_accent_color,
        );
        theme::set_attention(&settings.appearance.attention_color);
        let mut saved = SavedProjects::load();
        // Insurance: keep a .bak of the last known-good (non-empty)
        // workspace before this process ever saves. One wipe was enough.
        if !saved.directories.is_empty()
            && let Some(dir) = dirs::config_dir()
        {
            let file = dir.join("tuxflow/projects.toml");
            let _ = std::fs::copy(&file, file.with_extension("toml.bak"));
        }
        saved.adopt_expanded(state.take_legacy_expanded());
        let mut app = App {
            projects: Vec::new(),
            active: 0,
            saved,
            app_keys: AppKeys::from_settings(&settings.keybindings),
            settings_ui: None,
            git_ui: None,
            schedule: Schedule::load(),
            schedule_ui: None,
            now_local: due::now_local(),
            schedule_counts: (0, 0),
            schedule_hints: HashMap::new(),
            schedule_reminded: due::now_local(),
            git_syncing: std::collections::HashSet::new(),
            hold_relays: HashMap::new(),
            clip_priming: std::collections::HashSet::new(),
            launch_order: 0,
            host_links: HashMap::new(),
            host_first: HashMap::new(),
            sync_spin: Sweep::default(),
            git_fetching: std::collections::HashMap::new(),
            git_ticks: 0,
            git_tick_stamp: 0,
            add_form_epoch: 0,
            notice: None,
            toast: None,
            toast_serial: 0,
            file_hover: false,
            update_badge: UpdateBadge::Hidden,
            update_card: None,
            usage: Vec::new(),
            usage_by_machine: BTreeMap::new(),
            usage_own_status_line: BTreeMap::new(),
            usage_asked: BTreeMap::new(),
            usage_pending: 0,
            usage_read_at: None,
            usage_open: false,
            update_can_install: false,
            composer: text_editor::Content::new(),
            composer_attachments: Vec::new(),
            composer_context: None,
            sidebar_visible: true,
            // Settled: a fresh launch shows the sidebar without a glide.
            sidebar_anim: Anim { t: 1.0, stamp: 0 },
            filter_open: std::env::var("TUXFLOW_UI").as_deref() == Ok("filter"),
            system_light,
            filter_query: String::new(),
            filter_input: iced::widget::Id::unique(),
            hovered_row: None,
            drag: None,
            drag_tick: 0,
            sidebar_scroll: iced::widget::Id::unique(),
            ctrl_held: false,
            shift_held: false,
            window_focused: false,
            hover_anim: Anim::default(),
            sweep: Sweep::default(),
            cursor: iced::Point::ORIGIN,
            context_menu: None,
            confirm: None,
            // Headless design/debug hook: force panels open for screenshots.
            search_open: std::env::var("TUXFLOW_UI").as_deref() == Ok("search"),
            search_query: String::new(),
            search_hit: None,
            search_input: iced::widget::Id::unique(),
            palette_open: std::env::var("TUXFLOW_UI").as_deref() == Ok("palette"),
            palette_query: String::new(),
            palette_index: 0,
            palette_input: iced::widget::Id::unique(),
            palette_scroll: iced::widget::Id::unique(),
            add_project: None,
            add_command: None,
            add_ssh: None,
            edit_project: None,
            window_size: Size {
                width: state.window.width.max(1) as f32,
                height: state.window.height.max(1) as f32,
            },
            geometry_gen: 0,
            next_project_id: 0,
            next_term_id: 0,
            settings,
            state,
            opened_after,
        };

        let mut tasks = Vec::new();

        // Hosts that kept their own data last time: shown from the copy
        // kept here until each answers (`sync_host_stores` asks). Before
        // anything joins the workspace, so a project added now on such a
        // host is added THERE.
        for (host, state) in host_store::load_cached() {
            app.saved.adopt_cached(&host, state.clone());
            app.schedule.adopt_host(&host, state);
        }

        // CLI args join the persisted workspace.
        let args: Vec<String> = std::env::args().skip(1).collect();
        for arg in &args {
            let key = normalize_key(arg);
            if !app.saved.directories.iter().any(|d| d == &key) {
                app.place_new_project(&key);
            }
        }

        let mut keys: Vec<String> = if app.saved.directories.is_empty() {
            // Nothing saved and no args: live in the cwd, unpersisted.
            vec![ProjectLocation::Local(std::env::current_dir().unwrap_or_default()).key()]
        } else {
            app.saved.directories.clone()
        };
        // GTK sidebar parity: recently used projects first (stable for
        // never-used ones, which keep their saved order).
        if app.settings.sidebar.recent_first {
            let mut indexed: Vec<(usize, String)> = keys.into_iter().enumerate().collect();
            let state = &app.state;
            indexed.sort_by_key(|(i, k)| (std::cmp::Reverse(state.get_last_used(k)), *i));
            keys = indexed.into_iter().map(|(_, k)| k).collect();
        }
        for key in keys {
            tasks.push(app.open_project(&key));
        }
        if std::env::var("TUXFLOW_UI").as_deref() == Ok("edit") {
            tasks.push(Task::done(Event::OpenEditProcess));
        }
        if std::env::var("TUXFLOW_UI").as_deref() == Ok("settings") {
            tasks.push(Task::done(Event::OpenSettings));
        }
        app.schedule_changed();
        match std::env::var("TUXFLOW_UI").as_deref() {
            Ok("schedule") => tasks.push(Task::done(Event::OpenSchedule(None))),
            // The agenda with its New task card up.
            Ok("task") => tasks.push(
                Task::done(Event::OpenSchedule(None))
                    .chain(Task::done(Event::ScheduleMsg(schedule_view::Msg::New))),
            ),
            _ => {}
        }
        if std::env::var("TUXFLOW_UI").as_deref() == Ok("ssh")
            && let Some(id) = app.projects.first().map(|p| p.id)
        {
            tasks.push(Task::done(Event::OpenAddSsh(id)));
        }
        // Placement correction after the WM settles (see RestoreSettle).
        if app.state.window.x.is_some() && !app.state.window.maximized {
            tasks.push(Task::perform(
                tokio::time::sleep(Duration::from_millis(300)),
                |_| Event::RestoreSettle,
            ));
        }
        // Maximized restore needs a second ask AFTER the WM maps the
        // window: winit's pre-map request is lost on X11 (verified under
        // metacity — the window came up floating at the saved size).
        if app.state.window.maximized {
            tasks.push(Task::perform(
                tokio::time::sleep(Duration::from_millis(250)),
                |_| Event::RestoreMaximize,
            ));
        }
        tasks.push(Task::done(Event::GitTick));
        tasks.push(Task::perform(tokio::time::sleep(GIT_SWEEP_START), |_| {
            Event::GitSweep(None)
        }));
        tasks.push(Task::perform(
            tokio::time::sleep(MCP_HEALTH_INTERVAL),
            |_| Event::McpHealthTick,
        ));
        tasks.push(Task::perform(
            tokio::time::sleep(SESSIONS_POLL_INTERVAL),
            |_| Event::SessionsTick,
        ));
        tasks.push(Task::perform(tokio::time::sleep(SCHEDULE_TICK), |_| {
            Event::ScheduleTick
        }));
        tasks.push(Task::perform(tokio::time::sleep(USAGE_FIRST_READ), |_| {
            Event::UsageTick
        }));
        // Check for updates in the background: now, then again every
        // `update::RECHECK_INTERVAL` (each answer schedules the next).
        if std::env::var("TUXFLOW_UI").as_deref() == Ok("drop") {
            // Screenshot hook: a file drag that never ends (no XDND source
            // exists headless).
            tasks.push(Task::done(Event::FileHover(true)));
        }
        if std::env::var("TUXFLOW_UI").as_deref() == Ok("update") {
            // Screenshot hook: a fake release, so the chip and the card can
            // be exercised without a newer release existing.
            tasks.push(Task::done(Event::UpdateChecked(Some((
                UpdateInfo {
                    latest_version: "9.9.9".into(),
                    release_url: "https://github.com/markovic-nikola/tuxflow/releases".into(),
                    notes: "## What's Changed\n* A fake release for the update card.\n* Nothing here is real.".into(),
                    deb_url: None,
                },
                false,
            )))));
        } else {
            tasks.push(update_check_task());
        }
        // Watch for the binary being replaced underneath us (GTK's 30 s
        // poll): a release installed by the system's software manager
        // while this window is open would otherwise be invisible. Debug
        // builds are exempt — `cargo run` replaces its own binary on every
        // rebuild, which would leave the chip permanently lit.
        if !cfg!(debug_assertions) {
            tasks.push(Task::perform(
                tokio::time::sleep(Duration::from_secs(30)),
                |_| Event::BinaryReplacedTick,
            ));
        }
        tasks.push(Task::done(Event::ActivityTick));

        // Desktop scheme changes (a night-mode switch) arrive as events;
        // the thread outlives the stream and is dropped with the process.
        let (scheme_tx, scheme_rx) = tokio::sync::mpsc::unbounded_channel();
        scheme::watch(move |light| {
            let _ = scheme_tx.send(light);
        });
        tasks.push(Task::run(
            iced::futures::stream::unfold(scheme_rx, |mut rx| async move {
                rx.recv().await.map(|light| (light, rx))
            }),
            Event::SystemScheme,
        ));
        // Later launches (`tuxflow /path` from another shell) arrive here.
        tasks.push(Task::run(instance_stream(), Event::InstanceOpen));
        tasks.push(Task::run(notify::clicks(), Event::NotificationClicked));
        (app, Task::batch(tasks))
    }

    fn open_project(&mut self, key: &str) -> Task<Event> {
        let location = ProjectLocation::parse(key);
        let id = self.next_project_id;
        self.next_project_id += 1;

        let mut project = ProjectState {
            id,
            name: self
                .saved
                .get_name(key)
                .cloned()
                .unwrap_or_else(|| location.base_name()),
            expanded: self.saved.is_expanded(key).unwrap_or(true),
            phase: Phase::Loading,
            entries: Vec::new(),
            selected: 0,
            ports: PortDetector::new(),
            tunnels: location.host().map(TunnelManager::new),
            port_map: HashMap::new(),
            poll_interval: POLL_FAST,
            poll_chain_started: false,
            terminals_created: 0,
            git: None,
            diffstat: tuxflow_core::remote::git::DiffStat::default(),
            git_read_at: None,
            icon: None,
            detected_configs: Vec::new(),
            detected_full: Vec::new(),
            sweeping: false,
            was_running: false,
            clip_seen: 0,
            mcp: None,
            launch_fingerprint: 0,
            location,
        };

        match project.location.clone() {
            ProjectLocation::Local(dir) => {
                let (name, mut load, authored) = processes::load_local_configs(&dir);
                if self.saved.get_name(key).is_none() {
                    project.name = name;
                }
                // Local detection is a handful of stats on a directory we are
                // already reading configs from — cheap enough to stay inline,
                // unlike the remote half, which rides the probe worker.
                project.icon = usable_icon(icon_detector::resolve_icon(&mut self.saved, key, &dir));
                project.detected_configs = load.clone();
                if !authored {
                    self.saved.withhold_new_detections(key, &mut load);
                }
                let merged = processes::merge_saved(load, &self.saved, key);
                project.entries = processes::entries_from(merged);
                project.phase = Phase::Ready;
                self.projects.push(project);
                let pidx = self.projects.len() - 1;
                self.boot_processes(pidx, &[])
            }
            ProjectLocation::Ssh { .. } => {
                self.projects.push(project);
                let pidx = self.projects.len() - 1;
                // The clipboard bridge primes alongside the probe: hash the
                // buffer a previous session left on the host, so the first
                // gesture can't publish it as a fresh selection.
                Task::batch([self.prime_clip_bridge(pidx), self.probe_task(pidx)])
            }
        }
    }

    /// Prime [`ProjectState::clip_seen`] at open — GTK does the same at
    /// project load, for the same reason: `fetch_tmux_buffer` always
    /// answers with the newest buffer on the host, however old, and only
    /// this hash keeps a leftover one from riding the first gesture.
    ///
    /// The buffer belongs to the HOST's tmux server, so projects opening
    /// together share one fetch (`clip_priming`): a workspace of 49 on one
    /// host used to ask 49 times, each holding an ssh permit the probes
    /// were queueing for.
    fn prime_clip_bridge(&mut self, pidx: usize) -> Task<Event> {
        let Some(host) = self.projects[pidx].location.host().map(String::from) else {
            return Task::none();
        };
        if !self.clip_priming.insert(host.clone()) {
            return Task::none();
        }
        let asked = host.clone();
        Task::perform(
            tokio::task::spawn_blocking(move || {
                let _permit = remote::ssh_permit();
                remote::fetch_tmux_buffer(&asked).map(|b| remote::fnv64(&b.text))
            }),
            move |hash| Event::TmuxClipPrimed {
                host: host.clone(),
                hash: hash.ok().flatten(),
            },
        )
    }

    /// The remote half of copy-on-select: ask the project's host for the
    /// newest tmux paste buffer. What may be done with the answer is decided
    /// when [`Event::TmuxClipFetched`] lands — the gates live there (and in
    /// core), not here.
    fn fetch_tmux_clip(&self, pidx: usize, route: remote::ClipRoute) -> Task<Event> {
        let Some(host) = self.projects[pidx].location.host().map(String::from) else {
            return Task::none();
        };
        let id = self.projects[pidx].id;
        Task::perform(
            async move {
                if route == remote::ClipRoute::Selection {
                    // Give tmux a beat to store the buffer — the gesture's
                    // release beats `copy-selection` by milliseconds. GTK
                    // waits the same 150 ms.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                tokio::task::spawn_blocking(move || {
                    let _permit = remote::ssh_permit();
                    remote::fetch_tmux_buffer(&host)
                })
                .await
                .ok()
                .flatten()
            },
            move |buf| Event::TmuxClipFetched {
                project: id,
                route,
                buf,
            },
        )
    }

    /// Ctrl+Shift+C fell through the widget (the fork's Copy never
    /// captures): GTK's Copy arbitration, ported. The widget answered
    /// already if it had a selection — with nothing selected in the widget
    /// on a remote pane, the selection the user is LOOKING at is tmux's,
    /// and the explicit route takes the newest buffer at any age. That is
    /// also the only way a copy-mode `y` or an agent's OSC 52 copy is ever
    /// collected on demand.
    fn explicit_remote_copy(&self) -> Task<Event> {
        let Some(project) = self.active_project() else {
            return Task::none();
        };
        if project.location.host().is_none() {
            return Task::none();
        }
        let widget_has_selection = project
            .entries
            .get(project.selected)
            .and_then(|e| e.terminal.as_ref())
            .is_some_and(|t| !t.backend().selectable_content().is_empty());
        if widget_has_selection {
            return Task::none();
        }
        self.fetch_tmux_clip(self.active, remote::ClipRoute::ExplicitCopy)
    }

    fn project_index(&self, id: u64) -> Option<usize> {
        self.projects.iter().position(|p| p.id == id)
    }

    fn active_project(&self) -> Option<&ProjectState> {
        self.projects.get(self.active)
    }

    /// Is the selected process a live remote AGENT terminal? Decides
    /// whether a plain Ctrl+V that fell through the widget belongs to
    /// the paste bridge (see the Paste rebind in start()).
    fn remote_agent_selected(&self) -> bool {
        self.active_project().is_some_and(|p| {
            p.location.host().is_some()
                && p.entries
                    .get(p.selected)
                    .is_some_and(|e| e.is_running() && e.config.category == ProcessCategory::Agent)
        })
    }

    /// A full-pane view (settings, git, the add/edit forms) is covering
    /// the terminal pane.
    fn full_pane_open(&self) -> bool {
        self.settings_ui.is_some()
            || self.git_ui.is_some()
            || self.schedule_ui.is_some()
            || self.add_command.is_some()
            || self.add_ssh.is_some()
            || self.add_project.is_some()
            || self.edit_project.is_some()
    }

    /// Is this process's terminal the one on screen? GTK reads the
    /// terminal stack's visible child; here it is the active project's
    /// selection, unless a full-pane view stands in front of it — GTK's
    /// equivalents are separate windows, which leave the main window
    /// inactive, so those count as "not looking" there too.
    fn terminal_visible(&self, pidx: usize, index: usize) -> bool {
        self.active == pidx && self.projects[pidx].selected == index && !self.full_pane_open()
    }

    /// GTK's notification focus gate (`auto_restart::should_notify`):
    /// with Suppress When Focused on, skip what the user is looking at.
    fn should_notify(&self, pidx: usize, index: usize) -> bool {
        notification_allowed(
            self.settings.notifications.suppress_when_focused,
            self.window_focused,
            self.terminal_visible(pidx, index),
        )
    }

    /// "Waiting for input" for an agent, behind every gate GTK's bell
    /// handler applies: agents only, the Agent Idle flag, the focus gate.
    /// Fired by the terminal bell and by the silence fallback.
    fn notify_agent_idle(&self, pidx: usize, index: usize, detail: &str) {
        let project = &self.projects[pidx];
        let entry = &project.entries[index];
        if entry.config.category != ProcessCategory::Agent || !entry.is_running() {
            return;
        }
        if !self.settings.notifications.on_agent_idle {
            log::debug!("agent idle: {} — Agent Idle is off", entry.config.name);
            return;
        }
        if !self.should_notify(pidx, index) {
            log::debug!("agent idle: {} — suppressed, focused", entry.config.name);
            return;
        }
        log::debug!("agent idle: {} — notifying", entry.config.name);
        notify::agent_idle(
            &self.settings.notifications,
            &project.name,
            &entry.config.name,
            project.icon.as_deref(),
            agents::AgentKind::from_command(&entry.config.command),
            entry.term_id,
            detail,
        );
    }

    /// Is the user looking at this process's terminal right now? A focused
    /// window showing it — what the attention dot waits for.
    fn seen(&self, pidx: usize, index: usize) -> bool {
        self.window_focused && self.terminal_visible(pidx, index)
    }

    /// An agent finished its turn: mark it for the user unless they are
    /// watching it already. Independent of the notification settings —
    /// the dot is how a turn that ended in another project is found, with
    /// banners on or off.
    fn mark_waiting(&mut self, pidx: usize, index: usize, why: Attention) {
        let entry = &self.projects[pidx].entries[index];
        if entry.config.category == ProcessCategory::Agent
            && entry.is_running()
            && !self.seen(pidx, index)
        {
            self.projects[pidx].entries[index].attention = Some(why);
        }
    }

    /// The marker as drawn: set, and not on the terminal the user is
    /// looking at — `clear_seen_attention` drops it at the next event, this
    /// keeps the frame in between from showing it.
    fn shows_attention(&self, pidx: usize, index: usize) -> Option<Attention> {
        self.projects[pidx].entries[index]
            .attention
            .filter(|_| !self.seen(pidx, index))
    }

    /// The card's marker: the most urgent of its agents'.
    fn project_attention(&self, pidx: usize) -> Option<Attention> {
        (0..self.projects[pidx].entries.len())
            .filter_map(|index| self.shows_attention(pidx, index))
            .max()
    }

    /// The bell and the silence guess, for an agent whose hooks are not
    /// speaking for it.
    fn agent_went_quiet(&mut self, pidx: usize, index: usize) {
        if self.projects[pidx].entries[index].hooked {
            return;
        }
        self.mark_waiting(pidx, index, Attention::Finished);
        self.notify_agent_idle(pidx, index, "waiting for input");
    }

    /// A Claude Code hook's report (`mcp::agent_hooks`). Any report marks
    /// the run as hooked, so its bell stops counting.
    fn agent_event(&mut self, project: u64, report: tuxflow_core::mcp::agent_hooks::Report) {
        use tuxflow_core::mcp::agent_hooks::{AgentEvent, Report};
        let Report {
            process,
            event,
            session_file,
        } = report;
        let Some((pidx, index)) = self.entry_by_name(project, &process) else {
            return;
        };
        let background = processes::Background { session_file };
        self.projects[pidx].entries[index].hooked = true;
        match event {
            Some(AgentEvent::Finished { running }) => {
                let entry = &mut self.projects[pidx].entries[index];
                entry.failure = None;
                entry.auto_continues = 0;
                entry.background = running.is_some().then_some(background);
                self.mark_waiting(pidx, index, Attention::Finished);
                let detail = match running {
                    Some(running) => format!("finished, {running}"),
                    None => String::from("finished"),
                };
                self.notify_agent_idle(pidx, index, &detail);
            }
            // It goes on by itself, so no badge and no banner.
            Some(AgentEvent::Paused) => {
                let entry = &mut self.projects[pidx].entries[index];
                entry.failure = None;
                entry.auto_continues = 0;
                entry.background = Some(background);
            }
            Some(AgentEvent::NeedsInput { reason }) => {
                let entry = &mut self.projects[pidx].entries[index];
                entry.failure = None;
                entry.auto_continues = 0;
                entry.background = None;
                self.mark_waiting(pidx, index, Attention::NeedsYou);
                let detail = reason.unwrap_or_else(|| String::from("needs you"));
                self.notify_agent_idle(pidx, index, &detail);
            }
            // Stopped short: it goes nowhere until the user says so, which
            // is "needs you" — the "!" badge, not the finished dot.
            Some(AgentEvent::Failed { reason, retryable }) => {
                self.mark_waiting(pidx, index, Attention::NeedsYou);
                self.notify_agent_idle(pidx, index, &format!("stopped — {reason}"));
                let entry = &mut self.projects[pidx].entries[index];
                let auto_continue = retryable
                    && self.settings.tools.agent_auto_continue
                    && entry.auto_continues < processes::AUTO_CONTINUE_MAX;
                entry.background = None;
                entry.failure = Some(processes::Failure {
                    reason,
                    continue_at: auto_continue
                        .then(|| Instant::now() + processes::AUTO_CONTINUE_DELAY),
                    held_by_user: false,
                });
            }
            Some(AgentEvent::Resumed) => {
                let entry = &mut self.projects[pidx].entries[index];
                entry.attention = None;
                entry.failure = None;
                entry.background = None;
            }
            None => {}
        }
    }

    /// Ask each machine whether the agents shown waiting on background work
    /// still have any: a task stopped from Claude's `/tasks` fires no hook.
    fn check_background_work(&self) -> Task<Event> {
        let mut asked: std::collections::BTreeMap<Option<String>, Vec<String>> = Default::default();
        for project in &self.projects {
            for entry in &project.entries {
                let file = entry
                    .background
                    .as_ref()
                    .and_then(|b| b.session_file.clone());
                if let Some(file) = file {
                    let host = project.location.host().map(String::from);
                    asked.entry(host).or_default().push(file);
                }
            }
        }
        Task::batch(asked.into_iter().map(|(host, files)| {
            Task::perform(
                tokio::task::spawn_blocking(move || {
                    tuxflow_core::mcp::agent_hooks::idle_sessions(host.as_deref(), &files)
                }),
                |over| Event::BackgroundOver(over.unwrap_or_default()),
            )
        }))
    }

    /// The selected terminal of the active project, on screen in a focused
    /// window, has been seen.
    fn clear_seen_attention(&mut self) {
        let pidx = self.active;
        let Some(index) = self.projects.get(pidx).map(|p| p.selected) else {
            return;
        };
        if index < self.projects[pidx].entries.len() && self.seen(pidx, index) {
            self.projects[pidx].entries[index].attention = None;
        }
    }

    /// The idle-silence fallback (GTK's `check_agent_silence`, on the same
    /// 2 s ticker as the working dot): an agent that stopped printing
    /// `agent_idle_silence_seconds` ago is treated as waiting, once per
    /// silence. Off unless both Agent Idle and the fallback are on.
    fn check_agent_silence(&mut self) {
        let ns = &self.settings.notifications;
        if !ns.on_agent_idle || !ns.on_agent_idle_silence_fallback {
            return;
        }
        let threshold = Duration::from_secs(ns.agent_idle_silence_seconds as u64);
        let mut due = Vec::new();
        for (pidx, project) in self.projects.iter_mut().enumerate() {
            for (index, entry) in project.entries.iter_mut().enumerate() {
                if entry.take_silence_due(threshold) {
                    due.push((pidx, index));
                }
            }
        }
        for (pidx, index) in due {
            self.agent_went_quiet(pidx, index);
        }
    }

    /// Kick the blocking ssh probe onto a worker; the project shows Loading.
    fn probe_task(&mut self, pidx: usize) -> Task<Event> {
        let project = &mut self.projects[pidx];
        project.phase = Phase::Loading;
        let id = project.id;
        let (Some(host), dir) = (
            project.location.host().map(String::from),
            project.location.dir_str(),
        ) else {
            return Task::none();
        };
        // Decided here, where the saved entry lives: a project whose icon
        // copy is already on disk costs no second round trip; one synced in
        // from another machine fetches exactly the file that machine picked.
        let key = self.projects[pidx].key();
        let saved_icon = self.saved.get_icon(&key).cloned();
        Task::perform(
            tokio::task::spawn_blocking(move || {
                // Full detection, filtered here: the load list stays the
                // conservative subset, but the whole list is what the
                // add flow offered, so a process deselected THERE has a
                // source to resolve from in Edit Project's Hidden group.
                // Probing conservatively lost exactly those rows.
                remote::probe::probe_remote(&host, &dir, false)
                    .map(|p| {
                        let name = p.config.as_ref().map(|c| c.project.name.clone());
                        let mut conservative = p.stacks.clone();
                        detector::apply_conservative_filter(&mut conservative);
                        let detected_full = flatten_stacks(p.stacks);
                        let authored = p.config.is_some();
                        let configs = match p.config {
                            Some(c) => c.process,
                            None => flatten_stacks(conservative),
                        };
                        // None saved here, but the host's file names one:
                        // this desktop has not taken that file yet, and a
                        // detection must not replace the host's pick.
                        let saved_icon = saved_icon.or_else(|| {
                            let project = p.host_state.as_ref()?.projects.get(&dir)?;
                            Some(remote::icon::host_ref(&host, project.icon.as_ref()?))
                        });
                        let icon_plan = remote::icon::plan(saved_icon.as_deref(), &key);
                        // Own ssh permit inside: the probe released its own
                        // on return and the fetch opens channels of its own.
                        let icon = (icon_plan != remote::icon::IconPlan::Ready)
                            .then(|| {
                                let _permit = remote::ssh_permit();
                                remote::icon::run(&icon_plan, &host, &dir)
                            })
                            .flatten();
                        ProbeOk {
                            name,
                            configs,
                            authored,
                            detected_full,
                            live_sessions: p.live_sessions,
                            icon,
                            host_state: p.host_state,
                        }
                    })
                    .map_err(|e| {
                        let retryable = matches!(e, ProbeError::Unreachable(_));
                        (e.to_string(), retryable)
                    })
            }),
            move |joined| Event::Probed {
                project: id,
                result: joined.unwrap_or_else(|e| Err((format!("probe worker died: {e}"), false))),
            },
        )
    }

    /// A Space auto-repeat in a remote agent terminal (fork patch 22): keep
    /// the running relay alive, start one if there is none, and fall back
    /// to forwarding the repeat as a byte — the behaviour before the relay
    /// — when the host has no tmux session to inject into or the relay is
    /// gone (a link stalled past `STALE_MS`, a host without tmux, the
    /// session ended). The fallback is what keeps the flag safe to set.
    fn hold_repeat(&mut self, pidx: usize, index: usize, term_id: u64) {
        if let Some(relay) = self.hold_relays.get_mut(&term_id) {
            if relay.keepalive() {
                return;
            }
            log::info!("hold relay for terminal {term_id} is gone; forwarding");
            self.hold_relays.remove(&term_id);
            self.forward_space(pidx, index);
            return;
        }
        let project = &self.projects[pidx];
        let entry = &project.entries[index];
        let target = match (project.location.host(), entry.remote_session.as_deref()) {
            (Some(host), Some(session)) if entry.is_running() => {
                Some((host.to_string(), session.to_string()))
            }
            _ => None,
        };
        let Some((host, session)) = target else {
            self.forward_space(pidx, index);
            return;
        };
        match remote::hold::HoldRelay::spawn(&host, &session) {
            Ok(relay) => {
                log::info!("hold relay started: {session} on {host}");
                self.hold_relays.insert(term_id, relay);
            }
            Err(e) => {
                log::warn!("hold relay for {session} on {host} failed to start: {e}");
                self.forward_space(pidx, index);
            }
        }
    }

    /// The pre-relay behaviour for one repeat: write the space.
    fn forward_space(&mut self, pidx: usize, index: usize) {
        if let Some(term) = self.projects[pidx].entries[index].terminal.as_mut() {
            term.handle(iced_term::Command::ProxyToBackend(BackendCommand::Write(
                b" ".to_vec(),
            )));
        }
    }

    /// End a relay whose terminal is stopping, exiting or closing.
    fn drop_hold_relay(&mut self, term_id: Option<u64>) {
        if let Some(relay) = term_id.and_then(|id| self.hold_relays.remove(&id)) {
            relay.stop();
        }
    }

    /// GTK parity (window.rs, the probe's reattach): note the host with the
    /// mic module and, while bridging is on, wait (bounded) for its bridge
    /// BEFORE the processes appear. Claude Code probes for a microphone
    /// once and caches the answer for the life of the agent process, so an
    /// agent whose pane shows up before the bridge is up can never see it —
    /// and the user has no way to tell that from a broken bridge. Boots
    /// either way; a failure lands as a notification, because every
    /// downstream symptom points nowhere near the cause.
    fn boot_after_mic_bridge(
        &mut self,
        pidx: usize,
        live_sessions: Vec<LiveSession>,
    ) -> Task<Event> {
        let Some(host) = self.projects[pidx].location.host().map(String::from) else {
            return self.boot_processes(pidx, &live_sessions);
        };
        // Registered unconditionally — `mic` decides whether to bridge from
        // the setting, so toggling it later reaches projects already open.
        remote::mic::register_host(&host);
        if !remote::mic::is_enabled() {
            return self.boot_processes(pidx, &live_sessions);
        }
        let id = self.projects[pidx].id;
        Task::perform(
            // Parks on the mic worker's reply (20 s cap inside) — exactly
            // what the blocking pool is for.
            tokio::task::spawn_blocking(move || remote::mic::wait_ready(&host)),
            move |joined| Event::MicBridgeReady {
                project: id,
                live_sessions: live_sessions.clone(),
                result: joined.unwrap_or_else(|e| Err(format!("mic bridge worker died: {e}"))),
            },
        )
    }

    /// Start what should be up after load: sessions still alive on the host
    /// (reattach — never show "stopped" for a running detached process) and
    /// start_with_project ones (those count as user-initiated).
    fn boot_processes(&mut self, pidx: usize, live_sessions: &[LiveSession]) -> Task<Event> {
        let key = self.projects[pidx].key();
        // Before the first spawn: the socket path goes into each process's
        // environment, and the server should be answering by the time an
        // agent's first tool call arrives.
        let mut tasks = vec![self.start_mcp(pidx)];
        for i in 0..self.projects[pidx].entries.len() {
            let name = self.projects[pidx].entries[i].config.name.clone();
            let session = remote::remote_session_name(&key, &name);
            if let Some(live) = live_sessions.iter().find(|s| s.name == session) {
                tasks.push(self.start(pidx, i));
                // One that was running when the app was last open leaves
                // the card as the user left it.
                if self.opened_after.is_some_and(|t| live.started > t) {
                    self.show_started_elsewhere(pidx);
                }
            } else if self.projects[pidx].entries[i].config.start_with_project {
                tasks.push(self.start_fresh(pidx, i));
            }
        }
        // Remote: begin the self-perpetuating ports-poll chain, once.
        if self.projects[pidx].tunnels.is_some() && !self.projects[pidx].poll_chain_started {
            self.projects[pidx].poll_chain_started = true;
            tasks.push(self.schedule_poll(pidx));
        }
        Task::batch(tasks)
    }

    fn schedule_poll(&self, pidx: usize) -> Task<Event> {
        let id = self.projects[pidx].id;
        Task::perform(
            tokio::time::sleep(self.projects[pidx].poll_interval),
            move |_| Event::PortsPollTick(id),
        )
    }

    /// Spawn (or respawn/reattach) a process's run.
    ///
    /// An entry keeps ONE terminal for its whole life: a second run of the
    /// same process spawns into the grid the first one printed into, under
    /// a separator, so its output is still there to read (the GTK app gets
    /// this by reusing a single VTE widget per process). Only the first run
    /// builds a terminal, and only that path takes a fresh terminal id —
    /// subscription identity must change per TERMINAL or iced keeps the
    /// dead stream, but a respawn keeps the live stream it already has.
    fn start(&mut self, pidx: usize, index: usize) -> Task<Event> {
        let fresh_id = self.next_term_id;

        let reservations = self.app_keys.reservations();
        // The hardcoded remote-agent Ctrl+V below yields to a configured
        // chord on the same keys, as GTK's configurable map runs first.
        let ctrl_v_is_free = self
            .app_keys
            .action_for(
                &iced::keyboard::Key::Character("v".into()),
                iced::keyboard::Modifiers::CTRL,
            )
            .is_none();
        let font = self.term_font();
        let scrollback = self.settings.appearance.scrollback_lines as usize;
        let palette = theme::terminal_palette(&self.settings.appearance.terminal_theme);
        let mcp_socket = self.mcp_socket_for(pidx);
        let usage_line = self.usage_line_for(pidx);
        let project = &mut self.projects[pidx];
        let settings = processes::spawn_settings(
            &project.location,
            &mut project.entries[index],
            font,
            scrollback,
            palette,
            mcp_socket.as_deref(),
            usage_line,
        );
        let remote = project.location.host().is_some();
        let remote_agent =
            remote && project.entries[index].config.category == ProcessCategory::Agent;
        // Beyond GTK: re-ensure the mic bridge on every remote run. The
        // forward is its own ssh connection, so the outage that has this
        // process reconnecting killed the bridge too — and nothing else
        // would bring it back before the next launch. Non-blocking, and
        // one try_wait on the mic worker while the bridge is up.
        if let Some(host) = project.location.host() {
            remote::mic::register_host(host);
            remote::mux_guard::watch(host);
        }
        let entry = &mut project.entries[index];
        let separator_label = run_label(&entry.status);
        // (widget id to focus, terminal id, whether `fresh_id` was taken)
        let spawned: std::io::Result<(iced::widget::Id, u64, bool)> =
            if let Some(term) = entry.terminal.as_mut() {
                let id = entry.term_id.unwrap_or(fresh_id);
                let cols = term.backend().renderable_content().terminal_size.columns();
                let banner = banner::run_separator(cols, separator_label);
                term.respawn(settings.backend, banner.as_bytes())
                    .map(|()| (term.widget_id().clone(), id, false))
            } else {
                iced_term::Terminal::new(fresh_id, settings).map(|mut term| {
                    // Reserve the app's chords before the first keystroke —
                    // the stock bindings would type them into the shell.
                    term.handle(iced_term::Command::AddBindings(reservations));
                    if remote_agent && ctrl_v_is_free {
                        // GTK parity (window.rs, "plain Ctrl+V in a remote
                        // agent terminal"): the agent's raw ^V reads the
                        // HOST's clipboard, which is not where the user's
                        // clipboard lives — paste text from here instead.
                        // An image-only clipboard leaves the widget nothing
                        // to paste, so the chord falls through uncaptured to
                        // the Hotkey handler's paste_image bridge.
                        term.handle(iced_term::Command::AddBindings(vec![(
                            iced_term::bindings::Binding {
                                target: iced_term::bindings::InputKind::Char("v".into()),
                                modifiers: iced::keyboard::Modifiers::CTRL,
                                terminal_mode_include: iced_term::TermMode::empty(),
                                terminal_mode_exclude: iced_term::TermMode::empty(),
                            },
                            iced_term::bindings::BindingAction::Paste,
                        )]));
                    }
                    if remote_agent {
                        // Hold-to-talk over a jittery link: Space repeats
                        // and the release surface as actions and the hold is
                        // relayed on the host (fork patch 22, `hold_repeat`).
                        term.handle(iced_term::Command::SetHoldRelay(true));
                    }
                    if remote {
                        // A file copied in a file manager also offers its
                        // LOCAL path as text, which names nothing on the
                        // host: the widget lets such a paste through to
                        // paste_image, which uploads the file as a drop
                        // would (fork patch 37).
                        term.handle(iced_term::Command::SetPasteYield(Some(
                            iced_term::PasteYield(std::sync::Arc::new(clipboard_has_files)),
                        )));
                    }
                    let widget = term.widget_id().clone();
                    entry.terminal = Some(term);
                    (widget, fresh_id, true)
                })
            };

        match spawned {
            Ok((widget, id, took_fresh_id)) => {
                entry.term_id = Some(id);
                entry.run_id += 1;
                entry.status = Status::Running;
                entry.dispose = false;
                entry.last_exit = None;
                entry.stopping = false;
                entry.auto_open_armed = false;
                entry.auto_open_since = None;
                entry.started_at = Some(Instant::now());
                // Silence is measured from the spawn until the first
                // repaint (GTK stamps `last_activity` at handler build).
                entry.last_activity = Some(Instant::now());
                entry.idle_notified = false;
                // Until this run's hooks speak, its bell is the signal.
                entry.hooked = false;
                entry.failure = None;
                entry.background = None;
                entry.auto_continues = 0;
                let name = entry.config.name.clone();
                project.ports.clear(&name);
                project.selected = index;
                self.active = pidx;
                if took_fresh_id {
                    self.next_term_id += 1;
                }
                TerminalView::focus(widget)
            }
            Err(err) => {
                log::error!("failed to spawn {}: {err}", entry.config.name);
                entry.status = Status::Crashed(None);
                Task::none()
            }
        }
    }

    /// Bring a project the user just started into view in the sidebar, with
    /// the running ones, all if they fit (see [`Event::RevealProject`]).
    /// Only for starts the user asked for:
    /// a crash restart, a file-watch restart or a phone-started session
    /// must not move the list under someone reading it. Started from the
    /// sidebar's search results, its card also stays open when they close.
    fn reveal_started(&mut self, pidx: usize) -> Task<Event> {
        self.keep_filtered_open(pidx);
        Task::done(Event::RevealProject(self.projects[pidx].id))
    }

    /// Manual start: forgives past failures, cancels pending timers, arms
    /// the one-shot auto-open. NO last_used stamp here — recency is stamped
    /// on running-tier FLIPS by `refresh_recent_order` (GTK parity). A
    /// per-start stamp re-dates a project that is already running, which
    /// moves it WITHIN the running tier the moment a second process starts;
    /// GTK's running tier holds still.
    fn start_fresh(&mut self, pidx: usize, index: usize) -> Task<Event> {
        let entry = &mut self.projects[pidx].entries[index];
        entry.restart_attempts = 0;
        entry.restart_generation += 1;
        entry.pending_auto_open = entry.config.open_in_browser;
        entry.auto_open_armed = false;
        entry.auto_open_since = None;
        entry.outage_notified = false;
        self.start(pidx, index)
    }

    /// Reattach a session someone else started on the host (startup's
    /// reattach, minus what a click does): the user's selection and focus
    /// stay where they are. The stale kill-before-create flag of the last
    /// stop goes — it was meant for a session that is long gone, and would
    /// kill this one.
    fn adopt(&mut self, pidx: usize, index: usize) {
        log::info!(
            "adopting {} of {}: its session was started on the host",
            self.projects[pidx].entries[index].config.name,
            self.projects[pidx].name
        );
        self.projects[pidx].entries[index].remote_fresh_next = false;
        self.keep_view(pidx, |app| app.start(pidx, index));
        self.show_started_elsewhere(pidx);
    }

    /// A process the user started, just not here (their phone): open its
    /// project's card so its row shows. Not where only one card may be open
    /// and one is: that would close the card they are working in.
    fn show_started_elsewhere(&mut self, pidx: usize) {
        let one_at_a_time = self.settings.sidebar.single_project_expand;
        if !(one_at_a_time && self.projects.iter().any(|p| p.expanded)) {
            self.ensure_expanded(pidx);
        }
    }

    /// Run a start nobody clicked (an agent's tool call, an auto-restart,
    /// a watched file's change, a session adopted from the host) without
    /// what a click's start does: the user's selection and focus stay where
    /// they are. A respawn on screen keeps the focus it had — its terminal
    /// widget stays.
    fn keep_view(&mut self, pidx: usize, start: impl FnOnce(&mut Self) -> Task<Event>) {
        let (active, selected) = (self.active, self.projects[pidx].selected);
        // The only task a start returns is the click's terminal focus.
        drop(start(self));
        self.active = active;
        self.projects[pidx].selected = selected;
    }

    /// Stop. Remote: explicitly kill the host-side session first (the local
    /// PTY teardown only detaches it), fire-and-forget, and make the next
    /// spawn clear any survivor. Local: `shutdown()` SIGHUPs the child on
    /// the PTY thread — the same teardown dropping the terminal performed,
    /// minus the part that threw away everything the process printed.
    /// It emits no Exit event, so the status set here is the final word.
    fn stop(&mut self, pidx: usize, index: usize) {
        self.drop_hold_relay(self.projects[pidx].entries[index].term_id);
        let project = &mut self.projects[pidx];
        if let Some(host) = project.location.host() {
            let entry = &mut project.entries[index];
            if entry.config.category != ProcessCategory::SSH {
                let session = entry.remote_session.take();
                if let Some(pidfile) = entry.remote_pidfile.take() {
                    remote::remote_kill(host, &pidfile, session.as_deref());
                    entry.remote_fresh_next = true;
                }
            }
        }
        let entry = &mut project.entries[index];
        entry.stopping = true;
        entry.restart_generation += 1;
        entry.restart_attempts = 0;
        entry.pending_auto_open = false;
        if let Some(term) = entry.terminal.as_ref() {
            term.shutdown();
        }
        entry.status = Status::Stopped;
        entry.ended_at = Some(Instant::now());
        // A Restart spawns again in the same update, which clears it.
        entry.dispose = entry.throwaway;
        self.maybe_drop_tunnels(pidx);
    }

    /// Forwards live only while something runs — the next run rediscovers
    /// its ports instead of inheriting stale forwards (GTK behavior).
    fn maybe_drop_tunnels(&mut self, pidx: usize) {
        let project = &mut self.projects[pidx];
        if project.entries.iter().any(|e| e.is_running()) {
            return;
        }
        if let Some(tunnels) = &mut project.tunnels {
            tunnels.close_all();
        }
        project.port_map.clear();
    }

    fn add_terminal(&mut self, pidx: usize) -> Task<Event> {
        self.projects[pidx].terminals_created += 1;
        let config = ProcessConfig {
            name: format!("terminal {}", self.projects[pidx].terminals_created),
            command: String::new(),
            working_dir: None,
            start_with_project: false,
            auto_restart: false,
            open_in_browser: false,
            restart_when_changed: Vec::new(),
            env: Default::default(),
            category: ProcessCategory::Terminal,
            auto_named: true,
            display_name: None,
        };
        let mut entry = ProcessEntry::new(config);
        entry.throwaway = true;
        self.projects[pidx].entries.push(entry);
        let index = self.projects[pidx].entries.len() - 1;
        self.keep_filtered_open(pidx);
        self.start(pidx, index)
    }

    /// Raise the Add SSH Connection form on `project`. Submit adds to the
    /// ACTIVE project (as the command form does), so raising it on another
    /// card switches there first.
    fn open_add_ssh(&mut self, project: u64) -> Task<Event> {
        let Some(pidx) = self.project_index(project) else {
            return Task::none();
        };
        let switched = self.active != pidx;
        self.active = pidx;
        self.schedule_ui = None;
        self.add_ssh = Some(add_ssh::State::new(project, ssh::parse_ssh_config()));
        // Mutually exclusive with the other form panes.
        self.add_command = None;
        self.add_project = None;
        self.edit_project = None;
        if switched {
            self.poll_git_fetch()
        } else {
            Task::none()
        }
    }

    /// GTK's add handler for the SSH dialog: persist as a custom command,
    /// add the row (a plain `ssh` process on THIS machine, whatever the
    /// project's location — `spawn_settings` never wraps the SSH category
    /// in the remote tmux path), select it, and connect only when
    /// Auto-connect is on. The name is the identifier the saved file keys
    /// on — `ssh`, `ssh-2`, … like the agent names rather than GTK's uuid
    /// suffix — while the sidebar shows `display_name`.
    fn update_add_ssh(&mut self, msg: add_ssh::Msg) -> Task<Event> {
        match msg {
            add_ssh::Msg::Cancel => {
                self.add_ssh = None;
                self.focus_selected_terminal()
            }
            add_ssh::Msg::Submit => {
                let Some(mut form) = self.add_ssh.take() else {
                    return Task::none();
                };
                let Some(pidx) = self.project_index(form.project) else {
                    return Task::none();
                };
                let taken: Vec<String> = self.projects[pidx]
                    .entries
                    .iter()
                    .map(|e| e.config.name.clone())
                    .collect();
                let name = agents::unique_agent_name(&taken, "ssh");
                let Some(config) =
                    form.fields
                        .to_process_config(name, form.auto_connect, form.auto_reconnect)
                else {
                    // Refuse, but KEEP the form with the reason on it.
                    form.error = Some(String::from("A host is required."));
                    self.add_ssh = Some(form);
                    return Task::none();
                };
                let key = self.projects[pidx].key();
                self.saved.add_custom_command(&key, config.clone());
                let auto_connect = config.start_with_project;
                self.projects[pidx].entries.push(ProcessEntry::new(config));
                let index = self.projects[pidx].entries.len() - 1;
                if auto_connect {
                    let start = self.start_fresh(pidx, index);
                    Task::batch([start, self.reveal_started(pidx)])
                } else {
                    self.projects[pidx].selected = index;
                    Task::none()
                }
            }
            other => {
                if let Some(form) = &mut self.add_ssh {
                    form.edit(&other);
                }
                Task::none()
            }
        }
    }

    fn open_edit_form(&mut self, pidx: usize, index: usize) {
        let project = &self.projects[pidx];
        let Some(entry) = project.entries.get(index) else {
            return;
        };
        self.schedule_ui = None;
        self.add_command = Some(ProcessForm {
            name: entry.config.name.clone(),
            command: entry.config.command.clone(),
            working_dir: entry.config.working_dir.clone().unwrap_or_default(),
            agent: entry.config.category == ProcessCategory::Agent,
            name_touched: true,
            start_with_project: entry.config.start_with_project,
            auto_restart: entry.config.auto_restart,
            open_in_browser: entry.config.open_in_browser,
            watch: entry.config.restart_when_changed.join(", "),
            editing: Some((project.id, index)),
            original_category: entry.config.category.clone(),
            error: None,
            hand_task: None,
        });
        // The form panes are mutually exclusive, as GTK's modal dialogs
        // are — the main pane can only show one, and a form left standing
        // underneath swallows the first Esc invisibly.
        self.add_project = None;
        self.edit_project = None;
    }

    /// Stop and remove a process: drop its custom-command copy AND record
    /// the deletion — the user's edit of a DETECTED process lives in
    /// custom_commands, and without the deletion record detection
    /// resurrects it on the next load.
    fn delete_process(&mut self, pidx: usize, index: usize) {
        if self.projects[pidx].entries.get(index).is_none() {
            return;
        }
        self.stop(pidx, index);
        let key = self.projects[pidx].key();
        let name = self.projects[pidx].entries[index].config.name.clone();
        let is_custom = self
            .saved
            .get_custom_commands(&key)
            .is_some_and(|l| l.iter().any(|c| c.name == name));
        if is_custom {
            self.saved.remove_custom_command(&key, &name);
        }
        self.saved.add_deleted_process(&key, &name);
        self.remove_entry(pidx, index);
    }

    /// Take a row out of a project, and with it the index-keyed state that
    /// names this project's rows: the selection keeps its row (or moves to
    /// the neighbour, when it was the one removed), an edit form follows
    /// its row or closes with it, and the pointer-bound bits — hover, an
    /// open menu, a pending delete, a drag — are dropped rather than left
    /// aiming at whatever slid into the slot.
    fn remove_entry(&mut self, pidx: usize, index: usize) {
        let project = &mut self.projects[pidx];
        if index >= project.entries.len() {
            return;
        }
        project.entries.remove(index);
        if project.selected > index {
            project.selected -= 1;
        }
        project.selected = project
            .selected
            .min(project.entries.len().saturating_sub(1));
        let id = project.id;
        if let Some(form) = &mut self.add_command
            && let Some((form_project, form_index)) = form.editing
            && form_project == id
        {
            match form_index.cmp(&index) {
                std::cmp::Ordering::Less => {}
                std::cmp::Ordering::Equal => self.add_command = None,
                std::cmp::Ordering::Greater => form.editing = Some((id, form_index - 1)),
            }
        }
        if self
            .hovered_row
            .is_some_and(|(p, row)| p == id && row.is_some())
        {
            self.hovered_row = None;
        }
        if self
            .context_menu
            .is_some_and(|m| m.project == id && m.index.is_some())
        {
            self.context_menu = None;
        }
        if matches!(self.confirm, Some(ConfirmAction::DeleteProcess { project, .. }) if project == id)
        {
            self.confirm = None;
        }
        if self
            .drag
            .as_ref()
            .is_some_and(|d| d.source.0 == id && d.source.1.is_some())
        {
            self.drag = None;
        }
    }

    /// Take out the throwaway terminals whose run is over
    /// (`ProcessEntry::dispose`). Runs once an event is fully handled,
    /// never inside one: stop and finalize_exit have callers that go on
    /// using the index they were given. A removed selection hands the
    /// keyboard to the terminal that took its place.
    fn sweep_disposed(&mut self) -> Task<Event> {
        let mut focus = Task::none();
        let mut removed = false;
        for pidx in 0..self.projects.len() {
            while let Some(index) = self.projects[pidx].entries.iter().position(|e| e.dispose) {
                let selected = self.projects[pidx].selected == index;
                self.remove_entry(pidx, index);
                removed = true;
                if selected && pidx == self.active {
                    focus = self.focus_selected_terminal();
                }
            }
        }
        // The top of `update` publishes the process list only on the NEXT
        // event, and a quiet window may not have one for a while: an agent
        // asking meanwhile would still be told the row exists.
        if removed {
            self.sync_mcp_snapshots();
            self.sync_launch_lists();
        }
        focus
    }

    /// iced's update: the event, then the sweep. Recursive `update` calls
    /// inside a handler skip the sweep — their caller may still hold an
    /// index.
    fn update_and_sweep(&mut self, event: Event) -> Task<Event> {
        let task = self.update(event);
        Task::batch([task, self.sweep_disposed()])
    }

    /// Close a project: local processes die with their PTYs, remote
    /// sessions DETACH (kill only happens on explicit per-process stop) —
    /// the same contract as quitting the app.
    fn close_project(&mut self, pidx: usize) {
        self.stop_mcp(pidx);
        let held: Vec<u64> = self.projects[pidx]
            .entries
            .iter()
            .filter_map(|e| e.term_id)
            .collect();
        for id in held {
            self.drop_hold_relay(Some(id));
        }
        let key = self.projects[pidx].key();
        if let Some(tunnels) = &mut self.projects[pidx].tunnels {
            tunnels.close_all();
        }
        // A fetched remote icon lives in our cache — delete it with the
        // project so removals don't orphan cache files (GTK parity).
        if let Some(icon) = self.saved.get_icon(&key) {
            remote::icon::discard_if_cached(icon, &key);
        }
        // A removed project is no longer startable from the host either.
        if let Some(host) = self.projects[pidx].location.host() {
            remote::launch::submit(host, &key, remote::launch::unpublish_script(&key));
        }
        self.projects.remove(pidx);
        self.saved.remove(&key);
        self.saved.save();
        // Its tasks go with it — on every machine, as the project itself
        // does through the synced project list.
        self.schedule.forget_project(&key);
        self.schedule_changed();
        self.state.forget(&key);
        if self.active >= self.projects.len() {
            self.active = self.projects.len().saturating_sub(1);
        }
    }

    /// A terminal's run ended (Exit event) — classify and schedule what the
    /// policy asks for (restart with backoff, endless reconnect, nothing).
    fn finalize_exit(&mut self, pidx: usize, index: usize) -> Task<Event> {
        self.drop_hold_relay(self.projects[pidx].entries[index].term_id);
        let project = &mut self.projects[pidx];
        let host = project.location.host().map(String::from);
        let entry = &project.entries[index];
        let remote_process = host.is_some() && entry.config.category != ProcessCategory::SSH;
        // The guard ended this run on purpose to move it off a slow path:
        // same reconnect, but no outage to announce. A multiplexed client
        // sees its master go and exits 255; a direct one is SIGTERMed, and
        // ssh dies OF that signal (no exit code at all) about one time in
        // four rather than exiting 255 — which would otherwise read as a
        // crash and leave the agent stopped.
        let rerouted = remote_process
            && !entry.stopping
            && matches!(entry.last_exit, Some(255) | None)
            && host
                .as_deref()
                .is_some_and(remote::mux_guard::rerouted_recently);
        let connection_loss = remote_process && (entry.last_exit == Some(255) || rerouted);
        let entry = &mut project.entries[index];
        // A finished run waits for nothing. A dropped link is not an end:
        // the agent still waits on the host, and the reconnect resumes it.
        if !connection_loss {
            entry.attention = None;
            entry.failure = None;
            entry.background = None;
        }

        // The terminal stays — it holds the run's output, which is what the
        // user reaches for when a run ends badly. GTK feeds the same line
        // into its VTE, and it matters most on remote projects: an error
        // printed inside the tmux pane dies with the session, leaving only
        // tmux's bare "[exited]" behind.
        if rerouted {
            if let Some(term) = entry.terminal.as_mut() {
                term.feed(banner::reroute_banner().as_bytes());
            }
        } else if let Some(code) = entry.last_exit
            && let Some(msg) = banner::exit_banner(
                code,
                connection_loss,
                &entry.config.command,
                host.as_deref(),
            )
            && let Some(term) = entry.terminal.as_mut()
        {
            term.feed(msg.as_bytes());
        }

        let run = entry.started_at.map(|t| t.elapsed());
        let stopping_was = entry.stopping;
        let (status, attempts, delay) = plan_after_exit(
            entry.config.auto_restart,
            entry.stopping,
            connection_loss,
            entry.last_exit,
            run,
            entry.restart_attempts,
        );
        entry.status = status;
        entry.restart_attempts = attempts;
        entry.stopping = false;
        entry.ended_at = Some(Instant::now());
        entry.dispose |= entry.throwaway && processes::exit_disposes(&entry.status, run);
        // The row is going: a notification would raise a terminal that is
        // no longer there, for an `exit` the user just typed.
        let disposing = entry.dispose;

        // Desktop notifications, per the shared settings and GTK's focus
        // gate (`should_notify` guards every exit kind there). The outage
        // flag flips whether or not the gate lets this one through: "once
        // per outage" is once, not "once the user looks away".
        let allowed = !disposing && self.should_notify(pidx, index);
        let project_name = self.projects[pidx].name.clone();
        let icon = self.projects[pidx].icon.clone();
        let ns = &self.settings.notifications;
        let entry = &mut self.projects[pidx].entries[index];
        let name = entry.config.name.clone();
        let term = entry.term_id;
        match &entry.status {
            Status::Crashed(code) if ns.on_crash && allowed => {
                notify::crash(ns, &project_name, &name, *code, icon.as_deref(), term)
            }
            Status::Restarting(attempt) if ns.on_auto_restart && allowed => {
                notify::auto_restart(ns, &project_name, &name, *attempt, icon.as_deref(), term)
            }
            Status::Reconnecting(_) if !entry.outage_notified && !rerouted => {
                entry.outage_notified = true;
                if allowed {
                    notify::disconnect(ns, &project_name, &name, icon.as_deref(), term);
                }
            }
            Status::Stopped if !stopping_was && ns.on_process_finish && allowed => {
                notify::finish(ns, &project_name, &name, icon.as_deref(), term)
            }
            _ => {}
        }

        let entry = &mut self.projects[pidx].entries[index];
        let task = match (delay, entry.term_id) {
            (Some(delay), Some(term)) => {
                let generation = entry.restart_generation;
                Task::perform(tokio::time::sleep(delay), move |_| Event::RestartDue {
                    term,
                    generation,
                })
            }
            _ => Task::none(),
        };
        self.maybe_drop_tunnels(pidx);
        task
    }

    /// One status + diffstat query against `location` on a worker,
    /// reported through `wrap` — the shared tail of every chip refresh.
    /// The plain poll, the fetch arm and the sync's settle poll differ
    /// only in what runs first and which event carries the answer.
    fn query_git_task(
        location: ProjectLocation,
        fetch_first: bool,
        wrap: impl Fn(
            Instant,
            Option<tuxflow_core::remote::git::GitStatus>,
            tuxflow_core::remote::git::DiffStat,
        ) -> Event
        + Send
        + 'static,
    ) -> Task<Event> {
        Task::perform(
            tokio::task::spawn_blocking(move || {
                if fetch_first {
                    tuxflow_core::remote::git::fetch(&location);
                }
                // After the fetch: what this report shows was read now.
                let read_at = Instant::now();
                let status = tuxflow_core::remote::git::query_status(&location);
                // Only worth the extra round trips once we know it IS a
                // repo — the diffstat on a non-repo is two failed calls.
                let answer =
                    status.map(|s| (s, tuxflow_core::remote::git::query_diffstat(&location)));
                (read_at, answer)
            }),
            move |joined| {
                let (read_at, answer) = joined.unwrap_or_else(|_| (Instant::now(), None));
                wrap(
                    read_at,
                    answer.as_ref().map(|(s, _)| s.clone()),
                    answer.map(|(_, d)| d).unwrap_or_default(),
                )
            },
        )
    }

    /// Show a git report on `project`'s chips unless the one shown was
    /// read later (`git_read_at`).
    fn apply_git(
        &mut self,
        project: u64,
        read_at: Instant,
        status: Option<tuxflow_core::remote::git::GitStatus>,
        diffstat: tuxflow_core::remote::git::DiffStat,
    ) {
        let Some(pidx) = self.project_index(project) else {
            return;
        };
        let p = &mut self.projects[pidx];
        if p.git_read_at.is_some_and(|shown| shown > read_at) {
            return;
        }
        p.git_read_at = Some(read_at);
        p.git = status;
        p.diffstat = diffstat;
    }

    /// Poll git for the ACTIVE project on a worker — on switch and on
    /// the 20 s tick. One project at a time; 24 parallel ssh polls would
    /// be rude to the mux.
    fn poll_git(&self) -> Task<Event> {
        let Some(project) = self.active_project() else {
            return Task::none();
        };
        if !matches!(project.phase, Phase::Ready) {
            return Task::none();
        }
        let id = project.id;
        Self::query_git_task(
            project.location.clone(),
            false,
            move |read_at, status, diffstat| Event::GitPolled {
                project: id,
                read_at,
                status,
                diffstat,
                fetched: false,
            },
        )
    }

    /// The chip refresh that can DISCOVER commits to pull: `poll_git`
    /// alone reads `branch.ab` against the last-fetched upstream ref, so
    /// without this the ↓ counter never appears on its own. Reports twice,
    /// as GTK's refresh does — the plain poll lands local numbers
    /// immediately, the fetch arm corrects them seconds later; reporting
    /// only after the fetch would leave the chip claiming "1 to push" for
    /// the seconds after a push already cleared it. Runs where GTK passes
    /// `do_fetch: true`: on switch, on Ready, and on the 60 s cadence.
    fn poll_git_fetch(&mut self) -> Task<Event> {
        let plain = self.poll_git();
        match self.active_project().map(|p| p.id) {
            Some(id) => Task::batch([plain, self.fetch_task(id).unwrap_or_else(Task::none)]),
            None => plain,
        }
    }

    /// `git fetch` + status for `project`, reported as a fetched
    /// `GitPolled` — or None when it isn't Ready, or its guard says a
    /// fetch is already on the way (that one's report will do).
    fn fetch_task(&mut self, project: u64) -> Option<Task<Event>> {
        let p = self.projects.iter().find(|p| p.id == project)?;
        if !matches!(p.phase, Phase::Ready) {
            return None;
        }
        let location = p.location.clone();
        let now = Instant::now();
        match self.git_fetching.get(&project) {
            Some(since) if now.duration_since(*since) < FETCH_GUARD_EXPIRY => return None,
            Some(since) => log::warn!(
                "git fetch guard for project {project} expired after {:?} — fetching again",
                now.duration_since(*since)
            ),
            None => {}
        }
        self.git_fetching.insert(project, now);
        Some(Self::query_git_task(
            location,
            true,
            move |read_at, status, diffstat| Event::GitPolled {
                project,
                read_at,
                status,
                diffstat,
                fetched: true,
            },
        ))
    }

    /// One step of the background sweep: fetch the next project after
    /// `after` (by id — the sidebar may be reordered mid-pass) and chain
    /// the step after it onto its report. The switch fetch alone can't
    /// make ↓ prompt: `git fetch` on the host costs ~0.6 s of GitHub
    /// handshake however the call is made, so the count a switch shows
    /// first is only as fresh as the last fetch. Swept one project at a
    /// time — each is four mux channels, and a launch already crowds
    /// sshd's MaxSessions.
    fn git_sweep_step(&mut self, after: Option<u64>) -> Task<Event> {
        let active = self.active_project().map(|p| p.id);
        let mut ids: Vec<u64> = self
            .projects
            .iter()
            .map(|p| p.id)
            .filter(|&id| after.is_none_or(|a| id > a) && Some(id) != active)
            .collect();
        ids.sort_unstable();
        for id in ids {
            if let Some(fetch) = self.fetch_task(id) {
                return fetch.chain(Task::done(Event::GitSweep(Some(id))));
            }
        }
        Task::perform(tokio::time::sleep(GIT_SWEEP_INTERVAL), |_| {
            Event::GitSweep(None)
        })
    }

    /// The status-bar sync chip: fetch, ff-pull if behind, push if ahead.
    /// One click, and every failure mode lands in a notice rather than
    /// silently leaving the counters wrong.
    fn start_git_sync(&mut self) -> Task<Event> {
        let Some((id, location)) = self.active_project().map(|p| (p.id, p.location.clone())) else {
            return Task::none();
        };
        if !self.git_syncing.insert(id) {
            return Task::none();
        }
        let sync = Task::perform(
            tokio::task::spawn_blocking(move || {
                tuxflow_core::remote::git::sync_with_remote(&location)
            }),
            move |joined| Event::GitSynced {
                project: id,
                result: joined.unwrap_or_else(|e| Err(e.to_string())),
            },
        );
        // The spinner's frame chain. One serves however many syncs
        // overlap, and if the previous chain is still winding down from a
        // settle an instant ago, `start` refuses and that chain simply
        // picks this sync up on its next frame.
        match self.sync_spin.start() {
            Some(generation) => Task::batch([sync, Task::done(Event::SyncSpinTick(generation))]),
            None => sync,
        }
    }

    /// GTK opens an AlertDialog here; the notice card is this shell's
    /// equivalent — one message, one OK. Returns the modal grab (see
    /// `ConfirmRequest`) — run it, or keys keep reaching the terminal
    /// under the card.
    fn notify_git_failure(&mut self, heading: &str, detail: &str) -> Task<Event> {
        self.notice = Some((
            heading.to_string(),
            format!("{detail}\n\nOpen Git Changes to resolve it manually."),
        ));
        TerminalView::unfocus()
    }

    /// Open the Git Changes view on the active project, seeded from what
    /// the status-bar poll already knows so it renders complete instead of
    /// blank for a round trip.
    /// Hosts that keep their own tasks (design/host-owned-state.md): ask
    /// each host of an open remote project — and each one cached from an
    /// earlier run — to keep them, once per run (again after [`HOST_RETRY`]
    /// while it is out of reach), and send each connected host what the
    /// schedule queued for it, one batch at a time so they land in order.
    /// A change queued for a host that cannot take it is dropped with a
    /// toast at once rather than kept for later: a later that may never
    /// come, or come after another client changed the same task.
    fn sync_host_stores(&mut self) -> Task<Event> {
        // Runs after every event: nothing allocated unless a host has work.
        let now = Instant::now();
        let has_work = |host: &str| match self.host_links.get(host) {
            None => true,
            Some(HostLink::Failed(at)) => {
                now.duration_since(*at) >= HOST_RETRY || self.has_host_ops(host)
            }
            Some(HostLink::Owned { busy: false } | HostLink::Unsupported) => {
                self.has_host_ops(host)
            }
            Some(HostLink::Connecting | HostLink::Owned { busy: true }) => false,
        };
        if !self
            .projects
            .iter()
            .filter_map(|p| p.location.host())
            .chain(self.schedule.owned_hosts())
            .chain(self.saved.owned_hosts())
            .any(has_work)
        {
            return Task::none();
        }
        let hosts: std::collections::BTreeSet<String> = self
            .projects
            .iter()
            .filter_map(|p| p.location.host().map(str::to_string))
            .chain(self.schedule.owned_hosts().map(str::to_string))
            .chain(self.saved.owned_hosts().map(str::to_string))
            .collect();
        let mut work = Vec::new();
        for host in hosts {
            match self.host_links.get(&host).copied() {
                None => work.push(self.connect_host(host)),
                Some(HostLink::Failed(at)) if now.duration_since(at) >= HOST_RETRY => {
                    work.push(self.connect_host(host));
                }
                Some(HostLink::Owned { busy: false }) => {
                    // Both halves in one batch, project changes first, so
                    // a project added and its first task land together.
                    let projects = self.saved.take_host_ops(&host);
                    let tasks = self.schedule.take_host_ops(&host);
                    if projects.is_none() && tasks.is_none() {
                        continue;
                    }
                    let projects_through = projects.as_ref().map(|(n, _)| *n);
                    let tasks_through = tasks.as_ref().map(|(n, _)| *n);
                    let ops: Vec<_> = projects
                        .into_iter()
                        .chain(tasks)
                        .flat_map(|(_, ops)| ops)
                        .collect();
                    self.host_links
                        .insert(host.clone(), HostLink::Owned { busy: true });
                    let asked = host.clone();
                    work.push(Task::perform(
                        tokio::task::spawn_blocking(move || host_store::apply(&asked, ops)),
                        move |result| Event::HostApplied {
                            host: host.clone(),
                            tasks_through,
                            projects_through,
                            result: result.unwrap_or_else(|e| Err(e.to_string())),
                        },
                    ));
                }
                Some(HostLink::Failed(_) | HostLink::Unsupported) => {
                    let tasks_through = self.schedule.take_host_ops(&host).map(|(n, _)| n);
                    let projects_through = self.saved.take_host_ops(&host).map(|(n, _)| n);
                    if tasks_through.is_some() || projects_through.is_some() {
                        let lost = self.host_refused(&host, tasks_through, projects_through);
                        work.push(self.show_toast(Toast::task(
                            &format!("Couldn't save {} on {host}", changes(lost)),
                            String::from("The host is out of reach; nothing was changed there."),
                        )));
                    }
                }
                Some(HostLink::Connecting | HostLink::Owned { busy: true }) => {}
            }
        }
        Task::batch(work)
    }

    fn has_host_ops(&self, host: &str) -> bool {
        self.schedule.has_host_ops(host) || self.saved.has_host_ops(host)
    }

    /// A host's state as it answered: both halves take it, the offline
    /// copy is rewritten, and the sidebar follows the host's project list.
    fn host_answered(
        &mut self,
        host: &str,
        state: HostState,
        tasks_through: Option<u64>,
        projects_through: Option<u64>,
    ) -> Task<Event> {
        host_store::save_cached(host, &state);
        self.saved
            .host_answered(host, state.clone(), projects_through);
        self.schedule.host_answered(host, state, tasks_through);
        self.retire_host_copies(host);
        self.schedule_changed();
        self.reconcile_host_members(host)
    }

    /// `host` just answered: what the synced files still hold of the data
    /// it keeps leaves them, once it has confirmed all of it (phase 5 of
    /// design/host-owned-state.md). Not without a copy of the files first.
    fn retire_host_copies(&mut self, host: &str) {
        if !self.saved.has_copies(host) && !self.schedule.has_copies(host) {
            return;
        }
        match host_store::keep_originals(host) {
            Ok(kept) => {
                self.saved.retire_copies(host);
                self.schedule.retire_copies(host);
                log::info!(
                    "host store: this desktop's copies of {host}'s data removed; \
                     the files as they were are in {}",
                    kept.display()
                );
            }
            Err(e) => log::warn!("host store: {host}'s copies stay, could not back them up: {e}"),
        }
    }

    /// Changes handed over that did not reach the host: dropped from both
    /// halves; how many.
    fn host_refused(
        &mut self,
        host: &str,
        tasks_through: Option<u64>,
        projects_through: Option<u64>,
    ) -> usize {
        let lost = tasks_through.map_or(0, |n| self.schedule.host_refused(host, n))
            + projects_through.map_or(0, |n| self.saved.host_refused(host, n));
        self.schedule_changed();
        lost
    }

    /// Which projects a host has is the host's to say once it keeps their
    /// definitions: one another machine added there joins this sidebar
    /// where a new project lands, and one it removed leaves (its sessions
    /// detach, as on any close). Only ever after an answer, never because
    /// a host is out of reach.
    fn reconcile_host_members(&mut self, host: &str) -> Task<Event> {
        let Some(members) = self.saved.host_members(host) else {
            return Task::none();
        };
        let listed: Vec<String> = self
            .saved
            .directories
            .iter()
            .filter(|key| split_remote_key(key).is_some_and(|(h, _)| h == host))
            .cloned()
            .collect();
        let gone: Vec<String> = listed
            .iter()
            .filter(|k| !members.contains(k))
            .cloned()
            .collect();
        let new: Vec<String> = members
            .iter()
            .filter(|k| !listed.contains(k))
            .cloned()
            .collect();
        if gone.is_empty() && new.is_empty() {
            return Task::none();
        }
        for key in &gone {
            log::info!("host store: {key} was removed on another machine");
            match self.projects.iter().position(|p| p.key() == *key) {
                Some(pidx) => self.close_project(pidx),
                None => self.saved.remove(key),
            }
        }
        let mut work = Vec::new();
        for key in &new {
            log::info!("host store: {key} was added on another machine");
            self.place_new_project(key);
            work.push(self.open_project(key));
        }
        self.sort_projects();
        Task::batch(work)
    }

    fn connect_host(&mut self, host: String) -> Task<Event> {
        self.host_links.insert(host.clone(), HostLink::Connecting);
        // What the host starts from if it has nothing yet: the copy kept
        // here from an earlier run, else this desktop's own tasks for it.
        let first = match self.schedule.host_confirmed(&host) {
            Some(cached) => cached.clone(),
            None => {
                let mut first = self.schedule.local_tasks_for(&host);
                self.host_first.insert(host.clone(), first.clone());
                first.projects = self.saved.local_projects_for(&host);
                first.projects_imported = true;
                first
            }
        };
        let asked = host.clone();
        Task::perform(
            tokio::task::spawn_blocking(move || {
                host_store::connect(&asked, env!("CARGO_PKG_VERSION"), &first)
            }),
            move |result| Event::HostConnected {
                host: host.clone(),
                result: result.unwrap_or_else(|e| Err(e.to_string())),
            },
        )
    }

    /// The tick's look at each connected host: whatever another client
    /// (the other desktop, the phone) changed since. One cheap round trip
    /// each — the host answers nothing when nothing moved.
    fn refresh_host_stores(&mut self) -> Task<Event> {
        let idle: Vec<(String, u64)> = self
            .host_links
            .iter()
            .filter(|(_, link)| matches!(link, HostLink::Owned { busy: false }))
            .filter_map(|(host, _)| {
                let generation = self.schedule.host_confirmed(host)?.generation;
                Some((host.clone(), generation))
            })
            .collect();
        let mut work = Vec::new();
        for (host, generation) in idle {
            self.host_links
                .insert(host.clone(), HostLink::Owned { busy: true });
            let asked = host.clone();
            work.push(Task::perform(
                tokio::task::spawn_blocking(move || host_store::refresh(&asked, generation)),
                move |result| Event::HostRefreshed {
                    host: host.clone(),
                    result: result.unwrap_or_else(|e| Err(e.to_string())),
                },
            ));
        }
        Task::batch(work)
    }

    /// Bring what the chrome shows of the schedule up to date: the clock
    /// it is read against and the header's counts. Called after every
    /// change to the schedule.
    fn schedule_changed(&mut self) {
        self.now_local = due::now_local();
        self.schedule.set_today(self.now_local.date());
        self.schedule_counts = self.schedule.counts(self.now_local);
        let now = self.now_local;
        self.schedule_hints = self
            .projects
            .iter()
            .filter_map(|project| {
                let task = self.schedule.hint_for(&project.key(), now.date())?;
                let day = task.day()?;
                let tone = if task.is_late(now) {
                    DueTone::Late
                } else if day == now.date() {
                    DueTone::Today
                } else {
                    DueTone::Soon
                };
                let line = format!(
                    "{} \u{b7} {}",
                    due::hint_label(day, task.clock(), now),
                    task.title
                );
                Some((project.id, DueHint { line, tone }))
            })
            .collect();
    }

    /// A project card's title: the avatar, the name and — while a task is
    /// near — its next due task under the name. One drawing for the card
    /// and for its drag ghost, so the ghost's text stays exactly over the
    /// card's. `live` is false on the ghost: a button there would take the
    /// release the drop is waiting for.
    ///
    /// The due line opens the schedule only on the project that is open
    /// (active and expanded). On any other card it has no action, so a
    /// click there falls through to the header like one on the name: the
    /// line fills the card's lower half, and as a button of its own it
    /// caught clicks meant for the project.
    fn project_title<'a>(
        &'a self,
        project: &'a ProjectState,
        icon: Element<'a, Event>,
        ink: iced::Color,
        lifted: bool,
        live: bool,
    ) -> iced::widget::Row<'a, Event> {
        let mut label = column![clipped_label(
            text(&project.name).size(13).font(bold()).color(ink)
        )];
        if let Some(hint) = self.schedule_hints.get(&project.id) {
            let tone = match hint.tone {
                DueTone::Late => CRASHED,
                DueTone::Today => pal().due_today,
                DueTone::Soon => pal().dim,
            };
            let tone = if lifted {
                theme::alpha(tone, theme::LIFTED_ALPHA)
            } else {
                tone
            };
            let open = project.expanded
                && self
                    .active_project()
                    .is_some_and(|active| active.id == project.id);
            label = label.push(
                button(clipped_label(text(&hint.line).size(10.5).color(tone)))
                    .width(Length::Fill)
                    .padding(0)
                    .style(theme::ghost(tone))
                    .on_press_maybe(
                        (live && open).then_some(Event::OpenSchedule(Some(project.id))),
                    ),
            );
        }
        row![icon, label]
            .spacing(9)
            .align_y(iced::Alignment::Center)
    }

    /// Notify for every timed task that came due since the last tick.
    /// The sleep between ticks does not run while the machine is
    /// suspended, so the comparison is on the wall clock: what fell due
    /// overnight is announced on waking. Not gated on window focus —
    /// nothing on screen interrupts for a task.
    fn remind_due_tasks(&mut self) {
        let (prev, now) = (self.schedule_reminded, self.now_local);
        // Forward only: when the clock is set back (the repeated hour in
        // autumn) the same times pass twice.
        if now <= prev {
            return;
        }
        self.schedule_reminded = now;
        let ns = &self.settings.notifications;
        if !ns.on_task_due {
            return;
        }
        for task in self.schedule.came_due(prev, now) {
            let project = self.projects.iter().find(|p| p.key() == task.project);
            notify::task_due(
                ns,
                project.map_or_else(
                    || schedule_view::name_from_key(&task.project),
                    |p| p.name.as_str(),
                ),
                &task.title,
                task.time.as_deref().unwrap_or_default(),
                project.and_then(|p| p.icon.as_deref()),
            );
        }
    }

    /// Show the agenda, on one project's tasks when `filter` is its key.
    fn open_schedule(&mut self, filter: Option<String>) -> Task<Event> {
        self.schedule_changed();
        // Another machine may have synced tasks in since the last look.
        if self.schedule.changed_on_disk() {
            self.schedule.reload();
            self.schedule_changed();
        }
        self.schedule_ui = Some(schedule_view::State {
            filter,
            editor: None,
        });
        // "What is the main area showing?" stays a single answer.
        self.settings_ui = None;
        self.git_ui = None;
        self.add_command = None;
        self.add_ssh = None;
        self.add_project = None;
        self.edit_project = None;
        Task::none()
    }

    fn close_schedule(&mut self) -> Task<Event> {
        self.schedule_ui = None;
        self.focus_selected_terminal()
    }

    fn handle_schedule(&mut self, msg: schedule_view::Msg) -> Task<Event> {
        use schedule_view::Msg;
        let Some(state) = &mut self.schedule_ui else {
            return Task::none();
        };
        let today = self.now_local.date();
        match msg {
            Msg::Close => return self.close_schedule(),
            Msg::Filter(filter) => state.filter = filter,
            Msg::SetDone(id, done) => {
                self.schedule.set_done(&id, done);
            }
            Msg::New => {
                // The project being looked at, then the one being worked
                // in; the picker on the card changes it.
                let open = |key: &String| self.projects.iter().any(|p| p.key() == *key);
                let project = state
                    .filter
                    .clone()
                    .filter(open)
                    .or_else(|| self.projects.get(self.active).map(ProjectState::key));
                let Some(project) = project else {
                    return Task::none();
                };
                state.editor = Some(schedule_view::Editor::new(project));
                return iced::widget::operation::focus(schedule_view::title_input());
            }
            Msg::Edit(id) => {
                let Some(task) = self.schedule.get(&id) else {
                    return Task::none();
                };
                state.editor = Some(schedule_view::Editor::of(&id, task));
                return iced::widget::operation::focus(schedule_view::title_input());
            }
            Msg::CancelEdit => state.editor = None,
            Msg::Delete => {
                if let Some(id) = state.editor.take().and_then(|editor| editor.id) {
                    self.schedule.remove(&id);
                }
            }
            Msg::Submit => {
                if self.save_task_card().is_some()
                    && let Some(state) = &mut self.schedule_ui
                {
                    state.editor = None;
                }
            }
            Msg::Hand => return self.hand_task(false),
            Msg::HandFresh => return self.hand_task(true),
            Msg::AddAgent => {
                let key = state.editor.as_ref().map(|e| e.project.clone());
                let Some(id) = self.save_task_card() else {
                    self.schedule_changed();
                    return Task::none();
                };
                self.schedule_changed();
                let Some(project) = key
                    .and_then(|key| self.projects.iter().find(|p| p.key() == key))
                    .map(|p| p.id)
                else {
                    return Task::none();
                };
                let open = self.update(Event::OpenAddCommand {
                    project,
                    agent: true,
                });
                if let Some(form) = &mut self.add_command {
                    form.hand_task = Some(id);
                }
                return open;
            }
            field @ (Msg::Title(_)
            | Msg::Notes(_)
            | Msg::Project(_)
            | Msg::Date(_)
            | Msg::Time(_)
            | Msg::Quick(_)
            | Msg::Agent(_)) => {
                if let Some(editor) = &mut state.editor {
                    editor.edit(field, today);
                }
            }
        }
        self.schedule_changed();
        Task::none()
    }

    /// Save what the task card says — a new task, or the one it edits —
    /// and return its id; on a refusal the card keeps the reason and this
    /// returns `None`. The card stays up either way: Save closes it, a
    /// hand-off may still need it.
    fn save_task_card(&mut self) -> Option<String> {
        let today = self.now_local.date();
        let editor = self.schedule_ui.as_mut()?.editor.as_mut()?;
        let (date, time) = match editor.checked(today) {
            Ok(checked) => checked,
            // Refuse, but KEEP the card with the reason on it.
            Err(why) => {
                editor.error = Some(why);
                return None;
            }
        };
        // A task deleted elsewhere while its card was open is written back
        // as a new one: the user just said what it should be.
        let notes = editor.notes.text();
        let edited = editor.id.clone().filter(|id| {
            self.schedule
                .edit(id, &editor.project, &editor.title, date, time, &notes)
        });
        let id = edited.unwrap_or_else(|| {
            self.schedule
                .add(&editor.project, &editor.title, date, time, &notes)
        });
        // Saved now: a second Save or hand-off changes this task, never
        // adds another.
        editor.id = Some(id.clone());
        Some(id)
    }

    /// The agent rows of a project as the task card offers them.
    fn schedule_agents(&self, pidx: usize) -> Vec<schedule_view::Agent<'_>> {
        self.projects[pidx]
            .entries
            .iter()
            .filter(|e| e.config.category == ProcessCategory::Agent)
            .map(|e| schedule_view::Agent {
                name: &e.config.name,
                label: e.label(),
                state: match (e.is_running(), e.working) {
                    (false, _) => schedule_view::AgentState::Stopped,
                    (true, false) => schedule_view::AgentState::Idle,
                    (true, true) => schedule_view::AgentState::Working,
                },
                takes_prompt: agents::takes_initial_prompt(&e.config.command),
            })
            .collect()
    }

    /// The task card's Send / Start with task (`fresh` = New
    /// conversation): save the card, then give the task to the chosen
    /// agent. A running agent gets it typed into its conversation the way
    /// the composer sends (one bracketed paste, Enter after); a stopped one
    /// — or a running one started over — gets it as the first message on
    /// its command line, since keys typed while an agent draws its first
    /// screen are lost. A stopped agent of a remote project may still have
    /// a session on the host that no poll has adopted yet, and starting
    /// would ATTACH it, dropping the command line: the host is asked first
    /// (`Event::HandTaskChecked`).
    fn hand_task(&mut self, fresh: bool) -> Task<Event> {
        let Some(id) = self.save_task_card() else {
            self.schedule_changed();
            return Task::none();
        };
        self.schedule_changed();
        let Some(editor) = self.schedule_ui.as_ref().and_then(|s| s.editor.as_ref()) else {
            return Task::none();
        };
        let (key, picked) = (editor.project.clone(), editor.agent.clone());
        let Some(pidx) = self.projects.iter().position(|p| p.key() == key) else {
            return Task::none();
        };
        if !matches!(self.projects[pidx].phase, Phase::Ready) {
            return Task::none();
        }
        let agents = self.schedule_agents(pidx);
        let Some(name) =
            schedule_view::chosen_agent(&agents, picked.as_deref()).map(|a| a.name.to_string())
        else {
            return Task::none();
        };
        let Some(index) = self.projects[pidx]
            .entries
            .iter()
            .position(|e| e.config.name == name)
        else {
            return Task::none();
        };
        let Some(task) = self.schedule.get(&id) else {
            return Task::none();
        };
        let prompt = tuxflow_core::mcp::tasks::agent_prompt(&id, task);
        let title = task.title.clone();
        let project = self.projects[pidx].id;
        let entry = &self.projects[pidx].entries[index];

        if entry.is_running() && !fresh {
            let Some(term) = entry.term_id else {
                return Task::none();
            };
            let run = entry.run_id;
            let deliver = self.composer_deliver(
                project,
                term,
                run,
                std::collections::VecDeque::new(),
                prompt,
                false,
            );
            let shown = self.show_handed(pidx, index, &title);
            return Task::batch([deliver, shown, self.focus_selected_terminal()]);
        }
        let Some(command) = agents::initial_prompt_command(&entry.config.command, &prompt) else {
            if let Some(editor) = self.schedule_ui.as_mut().and_then(|s| s.editor.as_mut()) {
                editor.error = Some(if prompt.len() > agents::PROMPT_ARG_MAX {
                    "The task is too long to start an agent with. Start it from the sidebar, then send."
                } else {
                    "This agent cannot start with a task. Start it from the sidebar, then send."
                });
            }
            return Task::none();
        };
        if entry.is_running() {
            // New conversation: Resume's road — the stop marks the host's
            // session to be killed before the new one is made.
            self.stop(pidx, index);
            return self.start_with_task(pidx, index, command, &title);
        }
        if let Some(host) = self.projects[pidx].location.host().map(String::from) {
            if let Some(editor) = self.schedule_ui.as_mut().and_then(|s| s.editor.as_mut()) {
                editor.checking = true;
                editor.note = None;
            }
            let session = remote::remote_session_name(&key, &name);
            return Task::perform(
                tokio::task::spawn_blocking(move || {
                    remote::list_live_sessions(&host)
                        .iter()
                        .any(|s| s.name == session)
                }),
                move |alive| Event::HandTaskChecked {
                    project,
                    name,
                    command,
                    title,
                    // A host that cannot be asked has no session to lose.
                    alive: alive.unwrap_or(false),
                },
            );
        }
        self.start_with_task(pidx, index, command, &title)
    }

    /// Start an agent on its one-run `command` (the task as its first
    /// message), and show it.
    fn start_with_task(
        &mut self,
        pidx: usize,
        index: usize,
        command: String,
        title: &str,
    ) -> Task<Event> {
        self.projects[pidx].entries[index].command_override = Some(command);
        let shown = self.show_handed(pidx, index, title);
        // After selecting: the start's own task focuses the new terminal.
        let start = self.start_fresh(pidx, index);
        Task::batch([shown, start])
    }

    /// The schedule gives way to the agent the task went to, and a toast
    /// says where it went.
    fn show_handed(&mut self, pidx: usize, index: usize, title: &str) -> Task<Event> {
        self.schedule_ui = None;
        // Selected first: switching projects focuses the selected row.
        self.projects[pidx].selected = index;
        self.ensure_expanded(pidx);
        let git = self.activate_project(pidx);
        let label = self.projects[pidx].entries[index].label().to_string();
        let toast = self.show_toast(Toast::task(
            &format!("Task handed to {label}"),
            title.to_string(),
        ));
        Task::batch([git, toast, self.reveal_started(pidx)])
    }

    fn open_git_changes(&mut self) -> Task<Event> {
        let Some(project) = self.active_project() else {
            return Task::none();
        };
        let seed = git_view::Seed {
            ahead: project.git.as_ref().map_or(0, |g| g.ahead as usize),
            behind: project.git.as_ref().map_or(0, |g| g.behind as usize),
            branch: project.git.as_ref().map(|g| g.branch.clone()),
        };
        let (id, location) = (project.id, project.location.clone());
        self.git_tick_stamp += 1;
        let stamp = self.git_tick_stamp;
        self.schedule_ui = None;
        self.git_ui = Some(git_view::State::new(id, location, seed, stamp));
        // Closing the other full-pane views keeps "what is the main area
        // showing?" a single answer.
        self.settings_ui = None;
        Task::batch([
            self.git_load_files(),
            self.git_refresh_sync(true),
            Task::perform(tokio::time::sleep(Duration::from_secs(2)), move |_| {
                Event::GitMsg(git_view::Msg::Tick(stamp))
            }),
        ])
    }

    /// Reload the changed-file list. Clears the selection, because the
    /// index it holds is about to mean a different file.
    fn git_load_files(&mut self) -> Task<Event> {
        let Some(state) = &mut self.git_ui else {
            return Task::none();
        };
        let generation = state.bump();
        state.loading = state.files.is_empty();
        let location = state.location.clone();
        Task::perform(
            tokio::task::spawn_blocking(move || {
                tuxflow_core::remote::git::changed_files(&location)
            }),
            move |joined| {
                Event::GitMsg(git_view::Msg::Files {
                    generation,
                    files: joined.unwrap_or_default(),
                })
            },
        )
    }

    /// Load the selected file's diff. Shares the file list's generation:
    /// a reload invalidates a diff still in flight for the old list.
    fn git_load_diff(&mut self) -> Task<Event> {
        let Some(state) = &mut self.git_ui else {
            return Task::none();
        };
        let Some(file) = state.selected_file().cloned() else {
            state.diff = None;
            return Task::none();
        };
        let generation = state.generation;
        state.diff_loading = true;
        let location = state.location.clone();
        let path = file.path.clone();
        Task::perform(
            tokio::task::spawn_blocking(move || {
                tuxflow_core::remote::git::load_diff(&location, &file)
            }),
            move |joined| {
                Event::GitMsg(git_view::Msg::Diff {
                    generation,
                    path: path.clone(),
                    diff: Box::new(joined.unwrap_or_default()),
                })
            },
        )
    }

    /// Branch + ahead/behind + the porcelain hash the poll compares on.
    /// `fetch` costs a network round trip, so it runs on open and every
    /// ~30 s, not on every 2 s tick.
    fn git_refresh_sync(&mut self, fetch: bool) -> Task<Event> {
        let Some(state) = &self.git_ui else {
            return Task::none();
        };
        let generation = state.generation;
        let location = state.location.clone();
        Task::perform(
            tokio::task::spawn_blocking(move || {
                use tuxflow_core::remote::git as g;
                if fetch {
                    g::fetch(&location);
                }
                (
                    g::commits_ahead(&location),
                    g::commits_behind(&location),
                    g::current_branch(&location),
                    g::status_hash(&location),
                )
            }),
            move |joined| {
                let (ahead, behind, branch, hash) = joined.unwrap_or((0, 0, None, 0));
                Event::GitMsg(git_view::Msg::Sync {
                    generation,
                    ahead,
                    behind,
                    branch,
                    hash,
                })
            },
        )
    }

    /// A commit / push / pull from the view, all shaped the same: mark
    /// busy, run it on a worker, report back under the current generation.
    fn git_run(&mut self, action: git_view::Busy) -> Task<Event> {
        let Some(state) = &mut self.git_ui else {
            return Task::none();
        };
        if state.busy.is_some() {
            return Task::none();
        }
        let message = state.commit_message();
        if action == git_view::Busy::Commit && message.is_empty() {
            return Task::none();
        }
        state.busy = Some(action);
        state.error = None;
        let location = state.location.clone();
        Task::perform(
            tokio::task::spawn_blocking(move || {
                use tuxflow_core::remote::git as g;
                match action {
                    git_view::Busy::Commit => g::commit_all(&location, &message),
                    git_view::Busy::Push => g::push(&location),
                    git_view::Busy::Pull => g::pull(&location),
                }
            }),
            move |joined| {
                Event::GitMsg(git_view::Msg::Done {
                    action,
                    result: joined.unwrap_or_else(|e| Err(e.to_string())),
                })
            },
        )
    }

    /// The add-project flow's workspace-touching half — duplicate checks,
    /// the detection workers, and the persistence that GTK does inside
    /// `Workspace::finalize_project`.
    fn update_add_project(&mut self, msg: add_project::Msg) -> Task<Event> {
        use add_project::Msg;
        let Some(state) = &mut self.add_project else {
            return Task::none();
        };
        // A verify/detect captures the fields at submit and proceeds with
        // those. Editing them underneath it would leave the next stage
        // configuring the path that was submitted rather than the one on
        // screen, so the inputs are frozen for its duration. The view greys
        // the two text fields to match; this guard is what also covers the
        // host picker, which iced gives no way to disable.
        if state.busy.is_some()
            && matches!(
                msg,
                Msg::HostChoice(_) | Msg::HostInput(_) | Msg::PathInput(_) | Msg::UseSuggestion(_)
            )
        {
            return Task::none();
        }
        match msg {
            Msg::Close => {
                self.add_project = None;
                self.focus_selected_terminal()
            }
            Msg::Back => {
                match state.stage {
                    // Back out of Configure to the picker that produced it,
                    // keeping what was typed — the detection is cheap to redo
                    // and a typo in the path is the reason to come back.
                    add_project::Stage::Configure => {
                        state.stage = add_project::Stage::Locate;
                        state.configure = None;
                        state.error = None;
                    }
                    _ => {
                        state.stage = add_project::Stage::Choose;
                        state.suggestions.clear();
                        state.error = None;
                        state.busy = None;
                    }
                }
                // Whichever way we went, a probe or a listing requested from
                // the stage we just left must not land on the one we are now
                // on.
                state.probe_stamp += 1;
                state.stamp += 1;
                Task::none()
            }
            Msg::Pick(kind) => {
                state.enter(kind);
                Task::none()
            }
            Msg::HostChoice(label) => {
                // Selecting an alias fills the host field with the ALIAS, so
                // ssh resolves ProxyJump/IdentityFile/User itself.
                state.host_choice = label.clone();
                state.host = match label == add_project::CUSTOM_HOST {
                    true => String::new(),
                    false => label.clone(),
                };
                state.suggestions.clear();
                state.error = None;
                if label == add_project::CUSTOM_HOST {
                    return self.complete_path();
                }
                // Prefill the path: next to the host's other projects when
                // any are open, else its login directory (one round trip).
                let usual =
                    add_project::usual_parent(&label, self.projects.iter().map(|p| &p.location));
                match usual {
                    Some(dir) => {
                        state.prefill_path(&dir);
                        self.complete_path()
                    }
                    None => Task::batch([
                        self.complete_path(),
                        Task::perform(
                            tokio::task::spawn_blocking({
                                let host = label.clone();
                                move || remote::fs::remote_home(&host)
                            }),
                            move |joined| {
                                Event::AddProjectMsg(add_project::Msg::HostHome {
                                    host: label.clone(),
                                    dir: joined.ok().flatten(),
                                })
                            },
                        ),
                    ]),
                }
            }
            Msg::HostHome { host, dir } => {
                // Only for the host still in the field, and only into a
                // path the user hasn't started typing meanwhile.
                match dir {
                    Some(dir) if state.host == host && state.prefill_path(&dir) => {
                        self.complete_path()
                    }
                    _ => Task::none(),
                }
            }
            Msg::HostInput(value) => {
                state.host = value;
                // A hand-typed host no longer corresponds to the picked entry.
                state.host_choice = add_project::CUSTOM_HOST.to_string();
                state.error = None;
                self.complete_path()
            }
            Msg::PathInput(value) => {
                state.path = value;
                state.error = None;
                self.complete_path()
            }
            Msg::UseSuggestion(dir) => {
                // Filling the field re-triggers completion one level deeper,
                // which is what makes the list a browser rather than a
                // one-shot guess.
                state.path = dir;
                state.error = None;
                self.complete_path()
            }
            Msg::Suggestions { stamp, dirs } => {
                // Drop a listing whose keystroke has already been superseded.
                if stamp == state.stamp {
                    state.suggestions = dirs;
                }
                Task::none()
            }
            Msg::Locate => self.locate_project(),
            Msg::Detected(found) => {
                state.configured(*found);
                Task::none()
            }
            Msg::Failed { stamp, error } => {
                if stamp == state.probe_stamp {
                    state.busy = None;
                    state.error = Some(error);
                }
                Task::none()
            }
            Msg::NameInput(value) => {
                if let Some(c) = &mut state.configure {
                    c.name = value;
                }
                Task::none()
            }
            Msg::Toggle(index, on) => {
                if let Some(c) = &mut state.configure
                    && let Some(slot) = c.selected.get_mut(index)
                {
                    *slot = on;
                }
                Task::none()
            }
            Msg::SetAll(on) => {
                if let Some(c) = &mut state.configure {
                    c.selected.iter_mut().for_each(|s| *s = on);
                }
                Task::none()
            }
            Msg::ToggleAgent(index, on) => {
                if let Some(c) = &mut state.configure
                    && let Some(slot) = c.agents.get_mut(index)
                {
                    *slot = on;
                }
                Task::none()
            }
            Msg::Confirm => self.finish_add_project(),
        }
    }

    /// Ask for directory completions for what is in the path field now.
    ///
    /// The stamp is bumped per keystroke and checked on arrival, so a slow
    /// listing can't paint over what is being typed now. The remote half is
    /// debounced because each probe is an ssh round trip; the local half is a
    /// `read_dir` and answers immediately.
    fn complete_path(&mut self) -> Task<Event> {
        let Some(state) = &mut self.add_project else {
            return Task::none();
        };
        state.stamp += 1;
        let stamp = state.stamp;
        if !state.can_complete() {
            state.suggestions.clear();
            return Task::none();
        }
        let host = state.probe_host();
        let prefix = state.path.trim().to_string();
        let debounce = host.is_some();
        Task::perform(
            async move {
                if debounce {
                    tokio::time::sleep(SUGGEST_DEBOUNCE).await;
                }
                tokio::task::spawn_blocking(move || remote::fs::list_dirs(host.as_deref(), &prefix))
                    .await
                    .unwrap_or_default()
            },
            move |dirs| Event::AddProjectMsg(add_project::Msg::Suggestions { stamp, dirs }),
        )
    }

    /// Commit the Locate stage: reject a duplicate, then detect. The remote
    /// half verifies over ssh first (BatchMode, so it can never hang on an
    /// auth prompt) — `probe_remote` does that as its own first step.
    fn locate_project(&mut self) -> Task<Event> {
        let Some(state) = &self.add_project else {
            return Task::none();
        };
        if !state.can_locate() {
            return Task::none();
        }
        let dir = state.path.trim().trim_end_matches('/').to_string();
        let location = match state.probe_host() {
            Some(host) => ProjectLocation::Ssh {
                host,
                dir: dir.clone(),
            },
            // Canonicalize so `/srv/app/.` and a symlinked path can't open
            // the same project twice under two keys.
            None => ProjectLocation::Local(
                PathBuf::from(&dir)
                    .canonicalize()
                    .unwrap_or_else(|_| PathBuf::from(&dir)),
            ),
        };
        let key = location.key();

        // GTK silently drops a duplicate here, which reads as a dead button.
        // Say so instead. Resolved before re-borrowing the form.
        let duplicate = self
            .projects
            .iter()
            .find(|p| p.key() == key)
            .map(|p| p.name.clone());
        let Some(state) = &mut self.add_project else {
            return Task::none();
        };
        if let Some(name) = duplicate {
            state.error = Some(format!("Already open: {name}"));
            return Task::none();
        }
        state.probe_stamp += 1;
        let stamp = state.probe_stamp;

        match location.clone() {
            ProjectLocation::Local(path) => {
                if !path.is_dir() {
                    state.error = Some(format!("No such directory: {}", path.display()));
                    return Task::none();
                }
                // Local detection is a handful of stats on one directory —
                // the same call the startup path makes inline.
                let (name, stacks, config_loaded) = detect_for_add(&path);
                let found = add_project::Detected {
                    stamp,
                    key,
                    location,
                    name,
                    stacks,
                    config_loaded,
                };
                Task::done(Event::AddProjectMsg(add_project::Msg::Detected(Box::new(
                    found,
                ))))
            }
            ProjectLocation::Ssh { host, dir } => {
                state.busy = Some(format!("Connecting to {host}\u{2026}"));
                state.suggestions.clear();
                let probe_host = host.clone();
                Task::perform(
                    tokio::task::spawn_blocking(move || {
                        // conservative = false: the add flow offers everything
                        // detection can find, and persists the extras as
                        // custom commands so they survive the next launch.
                        remote::probe::probe_remote(&probe_host, &dir, false)
                    }),
                    move |joined| {
                        let msg = match joined {
                            Ok(Ok(probe)) => {
                                let name = probe
                                    .config
                                    .as_ref()
                                    .map(|c| c.project.name.clone())
                                    .unwrap_or_else(|| location.base_name());
                                let config_loaded = probe.config.is_some();
                                let stacks = match config_loaded {
                                    // An authored process list isn't a
                                    // detected stack — nothing to choose.
                                    true => Vec::new(),
                                    false => probe.stacks,
                                };
                                add_project::Msg::Detected(Box::new(add_project::Detected {
                                    stamp,
                                    key: key.clone(),
                                    location: location.clone(),
                                    name,
                                    stacks,
                                    config_loaded,
                                }))
                            }
                            Ok(Err(e)) => add_project::Msg::Failed {
                                stamp,
                                error: connect_hint(&host, &e),
                            },
                            Err(e) => add_project::Msg::Failed {
                                stamp,
                                error: e.to_string(),
                            },
                        };
                        Event::AddProjectMsg(msg)
                    },
                )
            }
        }
    }

    /// Commit the Configure stage — where the project actually joins the
    /// workspace.
    ///
    /// The persistence mirrors GTK's `finalize_project` exactly, and the two
    /// halves of it are not symmetric. A DESELECTED process is marked deleted
    /// so the loader keeps filtering it out. A SELECTED one usually needs
    /// nothing — `open_project` re-detects and finds it again — EXCEPT when
    /// it sits outside the conservative subset the startup loader re-detects,
    /// in which case it has no source to come back from and is persisted as a
    /// custom command instead.
    fn finish_add_project(&mut self) -> Task<Event> {
        // Only a named project leaves the form; the rest keeps it up.
        let named = |s: &mut add_project::State| {
            s.configure
                .as_ref()
                .is_some_and(|c| !c.name.trim().is_empty())
        };
        let Some(state) = self.add_project.take_if(named) else {
            return Task::none();
        };
        let Some(c) = &state.configure else {
            return Task::none();
        };
        let name = c.name.trim().to_string();
        let key = c.key.clone();
        let default_dir = c.location.dir_str();
        let conservative = detector::conservative_names(&c.stacks);

        self.place_new_project(&key);
        if name != c.detected_name {
            self.saved.set_name(&key, &name);
        }
        for (proc, keep) in c.flat().zip(c.selected.iter().copied()) {
            if !keep {
                self.saved.add_deleted_process(&key, &proc.name);
                continue;
            }
            if !c.config_loaded && !conservative.contains(&proc.name) {
                let mut pc = proc.clone();
                if pc.working_dir.is_none() {
                    pc.working_dir = Some(default_dir.clone());
                }
                self.saved.add_custom_command(&key, pc);
            }
        }
        // Agents persist the way the add-agent form saves one, named around
        // whatever detection brought (`claude`, then `claude-2`…). They
        // don't start — that stays the user's click, as for the commands.
        let mut taken: Vec<String> = c.flat().map(|p| p.name.clone()).collect();
        for (preset, _) in agents::AGENT_PRESETS
            .iter()
            .zip(&c.agents)
            .filter(|(_, on)| **on)
        {
            let name = agents::unique_agent_name(&taken, preset.slug);
            taken.push(name.clone());
            self.saved.add_custom_command(
                &key,
                ProcessConfig {
                    name,
                    command: preset.command.to_string(),
                    working_dir: None,
                    start_with_project: false,
                    auto_restart: false,
                    open_in_browser: false,
                    restart_when_changed: Vec::new(),
                    env: Default::default(),
                    category: ProcessCategory::Agent,
                    auto_named: true,
                    display_name: None,
                },
            );
        }
        self.saved.save();

        self.open_new_project(&key)
    }

    /// Give a project that was never here its place in the sidebar: just
    /// under the running ones, in both orders. `last_used` is what recent-first
    /// goes by (now = top of the stopped tier), the manual position is for
    /// recent-first off and for the machines this stamp never reaches.
    fn place_new_project(&mut self, key: &str) {
        let running: Vec<String> = self
            .projects
            .iter()
            .filter(|p| p.has_running())
            .map(|p| p.key())
            .collect();
        self.saved.add(key, &running);
        self.state.set_last_used(key, unix_now());
    }

    /// Open a project [`Self::place_new_project`] just placed and switch to
    /// it. `open_project` appends, so the card moves to its place here.
    fn open_new_project(&mut self, key: &str) -> Task<Event> {
        let task = self.open_project(key);
        self.active = self.projects.len() - 1;
        self.sort_projects();
        let git = self.poll_git_fetch();
        Task::batch([task, git])
    }

    /// Raise the Edit Project view for a card — GTK's dialog. Ready
    /// projects only: the union below needs the entries and the detection
    /// list the load produced.
    fn open_edit_project(&mut self, project: u64) -> Task<Event> {
        let Some(pidx) = self.project_index(project) else {
            return Task::none();
        };
        if !matches!(self.projects[pidx].phase, Phase::Ready) {
            return Task::none();
        }
        // The form writes into the project it names; raising it from
        // another card switches there first, as OpenAddCommand does.
        let switched = self.active != pidx;
        self.active = pidx;
        let p = &self.projects[pidx];
        let key = p.key();

        // Live detection for a local project, so commands added since load
        // appear (GTK's dialog behavior). A remote one opens on the probe's
        // list — a rerun is an ssh round trip — and `EditProjectDetected`
        // swaps the fresh one in underneath when it lands.
        let full: Vec<ProcessConfig> = match &p.location {
            ProjectLocation::Local(dir) => flatten_stacks(detector::detect_stacks(dir)),
            ProjectLocation::Ssh { .. } => p.detected_full.clone(),
        };
        let commands = self.edit_project_commands(pidx, full);
        let redetect = match &p.location {
            ProjectLocation::Ssh { host, dir } => Some((host.clone(), dir.clone())),
            ProjectLocation::Local(_) => None,
        };

        // Same epoch stride as the add forms: an icon fetch or listing in
        // flight when this form closes must not land in the next one.
        self.add_form_epoch += 1 << 32;
        // The SAVED value (a host ref for a remote pick), not the card's
        // path: Save writes it back, and a card showing a display-only
        // detection must not turn that into an entry.
        let icon = self.saved.get_icon(&key).cloned();
        self.schedule_ui = None;
        self.edit_project = Some(edit_project::State {
            project,
            name: p.name.clone(),
            key,
            remote: p.location.is_remote(),
            icon,
            // Browsing starts in the project's own directory, where its
            // images usually live; the trailing slash lists it on the
            // first keystroke.
            icon_path: format!("{}/", p.location.dir_str().trim_end_matches('/')),
            suggestions: Vec::new(),
            stamp: self.add_form_epoch,
            fetch_stamp: self.add_form_epoch,
            commands,
            busy: None,
            error: None,
        });
        self.add_command = None;
        self.add_ssh = None;
        self.add_project = None;
        // Symmetric with OpenSettings: a hidden Git view would keep its
        // 2 s (possibly ssh) poll running blind underneath.
        self.git_ui = None;
        let stamp = self.add_form_epoch;
        let redetect = match redetect {
            Some((host, dir)) => Task::perform(
                tokio::task::spawn_blocking(move || {
                    let _permit = remote::ssh_permit();
                    flatten_stacks(detector::detect_stacks_fs(&remote::fs::SshFs::new(
                        &host, &dir,
                    )))
                }),
                move |joined| Event::EditProjectDetected {
                    project,
                    stamp,
                    full: joined.unwrap_or_default(),
                },
            ),
            None => Task::none(),
        };
        let git = match switched {
            true => self.poll_git_fetch(),
            false => Task::none(),
        };
        Task::batch([redetect, git])
    }

    /// Edit Project's switch rows for a detection result: the load-time
    /// config list plus `full`, run through GTK's union.
    fn edit_project_commands(
        &self,
        pidx: usize,
        full: Vec<ProcessConfig>,
    ) -> Vec<edit_project::ToggleEntry> {
        let p = &self.projects[pidx];
        let key = p.key();
        let mut pool = p.detected_configs.clone();
        for config in full {
            if !pool.iter().any(|c| c.name == config.name) {
                pool.push(config);
            }
        }
        let active: Vec<ProcessConfig> = p.entries.iter().map(|e| e.config.clone()).collect();
        let deleted = self
            .saved
            .deleted_processes
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let custom = self
            .saved
            .get_custom_commands(&key)
            .cloned()
            .unwrap_or_default();
        edit_project::toggle_entries(&active, &deleted, &custom, &pool)
    }

    /// A remote project's fresh detection, back while its Edit Project form
    /// is still up: rebuild the rows, keeping whatever switches were flipped
    /// during the wait (by COMMAND, the rows' identity). An empty result is
    /// a failed round trip as far as the form can tell — the list it opened
    /// with beats blanking the Detected group.
    fn edit_project_detected(&mut self, project: u64, stamp: u64, full: Vec<ProcessConfig>) {
        let Some(pidx) = self.project_index(project) else {
            return;
        };
        if full.is_empty() {
            return;
        }
        self.projects[pidx].detected_full = full.clone();
        // Stamps stride 2^32 per form instance; the low half counts that
        // instance's keystrokes.
        let same_form =
            |s: &edit_project::State| s.project == project && s.stamp >> 32 == stamp >> 32;
        if !self.edit_project.as_ref().is_some_and(same_form) {
            return;
        }
        let mut commands = self.edit_project_commands(pidx, full);
        if let Some(state) = &mut self.edit_project {
            for entry in &mut commands {
                if let Some(old) = state
                    .commands
                    .iter()
                    .find(|o| o.config.command == entry.config.command)
                    && old.on != old.initial_on
                {
                    entry.on = old.on;
                }
            }
            state.commands = commands;
        }
    }

    fn update_edit_project(&mut self, msg: edit_project::Msg) -> Task<Event> {
        use edit_project::Msg;
        let Some(state) = &mut self.edit_project else {
            return Task::none();
        };
        match msg {
            Msg::Close => {
                self.edit_project = None;
                self.focus_selected_terminal()
            }
            Msg::NameInput(value) => {
                state.name = value;
                state.error = None;
                Task::none()
            }
            Msg::Toggle(index, on) => {
                if let Some(entry) = state.commands.get_mut(index) {
                    entry.on = on;
                }
                Task::none()
            }
            Msg::IconPathInput(value) => {
                state.icon_path = value;
                state.error = None;
                self.complete_icon_path()
            }
            Msg::IconSuggestions { stamp, paths } => {
                // Drop a listing whose keystroke has been superseded.
                if stamp == state.stamp {
                    state.suggestions = paths;
                }
                Task::none()
            }
            Msg::UseIconSuggestion(path) => {
                let descend = path.ends_with('/');
                state.icon_path = path;
                state.error = None;
                if descend {
                    // A directory lists one level deeper — the browser
                    // behavior, as in the add-project path field.
                    self.complete_icon_path()
                } else {
                    self.commit_icon_path()
                }
            }
            Msg::CommitIconPath => self.commit_icon_path(),
            Msg::IconAutoDetect => self.icon_auto_detect(),
            Msg::IconFetched { stamp, path } => {
                if stamp != state.fetch_stamp {
                    return Task::none();
                }
                state.busy = None;
                match path {
                    Some(local) => {
                        state.icon = Some(local);
                        state.error = None;
                    }
                    None => state.error = Some(String::from("No usable image found.")),
                }
                Task::none()
            }
            Msg::IconClear => {
                state.icon = None;
                Task::none()
            }
            Msg::CopyPath => {
                let id = state.project;
                match self.project_index(id) {
                    Some(pidx) => {
                        iced::clipboard::write(copyable_path(&self.projects[pidx].location))
                    }
                    None => Task::none(),
                }
            }
            Msg::OpenEditor => {
                let id = state.project;
                self.update(Event::OpenInEditor(id))
            }
            Msg::OpenTerminal => {
                // GTK's "Open Terminal Here" (Settings → Tools → Default
                // Terminal), shared launcher in core. GTK hides the button
                // for remote projects; here the terminal app opens an ssh
                // shell on the host instead, since the cwd is over there.
                let id = state.project;
                if let Some(pidx) = self.project_index(id) {
                    let location = self.projects[pidx].location.clone();
                    std::thread::spawn(move || {
                        tuxflow_core::util::terminal_app::open_terminal(&location)
                    });
                }
                Task::none()
            }
            Msg::Save => self.save_edit_project(),
            Msg::RemoveProject => {
                let id = state.project;
                self.update(Event::ConfirmRequest(ConfirmAction::RemoveProject(id)))
            }
        }
    }

    /// Ask for icon completions (directories to descend + image files) for
    /// what is in the Edit Project path field now — the add-project
    /// completion idiom over `list_icon_paths`, stamped and debounced the
    /// same way.
    fn complete_icon_path(&mut self) -> Task<Event> {
        let Some(state) = &mut self.edit_project else {
            return Task::none();
        };
        state.stamp += 1;
        let stamp = state.stamp;
        let prefix = state.icon_path.trim().to_string();
        let id = state.project;
        if !prefix.starts_with('/') {
            state.suggestions.clear();
            return Task::none();
        }
        let host = self
            .project_index(id)
            .and_then(|pidx| self.projects[pidx].location.host().map(String::from));
        let debounce = host.is_some();
        Task::perform(
            async move {
                if debounce {
                    tokio::time::sleep(SUGGEST_DEBOUNCE).await;
                }
                tokio::task::spawn_blocking(move || {
                    remote::fs::list_icon_paths(host.as_deref(), &prefix)
                })
                .await
                .unwrap_or_default()
            },
            move |paths| Event::EditProjectMsg(edit_project::Msg::IconSuggestions { stamp, paths }),
        )
    }

    /// Commit the icon field: a local path is checked and adopted as-is; a
    /// remote one is pulled into the icon cache on a worker first, so the
    /// preview has a file and Save stays synchronous (GTK's picker runs the
    /// same `cache_remote_icon` at pick time). What the form keeps is the
    /// host ref — the value projects.toml saves.
    fn commit_icon_path(&mut self) -> Task<Event> {
        let (id, key) = match &self.edit_project {
            Some(state) => (state.project, state.key.clone()),
            None => return Task::none(),
        };
        let host = self
            .project_index(id)
            .and_then(|pidx| self.projects[pidx].location.host().map(String::from));
        let Some(state) = &mut self.edit_project else {
            return Task::none();
        };
        let path = state.icon_path.trim().to_string();
        if !path.starts_with('/') || path.ends_with('/') {
            state.error = Some(String::from("Enter the absolute path of an image file."));
            return Task::none();
        }
        state.suggestions.clear();
        match host {
            None => {
                if std::path::Path::new(&path).is_file() {
                    state.icon = Some(path);
                    state.error = None;
                } else {
                    state.error = Some(format!("No such file: {path}"));
                }
                Task::none()
            }
            Some(host) => {
                state.fetch_stamp += 1;
                let stamp = state.fetch_stamp;
                state.busy = Some(format!("Fetching from {host}\u{2026}"));
                Task::perform(
                    tokio::task::spawn_blocking(move || {
                        // Own ssh permit, as the probe's fetch takes one.
                        let _permit = remote::ssh_permit();
                        remote::icon::cache_remote_icon(&host, &path, &key).map(|i| i.source)
                    }),
                    move |joined| {
                        Event::EditProjectMsg(edit_project::Msg::IconFetched {
                            stamp,
                            path: joined.ok().flatten(),
                        })
                    },
                )
            }
        }
    }

    /// The icon row's Auto-detect: a local project scans its own disk
    /// inline; a remote one reruns the probe's icon fetch on a worker —
    /// which GTK's dialog never offered remotely (its scan is local-only),
    /// the add-agent kind of deliberate improvement rather than a port.
    fn icon_auto_detect(&mut self) -> Task<Event> {
        let Some(id) = self.edit_project.as_ref().map(|s| s.project) else {
            return Task::none();
        };
        let Some(pidx) = self.project_index(id) else {
            return Task::none();
        };
        let location = self.projects[pidx].location.clone();
        let Some(state) = &mut self.edit_project else {
            return Task::none();
        };
        match location {
            ProjectLocation::Local(dir) => {
                match icon_detector::detect_icon(&dir) {
                    Some(found) => {
                        state.icon = Some(found);
                        state.error = None;
                    }
                    None => state.error = Some(String::from("No icon found in the project.")),
                }
                Task::none()
            }
            ProjectLocation::Ssh { host, dir } => {
                state.fetch_stamp += 1;
                let stamp = state.fetch_stamp;
                state.busy = Some(format!("Looking for an icon on {host}\u{2026}"));
                Task::perform(
                    tokio::task::spawn_blocking(move || {
                        let _permit = remote::ssh_permit();
                        remote::icon::fetch_remote_icon(&host, &dir).map(|i| i.source)
                    }),
                    move |joined| {
                        Event::EditProjectMsg(edit_project::Msg::IconFetched {
                            stamp,
                            path: joined.ok().flatten(),
                        })
                    },
                )
            }
        }
    }

    /// Apply the Edit Project form — GTK's `EditProjectResult` handler in
    /// `project_list.rs`, in iced terms: rename, icon, then the command
    /// toggles.
    fn save_edit_project(&mut self) -> Task<Event> {
        let Some(state) = self.edit_project.take() else {
            return Task::none();
        };
        let Some(pidx) = self.project_index(state.project) else {
            return Task::none();
        };
        let name = state.name.trim().to_string();
        if name.is_empty() {
            // Refuse but KEEP the form, the add-command idiom: taking it
            // down with everything set is worse than a red line.
            let mut state = state;
            state.error = Some(String::from("A name is required."));
            self.edit_project = Some(state);
            return Task::none();
        }
        let key = self.projects[pidx].key();

        // Rename only when it happened — writing an unchanged name would
        // pin a detected name as an override, and a later tuxflow.toml
        // edit would then never show (the add flow's detected_name rule).
        if name != self.projects[pidx].name {
            self.projects[pidx].name = name.clone();
            self.saved.set_name(&key, &name);
        }

        // The icon pick, mirrored into the card the way the load resolves
        // it. `set_icon(None)` clears the entry — Reset to Initials.
        self.saved.set_icon(&key, state.icon.clone());
        self.projects[pidx].icon = state
            .icon
            .as_deref()
            .and_then(|v| remote::icon::local_path(v, &key))
            .filter(|p| p.is_file());

        // Disables first, GTK's order — each is the full deletion the
        // context menu's Delete Command performs (stop, drop the custom
        // copy, record the deletion, remove the entry), found by NAME:
        // every removal shifts the indices under the rest.
        let (enabled, disabled) = edit_project::diff(&state.commands);
        for gone in &disabled {
            if let Some(index) = self.projects[pidx]
                .entries
                .iter()
                .position(|e| &e.config.name == gone)
            {
                self.delete_process(pidx, index);
            }
        }

        // Enables: unmark the deletion, persist as the custom command that
        // overrides same-named detection on every future load (GTK saves
        // every enable), and join the sidebar pal().stopped — enabling is not
        // starting. The form lists by COMMAND, so an enabled row may carry
        // a name the project already uses for something else (the
        // detected `deploy` script beside a custom `deploy` that runs
        // `make deploy`); it takes the next free one (`deploy-2`) — names
        // stay unique, and the row is not silently dropped as it was.
        let default_dir = self.projects[pidx].location.dir_str();
        for mut config in enabled {
            let taken: Vec<String> = self.projects[pidx]
                .entries
                .iter()
                .map(|e| e.config.name.clone())
                .collect();
            let name = agents::unique_agent_name(&taken, &config.name);
            if name == config.name {
                self.saved.unmark_process_deleted(&key, &name);
            }
            config.name = name;
            if config.working_dir.is_none() {
                config.working_dir = Some(default_dir.clone());
            }
            self.saved.add_custom_command(&key, config.clone());
            self.projects[pidx].entries.push(ProcessEntry::new(config));
        }
        self.focus_selected_terminal()
    }

    fn update_git_view(&mut self, msg: git_view::Msg) -> Task<Event> {
        use git_view::Msg;
        match msg {
            Msg::Close => {
                self.git_ui = None;
                self.focus_selected_terminal()
            }
            Msg::Refresh => Task::batch([self.git_load_files(), self.git_refresh_sync(true)]),
            Msg::SelectFile(index) => {
                let Some(state) = &mut self.git_ui else {
                    return Task::none();
                };
                state.selected = Some(index);
                self.git_load_diff()
            }
            Msg::MessageAction(action) => {
                if let Some(state) = &mut self.git_ui {
                    state.message.perform(action);
                }
                Task::none()
            }
            Msg::Commit => self.git_run(git_view::Busy::Commit),
            Msg::Push => self.git_run(git_view::Busy::Push),
            Msg::Pull => self.git_run(git_view::Busy::Pull),
            Msg::DismissError => {
                if let Some(state) = &mut self.git_ui {
                    state.error = None;
                }
                Task::none()
            }
            Msg::Tick(stamp) => {
                let Some(state) = &self.git_ui else {
                    return Task::none();
                };
                // A stale chain from a previous open: let it die.
                if state.stamp != stamp {
                    return Task::none();
                }
                let ticks = state.ticks;
                if let Some(state) = &mut self.git_ui {
                    state.ticks = ticks.wrapping_add(1);
                }
                let next = Task::perform(tokio::time::sleep(Duration::from_secs(2)), move |_| {
                    Event::GitMsg(Msg::Tick(stamp))
                });
                Task::batch([self.git_refresh_sync(ticks % 15 == 0), next])
            }
            Msg::Files { generation, files } => {
                let Some(state) = &mut self.git_ui else {
                    return Task::none();
                };
                if state.generation != generation {
                    return Task::none();
                }
                state.loading = false;
                // Hold the selection on the same PATH, not the same index:
                // a file leaving the list above the selected one would
                // otherwise silently move the selection onto its neighbour.
                let held = state.selected_file().map(|f| f.path.clone());
                state.files = files;
                state.selected = held
                    .and_then(|path| state.files.iter().position(|f| f.path == path))
                    .or(if state.files.is_empty() {
                        None
                    } else {
                        Some(0)
                    });
                self.git_load_diff()
            }
            Msg::Diff {
                generation,
                path,
                diff,
            } => {
                // Generation gates cross-reload staleness (same file, older
                // content); the path gates same-generation staleness (two
                // quick clicks — SelectFile shares the list's generation).
                // A dropped arrival leaves diff_loading alone: whichever
                // newer load superseded this one is still on its way.
                if let Some(state) = &mut self.git_ui
                    && state.generation == generation
                    && state.selected_file().map(|f| f.path.as_str()) == Some(path.as_str())
                {
                    state.diff_loading = false;
                    state.diff = Some(*diff);
                }
                Task::none()
            }
            Msg::Sync {
                generation,
                ahead,
                behind,
                branch,
                hash,
            } => {
                let Some(state) = &mut self.git_ui else {
                    return Task::none();
                };
                if state.generation != generation {
                    return Task::none();
                }
                // A write action owns its own counter until it reports —
                // repainting the pre-push number over a push in flight
                // reads as "the push did nothing".
                if state.busy.is_none() {
                    state.ahead = ahead;
                    state.behind = behind;
                }
                if branch.is_some() {
                    state.branch = branch;
                }
                let changed = state.last_hash != 0 && state.last_hash != hash;
                state.last_hash = hash;
                if changed {
                    self.git_load_files()
                } else {
                    Task::none()
                }
            }
            Msg::Done { action, result } => {
                let Some(state) = &mut self.git_ui else {
                    return Task::none();
                };
                // Gate on the busy flag, not the generation: only one write
                // action is ever in flight, so "the action I'm waiting for"
                // is the exact question — while a generation gate let ANY
                // list reload (Refresh, or a mid-commit hash change on the
                // 2 s tick) orphan `busy` and wedge the view in "Pushing…"
                // with every button disabled. A Done surviving from a
                // closed-and-reopened view finds busy == None and drops.
                if state.busy != Some(action) {
                    return Task::none();
                }
                state.busy = None;
                match result {
                    Ok(()) => {
                        if action == git_view::Busy::Push {
                            // Pushing is the last step of the commit
                            // flow: the work is on the remote, so the
                            // view has nothing left to show. Close it
                            // and return to the terminal; the status
                            // bar still needs its numbers updated.
                            self.git_ui = None;
                            return Task::batch([self.focus_selected_terminal(), self.poll_git()]);
                        }
                        if action == git_view::Busy::Commit {
                            state.message = iced::widget::text_editor::Content::new();
                        }
                        // The counters and the file list both moved; a
                        // fetch isn't needed since we just talked to the
                        // remote ourselves.
                        Task::batch([
                            self.git_load_files(),
                            self.git_refresh_sync(false),
                            // The status bar's chip is showing the numbers
                            // from before this action.
                            self.poll_git(),
                        ])
                    }
                    Err(detail) => {
                        state.error = Some((action.failure_heading().to_string(), detail));
                        Task::none()
                    }
                }
            }
        }
    }

    /// Move the selected process within its project and persist the order
    /// — the keyboard stand-in for GTK's sidebar drag-and-drop.
    fn move_selected(&mut self, delta: i32) -> Task<Event> {
        let Some(project) = self.projects.get_mut(self.active) else {
            return Task::none();
        };
        let from = project.selected;
        let to = from as i32 + delta;
        if to < 0 || to as usize >= project.entries.len() {
            return Task::none();
        }
        project.entries.swap(from, to as usize);
        project.selected = to as usize;
        self.persist_process_order(self.active);
        Task::none()
    }

    /// Write the project's live entry order as its saved `process_order`
    /// — GTK's `save_process_order`, the one place the flat list is
    /// built. Every caller has just changed what the order MEANS: a move
    /// changed positions, a rename changed a name the saved list is keyed
    /// by (a project with no saved order gets one here, or the renamed
    /// process — a custom command now — appends after detection on the
    /// next load).
    fn persist_process_order(&mut self, pidx: usize) {
        let project = &self.projects[pidx];
        let key = project.key();
        let order: Vec<String> = project
            .entries
            .iter()
            .map(|e| e.config.name.clone())
            .collect();
        self.saved.set_process_order(&key, order);
    }

    /// Whether the live drag may drop on `target` — GTK's two DropTargets:
    /// a project lands on another project's HEADER (the target sits on
    /// `header_row`, so a card's process rows accept nothing), a process on
    /// another row of the SAME project and category section.
    fn drop_allowed(&self, target: (u64, Option<usize>)) -> bool {
        let Some(drag) = &self.drag else {
            return false;
        };
        match (drag.source, target) {
            ((src, None), (tgt, None)) => src != tgt && self.project_drop_sticks(src, tgt),
            ((sp, Some(si)), (tp, Some(ti))) => {
                sp == tp
                    && si != ti
                    && self.project_index(sp).is_some_and(|pidx| {
                        let entries = &self.projects[pidx].entries;
                        entries
                            .get(si)
                            .zip(entries.get(ti))
                            .is_some_and(|(a, b)| a.config.category == b.config.category)
                    })
            }
            _ => false,
        }
    }

    /// Whether a project dropped on another would stay where it lands.
    /// Recent-first owns the order except INSIDE the running tier, whose
    /// start order a drag may rearrange (`move_running_project`); a stopped
    /// card on either end would be sorted straight back, so no indicator
    /// offers that drop.
    fn project_drop_sticks(&self, src: u64, tgt: u64) -> bool {
        if !self.settings.sidebar.recent_first {
            return true;
        }
        let running = |id| {
            self.project_index(id)
                .is_some_and(|i| self.projects[i].has_running())
        };
        running(src) && running(tgt)
    }

    /// The drop: dispatch on what was dragged (legality was settled while
    /// aiming — see `drop_allowed`).
    fn drop(&mut self, source: (u64, Option<usize>), target: (u64, Option<usize>), before: bool) {
        match (source, target) {
            ((src, None), (tgt, None)) => self.move_project(src, tgt, before),
            ((sp, Some(si)), (tp, Some(ti))) if sp == tp => {
                if let Some(pidx) = self.project_index(sp) {
                    self.move_process(pidx, si, ti, before);
                }
            }
            _ => {}
        }
    }

    /// A project drop. With recent-first off the MANUAL order moves
    /// (`saved.directories`, GTK's `Workspace::reorder_project`). With it
    /// on the manual order is left alone — a move there would show nothing
    /// now and surprise later — and the drop rearranges the running tier
    /// instead (`drop_allowed` admits no other drop then).
    fn move_project(&mut self, src: u64, tgt: u64, before: bool) {
        let key_of = |id| self.project_index(id).map(|i| self.projects[i].key());
        let (Some(src_key), Some(tgt_key)) = (key_of(src), key_of(tgt)) else {
            return;
        };
        let recent = self.settings.sidebar.recent_first;
        let mut order = match recent {
            true => self.running_keys(),
            false => self.saved.directories.clone(),
        };
        let (Some(s), Some(t)) = (
            order.iter().position(|k| k == &src_key),
            order.iter().position(|k| k == &tgt_key),
        ) else {
            return;
        };
        let Some(dst) = dnd::drop_index(s, t, before) else {
            return;
        };
        let slot = self
            .shown_projects()
            .iter()
            .position(|&i| self.projects[i].id == tgt);
        if recent {
            // The tier is sorted by start stamp, so the stamps are the
            // order: hand the same ones out again in the dropped order.
            // They live in state.toml — this arrangement is this machine's
            // and lasts until a project stops (its next start appends).
            let stamps = order.iter().map(|k| self.state.get_last_used(k)).collect();
            dnd::reorder(&mut order, s, dst);
            for (key, stamp) in order.iter().zip(strictly_ascending(stamps)) {
                self.state.set_last_used(key, stamp);
            }
        } else {
            dnd::reorder(&mut order, s, dst);
            self.saved.reorder_to_match(&order);
        }
        self.sort_projects();
        // The pointer stays on the target header's TREE position through
        // the drop, and iced carries a mouse_area's hover state by
        // position: the header drawn there now — whichever card the new
        // order put at that slot — inherits "hovered" without an enter ever
        // firing, while the old target keeps wearing the cluster wherever
        // it went. Reconcile by position. A header whose bounds changed
        // re-evaluates on its own (mouse_area re-checks on a bounds
        // change), so this only has to be right where nothing moved.
        if let Some(k) = slot
            && let Some(&pidx) = self.shown_projects().get(k)
        {
            self.hovered_row = Some((self.projects[pidx].id, None));
        }
    }

    /// GTK's process drop — `reorder_process` + `save_process_order` — plus
    /// the index-keyed state that has to follow the rows: the selection and
    /// an open edit form. The hovered row needs nothing: the pointer stays
    /// on the target's slot, and whatever the move put there now holds the
    /// target's old index (pinned in dnd's tests). The two timers that used
    /// to carry indices are keyed by terminal instead.
    fn move_process(&mut self, pidx: usize, src: usize, tgt: usize, before: bool) {
        let Some(dst) = dnd::drop_index(src, tgt, before) else {
            return;
        };
        let project = &mut self.projects[pidx];
        if src >= project.entries.len() || tgt >= project.entries.len() {
            return;
        }
        dnd::reorder(&mut project.entries, src, dst);
        project.selected = dnd::remap(project.selected, src, dst);
        let project_id = project.id;
        if let Some(form) = &mut self.add_command
            && let Some((id, index)) = form.editing
            && id == project_id
        {
            form.editing = Some((id, dnd::remap(index, src, dst)));
        }
        self.persist_process_order(pidx);
    }

    fn entry_for_term(&self, term_id: u64) -> Option<(usize, usize)> {
        for (pidx, project) in self.projects.iter().enumerate() {
            if let Some(eidx) = project
                .entries
                .iter()
                .position(|e| e.term_id == Some(term_id))
            {
                return Some((pidx, eidx));
            }
        }
        None
    }

    /// Feed the scanner (remote output arrives hard-wrapped at pane width),
    /// keep a forward alive for every local port it has seen, and let
    /// auto-open react to the new badge.
    fn rescan_ports(&mut self, pidx: usize, index: usize) -> Task<Event> {
        let project = &mut self.projects[pidx];
        // GTK's skip_port_detection: agent and ssh terminals are prose
        // surfaces, never scanned — a URL the model *mentions* is not an
        // address this process serves.
        if !port_detector::scans_ports(&project.entries[index].config.category) {
            return Task::none();
        }
        let Some(term) = project.entries[index].terminal.as_ref() else {
            return Task::none();
        };
        let name = project.entries[index].config.name.clone();
        let dump = visible_text(term);
        if project.location.is_remote() {
            let cols = term.backend().renderable_content().terminal_size.columns();
            project.ports.scan_output_wrapped(&name, &dump, cols);
        } else {
            project.ports.scan_output(&name, &dump);
        }

        if let Some(tunnels) = &mut project.tunnels {
            for port in project.ports.all_local_ports(&name) {
                if let Some(local) = tunnels.ensure(port) {
                    project.port_map.insert(port, local);
                }
            }
        }
        self.maybe_auto_open(pidx, index)
    }

    /// The one-shot browser open. A final badge arms a short quiet timer
    /// that every later output batch re-arms, so the open lands after the
    /// run has stopped announcing servers; a provisional-only badge gets
    /// the longer grace once. When the timer fires, `AutoOpenDue` probes
    /// the ports before opening. Both stop deferring at `AUTO_OPEN_CAP`.
    fn maybe_auto_open(&mut self, pidx: usize, index: usize) -> Task<Event> {
        let project = &self.projects[pidx];
        let entry = &project.entries[index];
        let name = entry.config.name.clone();
        if !entry.pending_auto_open || !project.ports.has_port(&name) {
            return Task::none();
        }
        let Some(term) = entry.term_id else {
            return Task::none();
        };
        let badge_final = project.ports.badge_final(&name);
        let entry = &mut self.projects[pidx].entries[index];
        let since = *entry.auto_open_since.get_or_insert_with(Instant::now);
        let delay = if badge_final {
            if entry.auto_open_armed && since.elapsed() >= AUTO_OPEN_CAP {
                return Task::none();
            }
            AUTO_OPEN_QUIET
        } else {
            if entry.auto_open_armed {
                return Task::none();
            }
            AUTO_OPEN_GRACE
        };
        entry.auto_open_armed = true;
        entry.auto_open_epoch += 1;
        let epoch = entry.auto_open_epoch;
        let generation = entry.restart_generation;
        Task::perform(tokio::time::sleep(delay), move |_| Event::AutoOpenDue {
            term,
            generation,
            epoch,
        })
    }

    /// The entry an auto-open timer or probe was scheduled for, if that
    /// run is still the one on the pane and no later output re-armed it.
    fn auto_open_target(&self, term: u64, generation: u64, epoch: u64) -> Option<(usize, usize)> {
        let (pidx, index) = self.entry_for_term(term)?;
        let entry = self.projects[pidx].entries.get(index)?;
        (entry.restart_generation == generation
            && entry.auto_open_epoch == epoch
            && entry.pending_auto_open)
            .then_some((pidx, index))
    }

    /// The quiet period is over: check that every port the run serves
    /// actually accepts a connection before opening the page. A remote run
    /// asks the host first — the local end of an `ssh -L` forward accepts
    /// whether or not anything listens behind it, so knocking on it alone
    /// proves nothing, and a Vite that `php artisan dev` never printed
    /// would not be on the list at all.
    fn auto_open_probe(&mut self, term: u64, generation: u64, epoch: u64) -> Task<Event> {
        let Some((pidx, index)) = self.auto_open_target(term, generation, epoch) else {
            return Task::none();
        };
        let project = &self.projects[pidx];
        let entry = &project.entries[index];
        if !project.ports.has_port(&entry.config.name) {
            return Task::none();
        }
        if let (Some(host), Some(session)) = (project.location.host(), entry.remote_session.clone())
        {
            let host = host.to_string();
            return Task::perform(
                tokio::task::spawn_blocking(move || remote::ports::run_listeners(&host, &session)),
                move |joined| Event::AutoOpenHostProbed {
                    term,
                    generation,
                    epoch,
                    listeners: joined.ok().flatten(),
                },
            );
        }
        self.auto_open_knock(pidx, index, term, generation, epoch, &[])
    }

    /// The host has spoken for a remote run: forward what it listens on,
    /// hold while its Vite is still starting, then knock on the forwards.
    fn auto_open_host_probed(
        &mut self,
        term: u64,
        generation: u64,
        epoch: u64,
        listeners: Option<remote::ports::RunListeners>,
    ) -> Task<Event> {
        let Some((pidx, index)) = self.auto_open_target(term, generation, epoch) else {
            return Task::none();
        };
        let Some(listeners) = listeners else {
            return self.auto_open_knock(pidx, index, term, generation, epoch, &[]);
        };
        if let Some(session) = self.projects[pidx].entries[index].remote_session.clone() {
            self.projects[pidx].forward_exact(&session, &listeners.ports);
        }
        if listeners.vite_starting {
            log::info!("auto-open: Vite has not bound yet");
            return Task::done(Event::AutoOpenProbed {
                term,
                generation,
                epoch,
                ready: false,
            });
        }
        self.auto_open_knock(pidx, index, term, generation, epoch, &listeners.ports)
    }

    /// Knock on every port the page needs from this machine: what the run
    /// printed plus `served` (remote ports the host saw it listen on). On a
    /// remote project that is the local ends of the forwards, which proves
    /// the forward is up — ssh binds it only after its own handshake.
    fn auto_open_knock(
        &self,
        pidx: usize,
        index: usize,
        term: u64,
        generation: u64,
        epoch: u64,
        served: &[u16],
    ) -> Task<Event> {
        let project = &self.projects[pidx];
        let ports = auto_open_probe_ports(project, &project.entries[index].config.name, served);
        Task::perform(ports_answer(ports), move |ready| Event::AutoOpenProbed {
            term,
            generation,
            epoch,
            ready,
        })
    }

    /// Dispatch a matched app shortcut.
    fn apply_action(&mut self, action: AppAction) -> Task<Event> {
        match action {
            // The widget's own Copy ran first at this chord and never
            // captures; this covers the pane where it had no selection —
            // on a remote project the selection the user SEES is tmux's
            // (`explicit_remote_copy` checks both).
            AppAction::Copy => self.explicit_remote_copy(),
            // Reaching here means the widget's Paste found no text — the
            // clipboard holds an image (or nothing).
            AppAction::Paste => self.paste_image(),
            AppAction::TerminalSearch => {
                self.search_open = true;
                iced::widget::operation::focus(self.search_input.clone())
            }
            AppAction::CommandPalette => self.open_palette_with(""),
            // GTK's `show_with_text`: the palette opened on a query that
            // narrows it to one tier — the New rows, or the Switch rows.
            AppAction::AddNew => self.open_palette_with("New "),
            AppAction::QuickJump => self.open_palette_with("Switch "),
            AppAction::FocusSidebar => self.set_sidebar(true),
            AppAction::FocusTerminal => {
                if self.palette_open {
                    self.close_palette()
                } else {
                    self.focus_selected_terminal()
                }
            }
            AppAction::ClearOutput => self.update(Event::ClearTerminal),
            AppAction::ToggleProcess => match self.selected_target() {
                Some((project, index)) => self.update(Event::ToggleProcessAt { project, index }),
                None => Task::none(),
            },
            AppAction::RestartProcess => match self.selected_target() {
                Some((project, index)) => self.update(Event::Restart { project, index }),
                None => Task::none(),
            },
            AppAction::PrevProcess => self.step_process(-1),
            AppAction::NextProcess => self.step_process(1),
            AppAction::PrevProject => self.step_project(-1),
            AppAction::NextProject => self.step_project(1),
            AppAction::NewTerminal => match self.projects.get(self.active) {
                Some(_) => self.add_terminal(self.active),
                None => Task::none(),
            },
            AppAction::CloseProcess => self.close_selected_process(),
            AppAction::FontIncrease => self.change_font(1.0),
            AppAction::FontDecrease => self.change_font(-1.0),
            AppAction::MoveProcessUp => self.move_selected(-1),
            AppAction::MoveProcessDown => self.move_selected(1),
            AppAction::Settings => {
                self.schedule_ui = None;
                self.settings_ui = Some(settings_ui::State::new(&self.settings));
                Task::none()
            }
            AppAction::ToggleSidebar => self.set_sidebar(!self.sidebar_visible),
            AppAction::Schedule => self.update(Event::ToggleSchedule),
            AppAction::FilterSidebar => self.toggle_filter(),
            AppAction::SelectProcessN(n) => {
                // Routed through SelectProcess rather than assigning here:
                // crossing to another project has to refresh the git chip,
                // and that rule belongs in one place.
                match self.switch_targets().get(n as usize - 1) {
                    Some(&(pidx, index)) => {
                        let project = self.projects[pidx].id;
                        self.update(Event::SelectProcess { project, index })
                    }
                    None => Task::none(),
                }
            }
            AppAction::SelectProjectN(n) => self.activate_project(n as usize - 1),
        }
    }

    /// Make project `idx` the active one — the Alt+N switcher and the
    /// palette's GO TO rows: a switch re-polls git for the new card.
    fn activate_project(&mut self, idx: usize) -> Task<Event> {
        if idx < self.projects.len() && idx != self.active {
            self.active = idx;
            let git = self.poll_git_fetch();
            return Task::batch([self.focus_selected_terminal(), git]);
        }
        Task::none()
    }

    /// (project id, entry index) of the selected process, for the chords
    /// that act on the selection.
    fn selected_target(&self) -> Option<(u64, usize)> {
        let project = self.active_project()?;
        project
            .entries
            .get(project.selected)
            .map(|_| (project.id, project.selected))
    }

    /// Flip the sidebar and start its glide. A no-op when it is already
    /// there OR already heading there — a rail button that reopens a
    /// mid-expand sidebar must not restart the ramp and snap it back.
    fn set_sidebar(&mut self, visible: bool) -> Task<Event> {
        if self.sidebar_visible == visible {
            return Task::none();
        }
        // Toggled mid-glide, the new ramp picks up where this one stands:
        // reversed, the eased position `f` becomes `1 - f`, whichever way
        // it was going (the two cases work out the same).
        let resume = if self.sidebar_anim.settled() {
            0.0
        } else {
            1.0 - self.sidebar_anim.eased()
        };
        self.sidebar_visible = visible;
        let generation = self.sidebar_anim.restart_at(resume);
        Task::perform(tokio::time::sleep(FRAME), move |_| {
            Event::SidebarTick(generation)
        })
    }

    /// GTK's search toggle: opening focuses the entry, closing clears the
    /// query (the sidebar un-narrows) and hands focus back to the terminal.
    fn toggle_filter(&mut self) -> Task<Event> {
        self.filter_open = !self.filter_open;
        if self.filter_open {
            // The entry lives in the sidebar — filtering a collapsed
            // sidebar reopens it (rail button / Ctrl+F while hidden).
            let open = self.set_sidebar(true);
            Task::batch([
                open,
                iced::widget::operation::focus(self.filter_input.clone()),
            ])
        } else {
            self.filter_query.clear();
            self.focus_selected_terminal()
        }
    }

    fn step_process(&mut self, delta: i32) -> Task<Event> {
        let Some(project) = self.projects.get_mut(self.active) else {
            return Task::none();
        };
        let n = project.entries.len();
        if n == 0 {
            return Task::none();
        }
        project.selected = ((project.selected as i32 + delta).rem_euclid(n as i32)) as usize;
        self.focus_selected_terminal()
    }

    fn step_project(&mut self, delta: i32) -> Task<Event> {
        let n = self.projects.len();
        if n == 0 {
            return Task::none();
        }
        self.active = ((self.active as i32 + delta).rem_euclid(n as i32)) as usize;
        let git = self.poll_git_fetch();
        Task::batch([self.focus_selected_terminal(), git])
    }

    /// Close = GTK's "Close Agent/Terminal": ad-hoc terminals disappear,
    /// anything else just stops.
    fn close_selected_process(&mut self) -> Task<Event> {
        let Some(project) = self.projects.get(self.active) else {
            return Task::none();
        };
        let (pidx, index) = (self.active, project.selected);
        if self.projects[pidx].entries.get(index).is_none() {
            return Task::none();
        }
        // A throwaway's stop marks it for the sweep.
        self.stop(pidx, index);
        Task::none()
    }

    /// The terminal font per current settings. `Font::with_name` wants
    /// `&'static str`; family changes are rare, so leaking one small
    /// string per change is the accepted iced idiom.
    fn term_font(&self) -> iced_term::settings::FontSettings {
        let a = &self.settings.appearance;
        let saved = fonts::saved_family(fonts::TERMINAL, &a.font_family);
        let family = if saved.eq_ignore_ascii_case(fonts::SYSTEM_MONOSPACE) {
            iced::font::Family::Monospace
        } else {
            iced::font::Family::Name(Box::leak(saved.to_string().into_boxed_str()))
        };
        iced_term::settings::FontSettings {
            size: (a.font_size as f32).clamp(6.0, 32.0),
            // GTK's line_height 1.0 is "normal"; iced_term's normal is a
            // 1.3 scale factor — map proportionally.
            scale_factor: ((a.line_height as f32) * 1.3).clamp(1.0, 2.6),
            font_type: iced::Font {
                family,
                weight: font_weight(a.font_weight),
                ..iced::Font::MONOSPACE
            },
            // Fork patch 26: both were saved and read by nobody.
            bold_weight: font_weight(a.bold_font_weight),
            letter_spacing: (a.letter_spacing as f32).clamp(-2.0, 10.0),
        }
    }

    /// Push the current font settings into every live terminal.
    fn broadcast_font(&mut self) {
        let font = self.term_font();
        for project in &mut self.projects {
            for entry in &mut project.entries {
                if let Some(term) = entry.terminal.as_mut() {
                    term.handle(iced_term::Command::ChangeFont(font.clone()));
                }
            }
        }
    }

    /// Push the current terminal color scheme into every live terminal.
    fn broadcast_theme(&mut self) {
        let name = self.settings.appearance.terminal_theme.clone();
        for project in &mut self.projects {
            for entry in &mut project.entries {
                if let Some(term) = entry.terminal.as_mut() {
                    term.handle(iced_term::Command::ChangeTheme(Box::new(
                        theme::terminal_palette(&name),
                    )));
                }
            }
        }
    }

    /// Ctrl+= / Ctrl+- — persisted, so the size survives a relaunch (the
    /// GTK app saves it from its settings dialog the same way).
    fn change_font(&mut self, delta: f32) -> Task<Event> {
        let a = &mut self.settings.appearance;
        a.font_size = ((a.font_size as f32 + delta).clamp(8.0, 32.0)) as u32;
        self.settings.save();
        self.broadcast_font();
        Task::none()
    }

    /// Route a search command to the active selected terminal and record
    /// whether it found anything (the bar shows "no match").
    fn send_search(&mut self, cmd: BackendCommand) {
        let Some(project) = self.projects.get_mut(self.active) else {
            return;
        };
        let selected = project.selected;
        if let Some(term) = project
            .entries
            .get_mut(selected)
            .and_then(|e| e.terminal.as_mut())
        {
            let action = term.handle(iced_term::Command::ProxyToBackend(cmd));
            if let iced_term::actions::Action::SearchResult(found) = action {
                self.search_hit = Some(found);
            }
        }
    }

    fn focus_selected_terminal(&self) -> Task<Event> {
        match self
            .projects
            .get(self.active)
            .and_then(|p| p.entries.get(p.selected))
            .and_then(|e| e.terminal.as_ref())
        {
            Some(term) => TerminalView::focus(term.widget_id().clone()),
            None => Task::none(),
        }
    }

    /// Open the palette on `prefill` — GTK's `show_with_text`: the query
    /// is set and the cursor lands at its end (iced's focus moves it
    /// there), so the user keeps typing to narrow the tier it selected.
    fn open_palette_with(&mut self, prefill: &str) -> Task<Event> {
        self.palette_open = true;
        self.palette_query = prefill.to_string();
        self.palette_index = 0;
        Task::batch([
            iced::widget::operation::focus(self.palette_input.clone()),
            self.palette_snap(),
        ])
    }

    /// Take the palette down without moving focus — for the rows that go
    /// on to raise a form, whose own focus must not race the terminal's.
    fn dismiss_palette(&mut self) {
        self.palette_open = false;
        self.palette_query.clear();
        self.palette_index = 0;
    }

    fn close_palette(&mut self) -> Task<Event> {
        self.dismiss_palette();
        self.focus_selected_terminal()
    }

    /// Keep the highlighted row in view. A relative offset of i/(n-1)
    /// places row i inside the viewport whatever the row height: the
    /// viewport top moves i/(n-1) of the way through the overflow while
    /// the row sits i/(n-1) of the way through the content, so the two
    /// never separate by more than the viewport minus a row.
    fn palette_snap(&self) -> Task<Event> {
        let n = self.palette_matches().len();
        let y = match n {
            0 | 1 => 0.0,
            _ => self.palette_index as f32 / (n - 1) as f32,
        };
        iced::widget::operation::snap_to(
            self.palette_scroll.clone(),
            scrollable::RelativeOffset { x: 0.0, y },
        )
    }

    /// Run a picked palette row. Process and project rows hand focus
    /// back to the terminal; the New rows raise a form instead, and the
    /// form's focus must not be fought over.
    fn activate_palette(&mut self, entry: PaletteEntry) -> Task<Event> {
        match entry {
            PaletteEntry::Process { project, index } => {
                let close = self.close_palette();
                let select = self.update(Event::SelectProcess { project, index });
                Task::batch([close, select])
            }
            PaletteEntry::Project(id) => {
                let close = self.close_palette();
                let select = match self.project_index(id) {
                    Some(idx) => self.activate_project(idx),
                    None => Task::none(),
                };
                Task::batch([close, select])
            }
            PaletteEntry::Action(action) => {
                self.dismiss_palette();
                // The per-project rows are only listed while a project is
                // open (`palette_rows`), so `active` is Some for them.
                let active = self.active_project().map(|p| p.id);
                match (action, active) {
                    (PaletteAction::NewAgent(preset), Some(project)) => {
                        let open = self.update(Event::OpenAddCommand {
                            project,
                            agent: true,
                        });
                        let pick = self.update(Event::AgentPreset(preset));
                        Task::batch([open, pick])
                    }
                    (PaletteAction::NewCustomAgent, Some(project)) => {
                        self.update(Event::OpenAddCommand {
                            project,
                            agent: true,
                        })
                    }
                    (PaletteAction::NewCommand, Some(project)) => {
                        self.update(Event::OpenAddCommand {
                            project,
                            agent: false,
                        })
                    }
                    (PaletteAction::NewTerminal, Some(project)) => {
                        self.update(Event::AddTerminal(project))
                    }
                    (PaletteAction::NewSsh, Some(project)) => {
                        self.update(Event::OpenAddSsh(project))
                    }
                    (PaletteAction::NewProject(kind), _) => {
                        let open = self.update(Event::OpenAddProject);
                        let pick = self.update(Event::AddProjectMsg(add_project::Msg::Pick(kind)));
                        Task::batch([open, pick])
                    }
                    // GTK's palette acts on EVERY project here, unlike the
                    // header cluster's per-card All buttons.
                    (PaletteAction::StopAll, _) => {
                        let ids: Vec<u64> = self.projects.iter().map(|p| p.id).collect();
                        let tasks: Vec<Task<Event>> = ids
                            .into_iter()
                            .map(|id| self.update(Event::StopAll(id)))
                            .collect();
                        Task::batch(tasks)
                    }
                    (PaletteAction::RestartAll, _) => {
                        let ids: Vec<u64> = self.projects.iter().map(|p| p.id).collect();
                        let tasks: Vec<Task<Event>> = ids
                            .into_iter()
                            .map(|id| self.update(Event::RestartAll(id)))
                            .collect();
                        Task::batch(tasks)
                    }
                    (PaletteAction::OpenSchedule, _) => self.open_schedule(None),
                    (PaletteAction::NewTask, _) => {
                        let open = self.open_schedule(None);
                        let card = self.handle_schedule(schedule_view::Msg::New);
                        Task::batch([open, card])
                    }
                    (_, None) => self.focus_selected_terminal(),
                }
            }
        }
    }

    /// What Ctrl+1..9 reaches, in the order the sidebar shows it: every
    /// project in workspace order, each project's rows in category order,
    /// RUNNING processes only — GTK's `switch_to_nth_global`.
    ///
    /// Three properties come from GTK and all three matter. The sequence is
    /// GLOBAL, so the chords address the whole sidebar rather than restarting
    /// per card; it is drawn order, not `entries` order, so the number on a
    /// row matches counting rows down the screen (an agent sorts to the top
    /// of its card whatever its saved index); and it skips everything not
    /// running, because the switcher's job is to reach a live terminal and a
    /// stopped row has none to focus. The same list draws the hints, so a
    /// row can never advertise a chord that goes elsewhere.
    fn switch_targets(&self) -> Vec<(usize, usize)> {
        switch_targets_of(self.projects.iter().map(|p| p.entries.as_slice()))
    }

    /// Every palette row in GTK's order (command_palette.rs
    /// `default_items` + the navigation/project items): the New tier —
    /// one agent row per preset, then custom agent, command, terminal, the
    /// two project kinds — Stop/Restart all, NAVIGATION (a "Switch to"
    /// row per process, sidebar order), GO TO (one per project). The rows
    /// that add to or act on a project are left out while none is open.
    fn palette_rows(&self) -> Vec<PaletteRow> {
        let action = |category: &'static str, label: &str, action: PaletteAction| PaletteRow {
            category,
            label: label.to_string(),
            entry: PaletteEntry::Action(action),
        };
        let mut rows = Vec::new();
        let has_project = !self.projects.is_empty();
        if has_project {
            for (i, preset) in agents::AGENT_PRESETS.iter().enumerate() {
                rows.push(action(
                    "AGENT",
                    &format!("New {} agent", preset.label),
                    PaletteAction::NewAgent(i),
                ));
            }
            rows.push(action(
                "AGENT",
                "New custom agent",
                PaletteAction::NewCustomAgent,
            ));
            rows.push(action("COMMAND", "New command", PaletteAction::NewCommand));
            rows.push(action(
                "TERMINAL",
                "New terminal tab",
                PaletteAction::NewTerminal,
            ));
            rows.push(action("SSH", "New SSH connection", PaletteAction::NewSsh));
        }
        rows.push(action(
            "PROJECT",
            "New project (open directory)",
            PaletteAction::NewProject(add_project::Kind::Local),
        ));
        rows.push(action(
            "PROJECT",
            "New remote project (over SSH)",
            PaletteAction::NewProject(add_project::Kind::Remote),
        ));
        rows.push(action(
            "SCHEDULE",
            "Open schedule",
            PaletteAction::OpenSchedule,
        ));
        if has_project {
            rows.push(action("SCHEDULE", "New task", PaletteAction::NewTask));
        }
        if has_project {
            rows.push(action(
                "ACTIONS",
                "Stop all processes",
                PaletteAction::StopAll,
            ));
            rows.push(action(
                "ACTIONS",
                "Restart all processes",
                PaletteAction::RestartAll,
            ));
        }
        for project in &self.projects {
            for i in sidebar_order(&project.entries) {
                rows.push(PaletteRow {
                    category: "NAVIGATION",
                    label: format!(
                        "Switch to {} {}",
                        project.name, project.entries[i].config.name
                    ),
                    entry: PaletteEntry::Process {
                        project: project.id,
                        index: i,
                    },
                });
            }
        }
        for project in &self.projects {
            rows.push(PaletteRow {
                category: "GO TO",
                label: project.name.clone(),
                entry: PaletteEntry::Project(project.id),
            });
        }
        rows
    }

    /// The rows matching the palette query — GTK's rule: case-insensitive
    /// substring over the label, untrimmed, which is what the "New " and
    /// "Switch " prefills select a tier on.
    fn palette_matches(&self) -> Vec<PaletteRow> {
        let needle = self.palette_query.to_lowercase();
        self.palette_rows()
            .into_iter()
            .filter(|row| needle.is_empty() || row.label.to_lowercase().contains(&needle))
            .collect()
    }

    /// Ctrl+Shift+V with an image-only clipboard — the GTK app's flow,
    /// verbatim: upload the PNG to the host's clipboard-shim slot; AGENT
    /// terminals then get a real Ctrl+V (the agent "reads the clipboard"
    /// through the shim and shows its native attachment UI), others get
    /// the remote path typed. Local projects: agents get Ctrl+V (they can
    /// read the real clipboard themselves), others get a temp-file path.
    /// Clipboard read + encode + ssh all run on a worker.
    fn paste_image(&mut self) -> Task<Event> {
        let Some(project) = self.active_project() else {
            return Task::none();
        };
        let Some(entry) = project.entries.get(project.selected) else {
            return Task::none();
        };
        let (Some(term), true) = (entry.term_id, entry.is_running()) else {
            return Task::none();
        };
        let run = entry.run_id;
        let project_id = project.id;
        let host = project.location.host().map(String::from);
        let is_agent = entry.config.category == ProcessCategory::Agent;

        Task::perform(
            tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
                let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
                let image = match clipboard.get_image() {
                    Ok(image) => image,
                    // No image: files copied in a file manager travel the
                    // same road a dropped one does.
                    Err(e) => {
                        let files = clipboard_file_list(&mut clipboard)
                            .map_err(|_| format!("no image on clipboard: {e}"))?;
                        return typed_file_paths(host.as_deref(), &files);
                    }
                };
                match (host, is_agent) {
                    (None, true) => {
                        // Local agent: it reads the real clipboard itself.
                        Ok(vec![0x16])
                    }
                    (None, false) => {
                        let png = encode_png(&image)?;
                        let path = std::env::temp_dir()
                            .join(format!(".tuxflow-img-{}.png", std::process::id()));
                        std::fs::write(&path, png).map_err(|e| e.to_string())?;
                        Ok(format!("{} ", path.display()).into_bytes())
                    }
                    (Some(host), agent) => {
                        let png = encode_png(&image)?;
                        let path = remote::upload_clipboard_image(&host, &png)?;
                        log::info!("image paste: uploaded to {host}:{path}");
                        if agent {
                            Ok(vec![0x16])
                        } else {
                            Ok(format!("{path} ").into_bytes())
                        }
                    }
                }
            }),
            move |joined| Event::ImagePasted {
                project: project_id,
                term,
                run,
                result: joined.unwrap_or_else(|e| Err(format!("paste worker died: {e}"))),
            },
        )
    }

    /// Would a file dropped now reach a terminal? The same grab as the
    /// chords — under a card or a full-pane view the terminal is not what
    /// the user is aiming at — and a run to type into. One predicate for
    /// the drop and for the frame that invites it, so the pane never
    /// promises a drop it would ignore.
    fn accepts_file_drop(&self) -> bool {
        self.notice.is_none()
            && self.update_card.is_none()
            && self.confirm.is_none()
            && self.context_menu.is_none()
            && !self.usage_open
            && !self.full_pane_open()
            && self.selected_run().is_some()
    }

    /// Files handed to the terminal on the pane (a drop, or a file-manager
    /// copy pasted): VTE's behaviour for a local project — the path typed,
    /// quoted when it needs it — and the same for a remote one after the
    /// file has been uploaded to the host, so an agent there can read it.
    /// Rides `ImagePasted`, whose run stamp is exactly the guard needed.
    fn deliver_files(&mut self, files: Vec<std::path::PathBuf>) -> Task<Event> {
        let Some((project, term, run)) = self.selected_run() else {
            return Task::none();
        };
        let host = self
            .active_project()
            .and_then(|p| p.location.host().map(String::from));
        Task::perform(
            tokio::task::spawn_blocking(move || typed_file_paths(host.as_deref(), &files)),
            move |joined| match joined.unwrap_or_else(|e| Err(format!("upload worker died: {e}"))) {
                Ok(bytes) => Event::ImagePasted {
                    project,
                    term,
                    run,
                    result: Ok(bytes),
                },
                Err(e) => Event::FileUploadFailed(e),
            },
        )
    }

    /// Type "continue" into every agent whose failed turn has waited out
    /// `AUTO_CONTINUE_DELAY` (armed in `agent_event`, behind the setting):
    /// the composer's delivery — one bracketed paste, Enter a beat later —
    /// addressed to the run that failed. Switching the setting off also
    /// disarms what is already waiting.
    fn send_due_continues(&mut self) -> Task<Event> {
        let enabled = self.settings.tools.agent_auto_continue;
        let mut due = Vec::new();
        for project in &mut self.projects {
            for entry in &mut project.entries {
                if !enabled {
                    entry.cancel_auto_continue();
                } else if entry.take_auto_continue()
                    && let Some(term) = entry.term_id
                {
                    log::info!(
                        "auto-continue: {} ({}/{})",
                        entry.config.name,
                        entry.auto_continues,
                        processes::AUTO_CONTINUE_MAX
                    );
                    due.push((project.id, term, entry.run_id));
                }
            }
        }
        Task::batch(due.into_iter().map(|(project, term, run)| {
            self.composer_deliver(
                project,
                term,
                run,
                Default::default(),
                processes::AUTO_CONTINUE_TEXT.to_string(),
                false,
            )
        }))
    }

    /// (project id, term id, run id) of the selected process while it is
    /// running — the triple every composed write is addressed to, so a
    /// restart or a switch between paste and delivery drops the bytes
    /// instead of typing them into whatever now holds the pane.
    fn selected_run(&self) -> Option<(u64, u64, u64)> {
        let project = self.active_project()?;
        let entry = project.entries.get(project.selected)?;
        let term = entry.term_id?;
        entry
            .is_running()
            .then_some((project.id, term, entry.run_id))
    }

    /// Feed `bytes` to the run named, if it is still the one on the pane.
    fn write_to_run(&mut self, project: u64, term: u64, run: u64, bytes: Vec<u8>) {
        let target = self.project_index(project).and_then(|pidx| {
            self.projects[pidx]
                .entries
                .iter_mut()
                .find(|e| e.term_id == Some(term) && e.run_id == run)
                .filter(|e| e.is_running())
                .and_then(|e| e.terminal.as_mut())
        });
        match target {
            Some(terminal) => {
                terminal.handle(iced_term::Command::ProxyToBackend(BackendCommand::Write(
                    bytes,
                )));
            }
            None => log::info!("composer: run ended before delivery, bytes dropped"),
        }
    }

    /// An image on the clipboard, pasted into the composer: materialize
    /// it as a file on the machine the agent runs on (GTK's on_image_paste
    /// bridge — /tmp on either side, nothing survives a reboot) and hand
    /// back a chip. Clipboard read, PNG encode and the upload all run on
    /// a worker.
    fn composer_attach_image(&mut self) -> Task<Event> {
        let Some((project, term, _)) = self.selected_run() else {
            return Task::none();
        };
        let host = self
            .active_project()
            .and_then(|p| p.location.host().map(String::from));
        Task::perform(
            tokio::task::spawn_blocking(move || -> Result<Attachment, String> {
                let image = arboard::Clipboard::new()
                    .and_then(|mut cb| cb.get_image())
                    .map_err(|e| format!("no image on clipboard: {e}"))?;
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let png = encode_png(&image)?;
                let path = match host {
                    Some(host) => remote::upload_temp_image(&host, &png, stamp)?,
                    None => {
                        let path = std::env::temp_dir().join(format!(".tuxflow-img-{stamp}.png"));
                        std::fs::write(&path, &png).map_err(|e| e.to_string())?;
                        path.display().to_string()
                    }
                };
                let rgba = image.bytes.into_owned();
                let (width, height) = (image.width as u32, image.height as u32);
                Ok(Attachment {
                    path,
                    width,
                    height,
                    thumb: iced::widget::image::Handle::from_rgba(width, height, rgba.clone()),
                    rgba: std::sync::Arc::new(rgba),
                })
            }),
            move |joined| Event::ComposerAttach {
                project,
                term,
                result: joined.unwrap_or_else(|e| Err(format!("paste worker died: {e}"))),
            },
        )
    }

    /// One step of GTK's `deliver_composed`: stage the next attachment as
    /// the agent's clipboard and announce it with Ctrl+V (the shim file on
    /// a host, the real clipboard locally), pace `COMPOSER_INGEST` so the
    /// agent reads it before the next lands; with none left, the text in
    /// one bracketed paste (a leading newline keeps the `[Image #N]`
    /// tokens on their own line) and Enter a beat later.
    fn composer_deliver(
        &mut self,
        project: u64,
        term: u64,
        run: u64,
        mut remaining: std::collections::VecDeque<Attachment>,
        text: String,
        after: bool,
    ) -> Task<Event> {
        let Some(att) = remaining.pop_front() else {
            if !text.is_empty() {
                let mut buf = Vec::with_capacity(text.len() + 13);
                buf.extend_from_slice(b"\x1b[200~");
                if after {
                    buf.push(b'\n');
                }
                buf.extend_from_slice(text.as_bytes());
                buf.extend_from_slice(b"\x1b[201~");
                self.write_to_run(project, term, run, buf);
            }
            return Task::perform(tokio::time::sleep(Duration::from_millis(60)), move |_| {
                Event::ComposerEnter { project, term, run }
            });
        };
        let host = self
            .project_index(project)
            .and_then(|pidx| self.projects[pidx].location.host().map(String::from));
        match host {
            Some(host) => Task::perform(
                tokio::task::spawn_blocking(move || {
                    remote::stage_clipboard_image(&host, &att.path)
                }),
                move |joined| Event::ComposerStaged {
                    project,
                    term,
                    run,
                    remaining,
                    text,
                    result: joined.unwrap_or_else(|e| Err(format!("staging worker died: {e}"))),
                },
            ),
            None => {
                // The local agent reads the real clipboard on its Ctrl+V.
                // On X11 the selection is served only while an arboard
                // handle lives, so the staging handle is a static kept
                // for the process's lifetime (the notify.rs bus idiom).
                let staged = {
                    let mut guard = STAGING_CLIPBOARD.lock().unwrap();
                    if guard.is_none() {
                        *guard = arboard::Clipboard::new().ok();
                    }
                    match guard.as_mut() {
                        Some(cb) => cb.set_image(arboard::ImageData {
                            width: att.width as usize,
                            height: att.height as usize,
                            bytes: std::borrow::Cow::Borrowed(att.rgba.as_slice()),
                        }),
                        None => Err(arboard::Error::ClipboardNotSupported),
                    }
                };
                match staged {
                    Ok(()) => self.write_to_run(project, term, run, vec![0x16]),
                    Err(e) => log::error!("composer send: clipboard staging failed: {e}"),
                }
                Task::perform(tokio::time::sleep(COMPOSER_INGEST), move |_| {
                    Event::ComposerDeliver {
                        project,
                        term,
                        run,
                        remaining,
                        text,
                        after: true,
                    }
                })
            }
        }
    }

    fn open_in_browser(&mut self, pidx: usize, index: usize) {
        let name = self.projects[pidx].entries[index].config.name.clone();
        self.projects[pidx].entries[index].pending_auto_open = false;
        let Some(url) = browser_url(&self.projects[pidx], &name) else {
            return;
        };
        log::info!("auto-open {url}");
        if let Err(e) = open::that(&url) {
            log::warn!("auto-open {url} failed: {e}");
        }
    }

    fn update(&mut self, event: Event) -> Task<Event> {
        let task = self.handle(event);
        // Hosts that keep their own tasks: connect the new ones and send
        // what the schedule queued. After the event, whatever it was — the
        // task card, MCP and the tick all change tasks, and arms return
        // early from many places.
        let host_work = self.sync_host_stores();
        Task::batch([task, host_work])
    }

    fn handle(&mut self, event: Event) -> Task<Event> {
        // The Git Changes view belongs to ONE project. `self.active` moves
        // from eight different places (row click, palette, digit switcher,
        // close, reorder…), so this is checked here rather than chased
        // through each of them — a stale view would otherwise sit in the
        // main pane showing another project's repo while the sidebar and
        // the status bar both say something else, and keep polling it.
        if let Some(state) = &self.git_ui
            && self.active_project().map(|p| p.id) != Some(state.project)
        {
            self.git_ui = None;
        }
        // Same contract for the Edit Project form: it edits ONE project,
        // and a removal or a sidebar switch underneath it would leave a
        // form whose Save writes into the wrong card.
        if let Some(state) = &self.edit_project
            && self.active_project().map(|p| p.id) != Some(state.project)
        {
            self.edit_project = None;
        }
        // Attachment paths belong to one machine and one agent: the chips
        // go with the selection they were pasted for (GTK clears on a
        // context change the same way).
        if self.composer_context.is_some()
            && self.composer_context != self.selected_run().map(|(p, t, _)| (p, t))
        {
            self.composer_attachments.clear();
            self.composer_context = None;
        }
        // Running-tier flips stamp last_used and re-sort the sidebar —
        // checked here for the same reason as the git view above: the
        // statuses move from many places (clicks, async exits, reattach).
        self.refresh_recent_order();
        // The attention dot of whatever the user is now looking at — the
        // selection, the active project and the window focus all move from
        // many places.
        self.clear_seen_attention();
        // And the MCP snapshot tables, for the same reason: a status or a
        // detected URL moves from as many places, and the agent asking
        // must see the state the sidebar shows.
        self.sync_mcp_snapshots();
        // The host-side launch lists the phone picker starts processes
        // from: the process list moves from as many places again.
        self.sync_launch_lists();
        match event {
            Event::WindowResized(size) => {
                self.window_size = size;
                self.debounce_geometry_save()
            }
            Event::WindowMoved => self.debounce_geometry_save(),
            Event::FileUploadFailed(detail) => {
                log::error!("file upload failed: {detail}");
                self.notice = Some(("Couldn't send the file".into(), detail));
                TerminalView::unfocus()
            }
            Event::FileHover(over) => {
                self.file_hover = over;
                Task::none()
            }
            Event::FileDropped(path) => {
                // One event per file, and no "left" after a drop.
                self.file_hover = false;
                if !self.accepts_file_drop() {
                    return Task::none();
                }
                self.deliver_files(vec![path])
            }
            Event::GeometrySettled(generation) => {
                if generation != self.geometry_gen {
                    return Task::none();
                }
                iced::window::latest().and_then(|id| {
                    iced::window::is_maximized(id).then(move |maximized| {
                        iced::window::position(id).map(move |position| Event::SaveGeometry {
                            maximized,
                            position,
                        })
                    })
                })
            }
            Event::SaveGeometry {
                maximized,
                position,
            } => {
                self.save_window_state(maximized, position);
                Task::none()
            }
            // WMs disagree on whether a requested position applies to the
            // frame or to the client area (they differ by the decoration
            // extents), so a fixed convention drifts on half of them.
            // Measure where the frame actually landed and correct once by
            // the delta — the GTK shell does the same 200 ms after map.
            Event::RestoreSettle => iced::window::latest().and_then(|id| {
                iced::window::position(id).map(move |actual| Event::RestoreMeasured { id, actual })
            }),
            Event::RestoreMaximize => {
                iced::window::latest().and_then(|id| iced::window::maximize(id, true))
            }
            Event::RestoreMeasured { id, actual } => {
                let w = &self.state.window;
                log::info!(
                    "restore measure: actual {actual:?} saved ({:?},{:?})",
                    w.x,
                    w.y
                );
                if let (Some(sx), Some(sy), Some(actual), false) = (w.x, w.y, actual, w.maximized) {
                    let (dx, dy) = (actual.x - sx as f32, actual.y - sy as f32);
                    // Only correct frame-sized deltas. A large one means the
                    // WM CLAMPED the restore (saved position from a monitor
                    // that is gone, or a settings file that traveled between
                    // machines) or the user is already dragging — mirroring
                    // that delta would shove the window off-screen in the
                    // opposite direction, and WMs honor explicit moves.
                    let frame_sized = dx.abs() <= 100.0 && dy.abs() <= 100.0;
                    if (dx != 0.0 || dy != 0.0) && frame_sized {
                        log::info!("restore correction: delta ({dx},{dy})");
                        return iced::window::move_to(
                            id,
                            iced::Point::new(sx as f32 - dx, sy as f32 - dy),
                        );
                    }
                }
                Task::none()
            }
            Event::OpenSettings => {
                self.schedule_ui = None;
                self.settings_ui = Some(settings_ui::State::new(&self.settings));
                // Symmetric with `open_git_changes` clearing settings_ui:
                // "what is the main area showing?" stays a single answer,
                // and a hidden Git view would keep its 2 s (possibly ssh)
                // poll chain running blind underneath.
                self.git_ui = None;
                Task::none()
            }
            Event::ToggleSchedule => {
                if self.schedule_ui.is_some() {
                    self.close_schedule()
                } else {
                    self.open_schedule(None)
                }
            }
            Event::OpenSchedule(project) => {
                let filter = project
                    .and_then(|id| self.project_index(id))
                    .map(|pidx| self.projects[pidx].key());
                self.open_schedule(filter)
            }
            Event::ScheduleMsg(msg) => self.handle_schedule(msg),
            Event::HandTaskChecked {
                project,
                name,
                command,
                title,
                alive,
            } => {
                let editor = self.schedule_ui.as_mut().and_then(|s| s.editor.as_mut());
                let card_up = editor.is_some();
                if let Some(editor) = editor {
                    editor.checking = false;
                }
                let Some((pidx, index)) = self.entry_by_name(project, &name) else {
                    return Task::none();
                };
                // The session poll may have adopted it while the host was
                // being asked: that is the same answer.
                let running = self.projects[pidx].entries[index].is_running();
                if !alive && !running {
                    return self.start_with_task(pidx, index, command, &title);
                }
                if !running {
                    self.adopt(pidx, index);
                }
                // Attached, not handed: what the agent is doing there is
                // the user's to look at before a task lands in it.
                if card_up {
                    if let Some(editor) = self.schedule_ui.as_mut().and_then(|s| s.editor.as_mut())
                    {
                        editor.agent = Some(name);
                        editor.note = Some(
                            "It was already running on the host and is attached now. \
                             Send the task to it, or start a new conversation.",
                        );
                    }
                    return Task::none();
                }
                let label = self.projects[pidx].entries[index].label().to_string();
                self.show_toast(Toast::task(
                    &format!("{label} was already running"),
                    String::from("Attached it; the task was not sent."),
                ))
            }
            Event::HostConnected { host, result } => {
                let first = self.host_first.remove(&host);
                match result {
                    Ok(Connected::Owned(state)) => {
                        log::info!("host store: {host} keeps its own data");
                        host_store::save_cached(&host, &state);
                        self.saved.adopt_host(&host, state.clone());
                        self.schedule.adopt_host(&host, state);
                        if let Some(first) = first {
                            self.schedule.carry_local_changes(&host, &first);
                        }
                        self.host_links
                            .insert(host.clone(), HostLink::Owned { busy: false });
                        self.retire_host_copies(&host);
                        self.schedule_changed();
                        self.reconcile_host_members(&host)
                    }
                    Ok(Connected::Unsupported(why)) => {
                        log::info!("host store: {host} keeps its data here ({why})");
                        self.host_links.insert(host, HostLink::Unsupported);
                        Task::none()
                    }
                    Err(e) => {
                        log::warn!("host store: {host} unreachable: {e}");
                        self.host_links
                            .insert(host, HostLink::Failed(Instant::now()));
                        Task::none()
                    }
                }
            }
            Event::HostApplied {
                host,
                tasks_through,
                projects_through,
                result,
            } => match result {
                Ok(state) => {
                    self.host_links
                        .insert(host.clone(), HostLink::Owned { busy: false });
                    self.host_answered(&host, state, tasks_through, projects_through)
                }
                Err(e) => {
                    log::warn!("host store: {host} refused a change: {e}");
                    self.host_links
                        .insert(host.clone(), HostLink::Failed(Instant::now()));
                    let lost = self.host_refused(&host, tasks_through, projects_through);
                    self.show_toast(Toast::task(
                        &format!("Couldn't save {} on {host}", changes(lost)),
                        e,
                    ))
                }
            },
            Event::HostRefreshed { host, result } => match result {
                Ok(state) => {
                    self.host_links
                        .insert(host.clone(), HostLink::Owned { busy: false });
                    match state {
                        Some(state) => self.host_answered(&host, state, None, None),
                        None => Task::none(),
                    }
                }
                Err(e) => {
                    log::warn!("host store: {host} unreachable: {e}");
                    self.host_links
                        .insert(host, HostLink::Failed(Instant::now()));
                    Task::none()
                }
            },
            Event::ScheduleTick => {
                self.state.mark_open();
                self.schedule_changed();
                // A sync tool wrote the file: tasks added on another
                // machine are due here too.
                if self.schedule.changed_on_disk() {
                    self.schedule.reload();
                    self.schedule_changed();
                }
                self.remind_due_tasks();
                let refresh = self.refresh_host_stores();
                let background = self.check_background_work();
                Task::batch([
                    refresh,
                    background,
                    Task::perform(tokio::time::sleep(SCHEDULE_TICK), |_| Event::ScheduleTick),
                ])
            }
            Event::BackgroundOver(files) => {
                for entry in self.projects.iter_mut().flat_map(|p| &mut p.entries) {
                    let file = entry
                        .background
                        .as_ref()
                        .and_then(|b| b.session_file.as_ref());
                    if file.is_some_and(|f| files.contains(f)) {
                        entry.background = None;
                    }
                }
                Task::none()
            }
            Event::ToggleSidebar => self.set_sidebar(!self.sidebar_visible),
            Event::ToggleFilter => self.toggle_filter(),
            Event::FilterInput(query) => {
                self.filter_query = query;
                Task::none()
            }
            Event::SettingsMsg(msg) => self.handle_settings(msg),
            Event::WindowCloseRequested(id) => {
                // Maximized and the frame position are queryable only, so
                // fetch both before saving.
                iced::window::is_maximized(id).then(move |maximized| {
                    iced::window::position(id).map(move |position| Event::WindowClose {
                        id,
                        maximized,
                        position,
                    })
                })
            }
            Event::WindowClose {
                id,
                maximized,
                position,
            } => {
                self.save_window_state(maximized, position);
                self.state.mark_open();
                // Remote processes deliberately outlive us, but the
                // microphone bridge must not: it is the one thing that stays
                // pointed at this machine's hardware. PDEATHSIG covers the
                // exits that skip this (crash, SIGKILL, cargo watch).
                remote::mic::shutdown();
                instance::release();
                // The MCP sockets go too — a socket file nothing answers on
                // would have `tuxflow-mcp` connecting to a dead server.
                for pidx in 0..self.projects.len() {
                    self.stop_mcp(pidx);
                }
                tuxflow_core::mcp::remote::shutdown();
                iced::window::close(id)
            }
            Event::Probed { project, result } => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                match result {
                    Ok(ProbeOk {
                        name,
                        configs: mut load,
                        authored,
                        detected_full,
                        live_sessions,
                        icon,
                        host_state,
                    }) => {
                        // The host's file as the probe read it is taken now,
                        // so the project loads with what the host holds.
                        let mut members = Task::none();
                        if let (Some(state), Some(host)) = (
                            host_state,
                            self.projects[pidx].location.host().map(String::from),
                        ) {
                            // A desktop with no copy of this host's data
                            // (its first run, its state directory gone) can
                            // get here before the connect answers, and the
                            // synced files hold no definitions to load by.
                            // Definitions only. The tasks wait for the
                            // connect, which compares this file's with what
                            // it set out with (`carry_local_changes`): were
                            // they taken and retired here first, every one
                            // would read as removed by the user.
                            if state.projects_imported && !self.saved.owns_host(&host) {
                                self.saved.adopt_host(&host, state);
                            } else if self
                                .schedule
                                .host_confirmed(&host)
                                // Every project of a host probes; only news counts.
                                .is_some_and(|known| state.generation > known.generation)
                            {
                                members = self.host_answered(&host, state, None, None);
                            }
                        }
                        // The host may have just said this project is gone.
                        let Some(pidx) = self.project_index(project) else {
                            return members;
                        };
                        let key = self.projects[pidx].key();
                        // The saved name may have come with the host's file
                        // just now, after this project was listed.
                        if let Some(name) = self.saved.get_name(&key).cloned().or(name) {
                            self.projects[pidx].name = name;
                        }
                        // Remote projects have no local dir to scan — the icon
                        // arrives already fetched into the cache by the probe,
                        // and only the host ref is saved (the synced file must
                        // not name this machine's cache).
                        if let Some(fetched) = &icon
                            && fetched.persist
                        {
                            self.saved.set_icon(&key, Some(fetched.icon.source.clone()));
                        }
                        let saved_local = self
                            .saved
                            .get_icon(&key)
                            .and_then(|v| remote::icon::local_path(v, &key));
                        self.projects[pidx].icon = icon
                            .map(|f| PathBuf::from(f.icon.local))
                            .or(saved_local)
                            .filter(|p| p.is_file());
                        self.projects[pidx].detected_configs = load.clone();
                        self.projects[pidx].detected_full = detected_full;
                        if !authored {
                            self.saved.withhold_new_detections(&key, &mut load);
                        }
                        let merged = processes::merge_saved(load, &self.saved, &key);
                        self.projects[pidx].entries = processes::entries_from(merged);
                        self.projects[pidx].phase = Phase::Ready;
                        let boot =
                            Task::batch([members, self.boot_after_mic_bridge(pidx, live_sessions)]);
                        // The chip shouldn't wait for the next 20 s tick —
                        // and this is the first poll that can fetch, so ↓
                        // is truthful from Ready on (GTK fetches from its
                        // .git probe's answer the same way).
                        let git = if pidx == self.active {
                            self.poll_git_fetch()
                        } else {
                            Task::none()
                        };
                        Task::batch([boot, git])
                    }
                    Err((message, retryable)) => {
                        self.projects[pidx].phase = Phase::Failed(message, retryable);
                        Task::none()
                    }
                }
            }
            Event::RetryProbe(project) => match self.project_index(project) {
                Some(pidx) => self.probe_task(pidx),
                None => Task::none(),
            },
            Event::MicBridgeReady {
                project,
                live_sessions,
                result,
            } => {
                // A project closed during the wait has nothing left to boot.
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                if let Err(reason) = result
                    && let Some(host) = self.projects[pidx].location.host()
                {
                    notify::mic_bridge_failed(&self.settings.notifications, host, &reason);
                }
                self.boot_processes(pidx, &live_sessions)
            }
            Event::MicBridgeReport(failures) => {
                for (host, reason) in failures {
                    notify::mic_bridge_failed(&self.settings.notifications, &host, &reason);
                }
                Task::none()
            }
            Event::FilesChanged { project, paths } => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                let ProjectLocation::Local(dir) = &self.projects[pidx].location else {
                    return Task::none();
                };
                let set =
                    WatchSet::from_configs(self.projects[pidx].entries.iter().map(|e| &e.config));
                let names: Vec<String> = set
                    .matches_any(dir, &paths)
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                for name in names {
                    let Some(index) = self.projects[pidx]
                        .entries
                        .iter()
                        .position(|e| e.config.name == name)
                    else {
                        continue;
                    };
                    // GTK's watcher restarts the process whatever its state,
                    // a stopped one included. Deliberately narrower here: a
                    // process the user pal().stopped stays stopped — a save must
                    // not undo an explicit stop — while a crashed one comes
                    // back (the save is usually the fix), and a running,
                    // restarting or reconnecting one restarts.
                    if matches!(self.projects[pidx].entries[index].status, Status::Stopped) {
                        log::debug!(
                            "file change matched '{name}', stopped by the user — left alone"
                        );
                        continue;
                    }
                    log::info!("file change matched '{name}', restarting");
                    let allowed = self.should_notify(pidx, index);
                    let ns = &self.settings.notifications;
                    if ns.on_file_watch_restart && allowed {
                        notify::file_watch_restart(
                            ns,
                            &self.projects[pidx].name,
                            &name,
                            self.projects[pidx].icon.as_deref(),
                            self.projects[pidx].entries[index].term_id,
                        );
                    }
                    if self.projects[pidx].entries[index].is_running() {
                        self.stop(pidx, index);
                    }
                    self.keep_view(pidx, |app| app.start_fresh(pidx, index));
                }
                Task::none()
            }
            Event::SelectProcess { project, index } => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                self.keep_filtered_open(pidx);
                // Picking a process asks for its terminal; the schedule is
                // a glance, not a place to stay (settings and the forms
                // hold unsaved typing and keep the pane).
                self.schedule_ui = None;
                let switched = self.active != pidx;
                self.active = pidx;
                self.projects[pidx].selected = index;
                let focus = match self.projects[pidx]
                    .entries
                    .get(index)
                    .and_then(|e| e.terminal.as_ref())
                {
                    Some(term) => TerminalView::focus(term.widget_id().clone()),
                    None => Task::none(),
                };
                if switched {
                    let git = self.poll_git_fetch();
                    Task::batch([focus, git])
                } else {
                    focus
                }
            }
            Event::Start { project, index } | Event::Restart { project, index } => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                if self.projects[pidx].entries[index].is_running() {
                    self.stop(pidx, index);
                }
                let start = self.start_fresh(pidx, index);
                Task::batch([start, self.reveal_started(pidx)])
            }
            Event::RevealProject(project) => {
                let running = (self.projects.iter())
                    .filter(|p| p.has_running())
                    .map(|p| sidebar_card_id(p.id))
                    .collect();
                reveal::reveal(
                    self.sidebar_scroll.clone(),
                    sidebar_card_id(project),
                    running,
                )
            }
            Event::Stop { project, index } => {
                if let Some(pidx) = self.project_index(project) {
                    self.stop(pidx, index);
                }
                Task::none()
            }
            Event::McpCommand { project, request } => self.handle_mcp_command(project, request),
            Event::StartAll(project) => {
                // GTK's spawn_project_group: the marked processes only.
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                let mut tasks = Vec::new();
                for index in 0..self.projects[pidx].entries.len() {
                    let entry = &self.projects[pidx].entries[index];
                    let idle = matches!(entry.status, Status::Stopped | Status::Crashed(_));
                    if entry.config.start_with_project && idle {
                        if self.projects[pidx].entries[index].is_running() {
                            self.stop(pidx, index);
                        }
                        tasks.push(self.start_fresh(pidx, index));
                    }
                }
                if !tasks.is_empty() {
                    tasks.push(self.reveal_started(pidx));
                }
                Task::batch(tasks)
            }
            Event::RestartAll(project) => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                let mut tasks = Vec::new();
                for index in 0..self.projects[pidx].entries.len() {
                    if self.projects[pidx].entries[index].is_running() {
                        self.stop(pidx, index);
                        tasks.push(self.start_fresh(pidx, index));
                    }
                }
                Task::batch(tasks)
            }
            Event::StopAll(project) => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                for index in 0..self.projects[pidx].entries.len() {
                    // Running, restarting and reconnecting alike — "stop
                    // all" also cancels pending comebacks.
                    let active = !matches!(
                        self.projects[pidx].entries[index].status,
                        Status::Stopped | Status::Crashed(_)
                    );
                    if active {
                        self.stop(pidx, index);
                    }
                }
                Task::none()
            }
            Event::RowEnter { project, index } => {
                let target = Some((project, index));
                if self.hovered_row == target {
                    return Task::none();
                }
                self.hovered_row = target;
                let generation = self.hover_anim.start();
                Task::perform(tokio::time::sleep(FRAME), move |_| {
                    Event::HoverTick(generation)
                })
            }
            Event::RowExit { project, index } => {
                // Enter of the next row may already have retargeted us —
                // only clear if this exit still owns the state.
                if self.hovered_row == Some((project, index)) {
                    self.hovered_row = None;
                }
                // Same rule for the drop slot: the pointer left this row for
                // a gap (or the pane), not for a row that already claimed it.
                if let Some(drag) = &mut self.drag
                    && drag.over.is_some_and(|(row, _)| row == (project, index))
                {
                    drag.over = None;
                }
                Task::none()
            }
            Event::CursorMoved(position) => {
                self.cursor = position;
                // A candidate becomes a drag once the pointer has travelled
                // GTK's threshold; from here the ghost follows the pointer
                // and the auto-scroll chain runs until the release.
                if let Some(drag) = &mut self.drag
                    && !drag.active
                    && dnd::past_threshold(drag.origin, position)
                {
                    drag.active = true;
                    self.drag_tick += 1;
                    let generation = self.drag_tick;
                    return Task::perform(tokio::time::sleep(FRAME), move |_| {
                        Event::DragTick(generation)
                    });
                }
                Task::none()
            }
            Event::ModifiersHeld(m) => {
                self.ctrl_held = m.control();
                self.shift_held = m.shift();
                Task::none()
            }
            Event::WindowUnfocused => {
                // Ctrl+Tab away and the release never arrives; without this
                // the sidebar comes back still wearing its keycaps — and a
                // drag in flight would keep its ghost until the next press.
                self.ctrl_held = false;
                self.shift_held = false;
                self.drag = None;
                self.window_focused = false;
                Task::none()
            }
            Event::WindowFocused => {
                self.window_focused = true;
                Task::none()
            }
            Event::DragPress { row, grab } => {
                // No modal gate needed: a backdrop layer captures the press
                // before the sensor under it can see one.
                self.drag = Some(Drag {
                    source: row,
                    origin: self.cursor,
                    grab,
                    active: false,
                    over: None,
                    edges: None,
                });
                Task::none()
            }
            Event::DragOver { row, over } => {
                let legal = self.drop_allowed(row);
                if let Some(drag) = &mut self.drag
                    && drag.active
                {
                    drag.over = legal.then_some((row, over));
                }
                Task::none()
            }
            Event::DragEdges(edges) => {
                if let Some(drag) = &mut self.drag {
                    drag.edges = edges;
                }
                Task::none()
            }
            Event::SystemScheme(light) => {
                self.state.set_system_light(light);
                if self.system_light != Some(light) {
                    self.system_light = Some(light);
                    self.apply_scheme();
                }
                Task::none()
            }
            Event::TerminalPressed => {
                // GTK's rule (window.rs, the capture-phase gesture on the
                // terminal stack): auto-hide on, sidebar showing, and no
                // palette or search bar up — those take the click.
                if self.settings.sidebar.auto_hide_sidebar
                    && self.sidebar_visible
                    && !self.palette_open
                    && !self.search_open
                    && self.drag.is_none()
                {
                    return self.set_sidebar(false);
                }
                Task::none()
            }
            Event::PointerReleased => {
                let Some(drag) = self.drag.take() else {
                    return Task::none();
                };
                if drag.active
                    && let Some((target, over)) = drag.over
                {
                    self.drop(drag.source, target, over.before);
                }
                Task::none()
            }
            Event::DragTick(generation) => {
                let Some(drag) = &self.drag else {
                    return Task::none();
                };
                if !drag.active || generation != self.drag_tick {
                    return Task::none();
                }
                let next = Task::perform(tokio::time::sleep(FRAME), move |_| {
                    Event::DragTick(generation)
                });
                let step = dnd::autoscroll_step(drag.edges);
                if step == 0.0 {
                    return next;
                }
                // Scrolling moves the rows under a still pointer; the row
                // sensors notice on the redraw this tick triggers and
                // re-report the slot, so the indicator keeps up.
                Task::batch([
                    iced::widget::operation::scroll_by(
                        self.sidebar_scroll.clone(),
                        scrollable::AbsoluteOffset { x: 0.0, y: step },
                    ),
                    next,
                ])
            }
            Event::OpenContextMenu { project, index } => {
                // A right press mid-drag: the menu is a grab, and the left
                // release will land under it — drop nothing.
                self.drag = None;
                self.context_menu = Some(MenuTarget {
                    project,
                    index,
                    at: self.cursor,
                });
                // A modal grab, done the only way a Stack layer can: layers
                // don't capture keyboard events, so a focused terminal
                // underneath would keep eating them — Esc meant for the
                // menu reaches a running agent as "interrupt". Dismissal
                // refocuses.
                TerminalView::unfocus()
            }
            Event::CloseContextMenu => {
                self.context_menu = None;
                self.focus_selected_terminal()
            }
            Event::MenuAction(inner) => {
                self.context_menu = None;
                let task = self.update(*inner);
                // Hand focus back unless the action raised the next modal
                // layer itself (Remove Project / Delete Command open the
                // confirm card) — refocusing under THAT would re-open the
                // key leak the unfocus exists to stop.
                if self.confirm.is_none() && self.notice.is_none() {
                    Task::batch([task, self.focus_selected_terminal()])
                } else {
                    task
                }
            }
            Event::CopyText(text) => iced::clipboard::write(text),
            Event::OpenInEditor(project) => {
                if let Some(pidx) = self.project_index(project) {
                    tuxflow_core::util::editor::open_in_editor(&self.projects[pidx].location);
                }
                Task::none()
            }
            Event::ToggleProcessAt { project, index } => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                let Some(entry) = self.projects[pidx].entries.get(index) else {
                    return Task::none();
                };
                if entry.is_running() {
                    self.stop(pidx, index);
                    Task::none()
                } else {
                    if self.projects[pidx].entries[index].is_running() {
                        self.stop(pidx, index);
                    }
                    let start = self.start_fresh(pidx, index);
                    Task::batch([start, self.reveal_started(pidx)])
                }
            }
            Event::ResumeAgentAt {
                project,
                index,
                how,
            } => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                let Some(entry) = self.projects[pidx].entries.get(index) else {
                    return Task::none();
                };
                let Some(resume) = resume_command(&entry.config.command, how) else {
                    return Task::none();
                };
                // GTK's spawn_with_command_override: a running session is
                // replaced, and the override lasts one spawn — a later
                // crash restarts the configured command.
                if self.projects[pidx].entries[index].is_running() {
                    self.stop(pidx, index);
                }
                self.projects[pidx].entries[index].command_override = Some(resume);
                self.projects[pidx].selected = index;
                self.active = pidx;
                let start = self.start_fresh(pidx, index);
                Task::batch([start, self.reveal_started(pidx)])
            }
            Event::EditProcessAt { project, index } => {
                if let Some(pidx) = self.project_index(project) {
                    self.active = pidx;
                    self.projects[pidx].selected = index;
                    self.open_edit_form(pidx, index);
                }
                Task::none()
            }
            Event::ConfirmRequest(action) => {
                self.confirm = Some(action);
                // Same modal grab as the context menu: keys must answer the
                // card, not the shell at the prompt underneath it.
                TerminalView::unfocus()
            }
            Event::ConfirmCancel => {
                self.confirm = None;
                self.focus_selected_terminal()
            }
            Event::ConfirmProceed => {
                match self.confirm.take() {
                    Some(ConfirmAction::RemoveProject(project)) => {
                        if let Some(pidx) = self.project_index(project) {
                            self.close_project(pidx);
                        }
                    }
                    Some(ConfirmAction::DeleteProcess { project, index }) => {
                        if let Some(pidx) = self.project_index(project) {
                            self.delete_process(pidx, index);
                        }
                    }
                    None => {}
                }
                self.focus_selected_terminal()
            }
            Event::HoverTick(generation) => {
                if self.hovered_row.is_none() || !self.hover_anim.tick(generation, HOVER_SLIDE_MS) {
                    return Task::none();
                }
                Task::perform(tokio::time::sleep(FRAME), move |_| {
                    Event::HoverTick(generation)
                })
            }
            Event::SidebarTick(generation) => {
                if !self.sidebar_anim.tick(generation, SIDEBAR_SLIDE_MS) {
                    return Task::none();
                }
                Task::perform(tokio::time::sleep(FRAME), move |_| {
                    Event::SidebarTick(generation)
                })
            }
            Event::ActivityTick => {
                // Which agents are busy, on core's shared hysteresis. A
                // card joins the sweep here; it only leaves at a pass
                // boundary, so nothing blinks out mid-card.
                // An agent going quiet is a turn ending, which is when its
                // CLI learns its new usage: those machines get re-read.
                let mut quiet = BTreeSet::new();
                for project in &mut self.projects {
                    let mut working = false;
                    for entry in &mut project.entries {
                        let was = entry.working;
                        working |= entry.sample_activity();
                        if was && !entry.working && reports_usage(entry) {
                            quiet.insert(project.location.host().map(String::from));
                        }
                    }
                    project.sweeping |= working;
                }
                let after_turn = if quiet.is_empty() {
                    Task::none()
                } else {
                    Task::perform(tokio::time::sleep(usage::AFTER_TURN), move |_| {
                        Event::UsageAfterTurn(quiet)
                    })
                };
                // GTK's per-project ticker does both on this cadence: the
                // working dot and the idle-silence fallback.
                self.check_agent_silence();
                let continues = self.send_due_continues();
                let start = self
                    .projects
                    .iter()
                    .any(|p| p.sweeping)
                    .then(|| self.sweep.start())
                    .flatten();
                let next = Task::perform(tokio::time::sleep(activity::SAMPLE_INTERVAL), |_| {
                    Event::ActivityTick
                });
                match start {
                    Some(generation) => Task::batch([
                        next,
                        continues,
                        after_turn,
                        Task::done(Event::SweepTick(generation)),
                    ]),
                    None => Task::batch([next, continues, after_turn]),
                }
            }
            Event::SweepTick(generation) => {
                let Some(wrapped) = self.sweep.tick(generation) else {
                    return Task::none();
                };
                if wrapped {
                    for project in &mut self.projects {
                        project.sweeping = project.agent_working();
                    }
                    if !self.projects.iter().any(|p| p.sweeping) {
                        self.sweep.running = false;
                        return Task::none();
                    }
                }
                Task::perform(tokio::time::sleep(SWEEP_FRAME), move |_| {
                    Event::SweepTick(generation)
                })
            }
            Event::SyncSpinTick(generation) => {
                if self.sync_spin.tick(generation).is_none() {
                    return Task::none();
                }
                // Unlike the card sweep there is nothing to fade out at a
                // pass boundary: when the last sync settles the chip stops
                // drawing the spinner that same frame, so the chain just
                // stops with it.
                if self.git_syncing.is_empty() {
                    self.sync_spin.running = false;
                    return Task::none();
                }
                Task::perform(tokio::time::sleep(SWEEP_FRAME), move |_| {
                    Event::SyncSpinTick(generation)
                })
            }
            Event::AddTerminal(project) => match self.project_index(project) {
                Some(pidx) => self.add_terminal(pidx),
                None => Task::none(),
            },
            Event::ToggleExpanded(project) => {
                if let Some(pidx) = self.project_index(project) {
                    let open = !self.projects[pidx].expanded;
                    self.set_expanded(pidx, open);
                    // A project is otherwise activated by selecting one of
                    // its processes; one with none has only its header, so
                    // without this its pane — the only place a first
                    // process can be added from — was unreachable once
                    // another project held the pane (i.e. after a restart).
                    if self.projects[pidx].entries.is_empty() && self.active != pidx {
                        self.active = pidx;
                        return self.poll_git_fetch();
                    }
                }
                Task::none()
            }
            Event::RestartDue { term, generation } => {
                let Some((pidx, index)) = self.entry_for_term(term) else {
                    return Task::none();
                };
                let due = self.projects[pidx].entries.get(index).is_some_and(|e| {
                    e.restart_generation == generation
                        && matches!(e.status, Status::Restarting(_) | Status::Reconnecting(_))
                });
                if due {
                    self.keep_view(pidx, |app| app.start(pidx, index));
                }
                Task::none()
            }
            Event::GitTick => {
                // Every third tick fetches first — GTK's 60 s "poll git
                // pull indicator" riding the existing 20 s local tick.
                // Tick ONE fetches (GTK fetches the visible project at
                // startup): a local project is Ready inline, so nothing
                // else fetches for it until the first switch — the
                // on-Ready fetch only covers probed (remote) projects.
                self.git_ticks += 1;
                let poll = if self.git_ticks % 3 == 1 {
                    self.poll_git_fetch()
                } else {
                    self.poll_git()
                };
                let next = Task::perform(tokio::time::sleep(Duration::from_secs(20)), |_| {
                    Event::GitTick
                });
                Task::batch([poll, next])
            }
            Event::GitSweep(after) => self.git_sweep_step(after),
            Event::McpHealthTick => {
                // The forwards are ssh connections of their own and the
                // agents behind them live on in tmux, so an outage (or a
                // second machine taking the host socket over and leaving)
                // kills MCP for a session that otherwise carries on — and
                // the agent's "reconnect" only re-runs a shim with nothing
                // to connect to. Core asks the sockets and re-raises the
                // dead; one ssh round trip per host, on its worker.
                let mut by_host: BTreeMap<String, Vec<_>> = BTreeMap::new();
                for pidx in 0..self.projects.len() {
                    if let Some((key, spec)) = self.mcp_forward_spec(pidx) {
                        by_host
                            .entry(spec.host.clone())
                            .or_default()
                            .push((key, spec));
                    }
                }
                for (host, specs) in by_host {
                    tuxflow_core::mcp::remote::check_host(&host, specs);
                }
                Task::perform(tokio::time::sleep(MCP_HEALTH_INTERVAL), |_| {
                    Event::McpHealthTick
                })
            }
            Event::UsageTick => {
                // A machine whose last reporting agent was removed stops
                // contributing, rather than showing its last numbers forever.
                let machines = self.usage_machines();
                let before = self.usage_by_machine.len();
                self.usage_by_machine.retain(|m, _| machines.contains(m));
                if self.usage_by_machine.len() != before {
                    self.usage = usage::merge(self.usage_by_machine.values().flatten().cloned());
                }
                Task::batch([
                    self.read_usage(machines, false),
                    Task::perform(tokio::time::sleep(usage::POLL_INTERVAL), |_| {
                        Event::UsageTick
                    }),
                ])
            }
            Event::UsageAfterTurn(machines) => self.read_usage(machines, false),
            Event::UsageRefresh => {
                let machines = self.usage_machines();
                self.read_usage(machines, true)
            }
            Event::UsageRead(machine, answer) => {
                self.usage_pending = self.usage_pending.saturating_sub(1);
                if let Some(reading) = answer {
                    self.usage_own_status_line
                        .insert(machine.clone(), reading.own_status_line);
                    self.usage_by_machine.insert(machine, reading.accounts);
                    self.usage = usage::merge(self.usage_by_machine.values().flatten().cloned());
                    self.usage_read_at = Some(Instant::now());
                }
                Task::none()
            }
            Event::ToggleUsage => {
                if self.usage_open {
                    return self.update(Event::CloseUsage);
                }
                // Opening is the on-demand read: the card shows what was
                // known and corrects itself when the machines answer.
                self.usage_open = true;
                let machines = self.usage_machines();
                Task::batch([self.read_usage(machines, true), TerminalView::unfocus()])
            }
            Event::CloseUsage => {
                self.usage_open = false;
                self.focus_selected_terminal()
            }
            Event::SessionsTick => {
                // Hosts with something a new session could belong to — one
                // round trip per host, however many projects live there.
                let now = Instant::now();
                let hosts: BTreeSet<String> = self
                    .projects
                    .iter()
                    .filter(|p| matches!(p.phase, Phase::Ready))
                    .filter(|p| p.entries.iter().any(|e| e.adoptable(now)))
                    .filter_map(|p| p.location.host().map(String::from))
                    .collect();
                let mut tasks: Vec<_> = hosts
                    .into_iter()
                    .map(|host| {
                        let asked_at = Instant::now();
                        Task::perform(
                            tokio::task::spawn_blocking({
                                let host = host.clone();
                                move || remote::list_live_sessions(&host)
                            }),
                            move |joined| Event::SessionsListed {
                                host,
                                asked_at,
                                sessions: joined.unwrap_or_default(),
                            },
                        )
                    })
                    .collect();
                tasks.push(Task::perform(
                    tokio::time::sleep(SESSIONS_POLL_INTERVAL),
                    |_| Event::SessionsTick,
                ));
                Task::batch(tasks)
            }
            Event::SessionsListed {
                host,
                asked_at,
                sessions,
            } => {
                for pidx in 0..self.projects.len() {
                    let project = &self.projects[pidx];
                    if !matches!(project.phase, Phase::Ready)
                        || project.location.host() != Some(host.as_str())
                    {
                        continue;
                    }
                    let key = project.key();
                    let found: Vec<usize> = (0..project.entries.len())
                        .filter(|&i| {
                            let entry = &project.entries[i];
                            entry.adoptable(asked_at) && {
                                let name = remote::remote_session_name(&key, &entry.config.name);
                                sessions.iter().any(|s| s.name == name)
                            }
                        })
                        .collect();
                    for index in found {
                        self.adopt(pidx, index);
                    }
                }
                Task::none()
            }
            Event::GitPolled {
                project,
                read_at,
                status,
                diffstat,
                fetched,
            } => {
                if fetched {
                    // Even when the project is gone — a leaked id would
                    // block nothing (ids are never reused), but keep the
                    // set honest.
                    self.git_fetching.remove(&project);
                }
                self.apply_git(project, read_at, status, diffstat);
                Task::none()
            }
            Event::GitSync => self.start_git_sync(),
            Event::GitSynced { project, result } => {
                let active = self.active_project().map(|p| p.id) == Some(project);
                let mut tasks = Vec::new();
                if let Err(detail) = result {
                    // A failure surfaces even if the user has moved on, but
                    // then it must say WHOSE sync failed — an unattributed
                    // notice reads as the active project's, and its "resolve
                    // it manually" hint would open the wrong repo.
                    let heading = match (active, self.project_index(project)) {
                        (false, Some(pidx)) => {
                            format!("Sync Failed \u{2014} {}", self.projects[pidx].name)
                        }
                        _ => String::from("Sync Failed"),
                    };
                    tasks.push(self.notify_git_failure(&heading, &detail));
                }
                // Repaint the counters from what the sync actually left
                // behind, not from what we assumed it would — even a failed
                // sync may have fetched. The id STAYS in `git_syncing` until
                // this poll lands: released here, the chip redisplays the
                // pre-sync ↓↑ for the second or two the refresh takes — "the
                // sync did nothing", then a blink as they vanish. Aimed at
                // the synced project's own location rather than through
                // `poll_git`'s active-project read, so a sync finished in
                // the background settles its own card too.
                match self.project_index(project) {
                    Some(pidx) => {
                        let location = self.projects[pidx].location.clone();
                        tasks.push(Self::query_git_task(
                            location,
                            false,
                            move |read_at, status, diffstat| Event::GitSyncSettled {
                                project,
                                read_at,
                                status,
                                diffstat,
                            },
                        ));
                    }
                    // Closed mid-sync: nothing to settle, and a leftover id
                    // would keep the spinner chain ticking for nobody.
                    None => {
                        self.git_syncing.remove(&project);
                    }
                }
                Task::batch(tasks)
            }
            Event::GitSyncSettled {
                project,
                read_at,
                status,
                diffstat,
            } => {
                // Only the settle poll releases the spinner — it hands over
                // to the numbers landing in this same event, never to stale
                // ones. A `GitPolled` arriving mid-sync keeps updating the
                // (hidden) counters without ending the wait.
                self.git_syncing.remove(&project);
                self.apply_git(project, read_at, status, diffstat);
                Task::none()
            }
            Event::OpenGitChanges => self.open_git_changes(),
            Event::NoticeDismiss => {
                self.notice = None;
                self.focus_selected_terminal()
            }
            Event::ToastExpire(id) => {
                if self.toast.as_ref().is_some_and(|t| t.id == id) {
                    self.toast = None;
                }
                Task::none()
            }
            Event::ToastDismiss => {
                self.toast = None;
                Task::none()
            }
            Event::ToastOpen(path) => {
                if let Err(e) = open::that(&path) {
                    log::error!("open {}: {e}", path.display());
                }
                self.toast = None;
                Task::none()
            }
            Event::FileReceived { project, result } => match result {
                Ok(path) => {
                    log::info!("MCP: file from '{project}' → {}", path.display());
                    self.show_toast(Toast::file(&project, path))
                }
                Err(e) => {
                    log::warn!("MCP: send_file in '{project}' failed: {e}");
                    Task::none()
                }
            },
            Event::UpdateChecked(found) => {
                // A pending restart already has the new version on disk;
                // offering to download it again would be a step backwards.
                if let Some((info, can_install)) = found
                    && !matches!(self.update_badge, UpdateBadge::RestartRequired)
                {
                    log::info!("update available: v{}", info.latest_version);
                    self.update_can_install = can_install;
                    self.update_badge = UpdateBadge::Available(info);
                }
                // A pending restart ends the chain: nothing a later check
                // finds could be shown until the relaunch, which checks.
                if matches!(self.update_badge, UpdateBadge::RestartRequired) {
                    return Task::none();
                }
                Task::perform(tokio::time::sleep(update::RECHECK_INTERVAL), |_| {
                    Event::UpdateRecheck
                })
            }
            Event::UpdateRecheck => update_check_task(),
            Event::BinaryReplacedTick => {
                if update::binary_replaced() {
                    log::info!("binary replaced on disk; prompting for restart");
                    self.update_badge = UpdateBadge::RestartRequired;
                    // The poll stops on first hit: the answer can't change
                    // back.
                    return Task::none();
                }
                Task::perform(tokio::time::sleep(Duration::from_secs(30)), |_| {
                    Event::BinaryReplacedTick
                })
            }
            Event::OpenUpdateCard => {
                let card = match &self.update_badge {
                    UpdateBadge::Hidden => return Task::none(),
                    UpdateBadge::Available(info) => UpdateCard::Available {
                        info: info.clone(),
                        can_install: self.update_can_install,
                    },
                    UpdateBadge::RestartRequired => UpdateCard::Installed,
                };
                self.update_card = Some(card);
                // The modal grab, as for every card: keys answer the card,
                // not the terminal under it.
                TerminalView::unfocus()
            }
            Event::UpdateCardDismiss => {
                // The install stage has no Later: the worker is mid-pkexec
                // and nothing on this side can stop it.
                if matches!(self.update_card, Some(UpdateCard::Installing)) {
                    return Task::none();
                }
                self.update_card = None;
                self.focus_selected_terminal()
            }
            Event::UpdateViewRelease => {
                if let UpdateBadge::Available(info) = &self.update_badge
                    && let Err(e) = open::that(&info.release_url)
                {
                    log::warn!("open release page: {e}");
                }
                self.update_card = None;
                self.focus_selected_terminal()
            }
            Event::UpdateInstall => {
                let Some(UpdateCard::Available {
                    info,
                    can_install: true,
                }) = &self.update_card
                else {
                    return Task::none();
                };
                let Some(url) = info.deb_url.clone() else {
                    return Task::none();
                };
                self.update_card = Some(UpdateCard::Installing);
                // Download, then one polkit prompt; both block, so a worker.
                Task::perform(
                    tokio::task::spawn_blocking(move || {
                        let path = update::download_deb(VERSION, &url)?;
                        let result = update::install_deb(&path);
                        let _ = std::fs::remove_file(&path);
                        result
                    }),
                    |joined| {
                        Event::UpdateInstalled(
                            joined.unwrap_or_else(|e| Err(format!("Install thread failed: {e}"))),
                        )
                    },
                )
            }
            Event::UpdateInstalled(result) => match result {
                Ok(()) => {
                    // What the chip means from now on, should the restart
                    // fail: the download already happened.
                    self.update_badge = UpdateBadge::RestartRequired;
                    // "Install and restart" was the click; no second one.
                    self.update(Event::UpdateRestart)
                }
                Err(msg) => {
                    self.update_card = None;
                    self.notice = Some(("Update failed".into(), msg));
                    Task::none()
                }
            },
            Event::UpdateRestart => {
                self.update_card = None;
                match update::restart() {
                    // The relauncher waits for this process to exit before
                    // starting the new one, so quitting is what triggers it
                    // — through the normal close path, so the window
                    // geometry is saved and the mic bridge torn down.
                    Ok(()) => iced::window::oldest().map(Event::UpdateQuit),
                    // Surfaced, not just logged: a silent failure here reads
                    // as the button doing nothing at all.
                    Err(msg) => {
                        log::error!("Restart failed: {msg}");
                        self.notice = Some((
                            "Could not restart".into(),
                            format!(
                                "{msg}\n\nThe update is installed — quit and start TuxFlow again to use it."
                            ),
                        ));
                        Task::none()
                    }
                }
            }
            Event::UpdateQuit(id) => match id {
                Some(id) => Task::done(Event::WindowCloseRequested(id)),
                None => Task::none(),
            },
            Event::GitMsg(msg) => self.update_git_view(msg),
            Event::ClearTerminal => {
                if let Some(project) = self.projects.get_mut(self.active)
                    && let Some(entry) = project.entries.get_mut(project.selected)
                    && let Some(terminal) = entry.terminal.as_mut()
                {
                    terminal.clear();
                }
                Task::none()
            }
            Event::PortsPollTick(project) => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                let sessions: Vec<String> = self.projects[pidx]
                    .entries
                    .iter()
                    .filter(|e| e.is_running())
                    .filter_map(|e| e.remote_session.clone())
                    .collect();
                let host = self.projects[pidx].location.host().map(String::from);
                match (host, sessions.is_empty()) {
                    (Some(host), false) => Task::perform(
                        tokio::task::spawn_blocking(move || {
                            remote::ports::session_ports(&host, &sessions)
                        }),
                        move |joined| Event::PortsPolled {
                            project,
                            session_ports: joined.unwrap_or_default(),
                        },
                    ),
                    _ => {
                        self.projects[pidx].poll_interval = POLL_SLOW;
                        self.schedule_poll(pidx)
                    }
                }
            }
            Event::PortsPolled {
                project,
                session_ports,
            } => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                let mut opened = false;
                let proj = &mut self.projects[pidx];
                for (session, ports) in &session_ports {
                    let ours = proj
                        .entries
                        .iter()
                        .any(|e| e.remote_session.as_deref() == Some(session));
                    if ours {
                        opened |= proj.forward_exact(session, ports);
                    }
                }
                proj.poll_interval = if opened {
                    POLL_FAST
                } else {
                    (proj.poll_interval * 2).min(POLL_SLOW)
                };
                self.schedule_poll(pidx)
            }
            Event::TmuxClipPrimed { host, hash } => {
                self.clip_priming.remove(&host);
                if let Some(hash) = hash {
                    // Every project that opened while the fetch was out and
                    // has published nothing since.
                    for project in &mut self.projects {
                        if project.location.host() == Some(host.as_str()) && project.clip_seen == 0
                        {
                            project.clip_seen = hash;
                        }
                    }
                }
                Task::none()
            }
            Event::TmuxClipFetched {
                project,
                route,
                buf,
            } => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                let Some(buf) = buf else {
                    log::debug!("clipboard bridge: no tmux buffer");
                    return Task::none();
                };
                // The age and hash gates, shared with GTK through core: a
                // gesture publishes only a buffer tmux made FOR it, never
                // the same text twice; the explicit route takes any age
                // and skips the record, exactly as GTK passes seen: None.
                let seen = match route {
                    remote::ClipRoute::Selection => Some(self.projects[pidx].clip_seen),
                    remote::ClipRoute::ExplicitCopy => None,
                };
                let Some(hash) = remote::tmux_buffer_publishable(&buf, route, seen) else {
                    log::debug!(
                        "clipboard bridge: not publishing ({}s old, {route:?})",
                        buf.age.as_secs()
                    );
                    return Task::none();
                };
                if route == remote::ClipRoute::Selection {
                    self.projects[pidx].clip_seen = hash;
                }
                log::debug!(
                    "clipboard bridge: copied {} bytes ({route:?})",
                    buf.text.len()
                );
                // A selection belongs in PRIMARY too — that's where a
                // local drag puts it, so middle-click paste behaves the
                // same on a remote pane as on a local one.
                let mut tasks = vec![iced::clipboard::write(buf.text.clone())];
                if route == remote::ClipRoute::Selection {
                    tasks.push(iced::clipboard::write_primary(buf.text));
                }
                Task::batch(tasks)
            }
            Event::AutoOpenDue {
                term,
                generation,
                epoch,
            } => self.auto_open_probe(term, generation, epoch),
            Event::AutoOpenHostProbed {
                term,
                generation,
                epoch,
                listeners,
            } => self.auto_open_host_probed(term, generation, epoch, listeners),
            Event::AutoOpenProbed {
                term,
                generation,
                epoch,
                ready,
            } => {
                let Some((pidx, index)) = self.auto_open_target(term, generation, epoch) else {
                    return Task::none();
                };
                let capped = self.projects[pidx].entries[index]
                    .auto_open_since
                    .is_some_and(|since| since.elapsed() >= AUTO_OPEN_CAP);
                if ready || capped {
                    if !ready {
                        log::info!("auto-open: a port never answered, opening anyway");
                    }
                    self.open_in_browser(pidx, index);
                    return Task::none();
                }
                Task::perform(tokio::time::sleep(AUTO_OPEN_PROBE_RETRY), move |_| {
                    Event::AutoOpenDue {
                        term,
                        generation,
                        epoch,
                    }
                })
            }
            Event::Hotkey(iced::keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                // Hotkey capture owns the keyboard while recording.
                if let Some(state) = &mut self.settings_ui
                    && let Some(action) = state.capturing
                {
                    return self.finish_capture(action, &key, modifiers);
                }
                // Esc peels overlays top-down: notice, confirmation card,
                // context menu, then the full-pane views like the other
                // panels.
                if matches!(
                    key.as_ref(),
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape)
                ) {
                    if self.notice.is_some() {
                        self.notice = None;
                        return self.focus_selected_terminal();
                    }
                    if self.update_card.is_some() {
                        return self.update(Event::UpdateCardDismiss);
                    }
                    if self.confirm.is_some() {
                        self.confirm = None;
                        return self.focus_selected_terminal();
                    }
                    if self.context_menu.is_some() {
                        self.context_menu = None;
                        return self.focus_selected_terminal();
                    }
                    if self.usage_open {
                        return self.update(Event::CloseUsage);
                    }
                    if self.settings_ui.is_some() {
                        self.settings_ui = None;
                        return Task::none();
                    }
                    // The commit box is a text_editor, which eats the first
                    // Esc to unfocus itself. The second reaches here and
                    // closes the view.
                    if self.git_ui.is_some() {
                        self.git_ui = None;
                        return self.focus_selected_terminal();
                    }
                    // The card first, then the view under it. Its fields
                    // eat the first Esc to unfocus, as everywhere here.
                    if let Some(state) = &mut self.schedule_ui {
                        if state.editor.take().is_some() {
                            return Task::none();
                        }
                        return self.close_schedule();
                    }
                    // The two add forms are full-pane views like the ones
                    // above, so Esc closes them the same way. Their text
                    // fields eat the first Esc to unfocus, as everywhere
                    // else in this shell.
                    if self.add_project.is_some() {
                        self.add_project = None;
                        return self.focus_selected_terminal();
                    }
                    if self.add_command.is_some() {
                        self.add_command = None;
                        return self.focus_selected_terminal();
                    }
                    if self.add_ssh.is_some() {
                        self.add_ssh = None;
                        return self.focus_selected_terminal();
                    }
                    if self.edit_project.is_some() {
                        self.edit_project = None;
                        return self.focus_selected_terminal();
                    }
                }
                // While a modal layer is up, the remaining chords stay
                // dead: they act on the SELECTION, and reordering or
                // closing processes under a "Delete 'dev'?" card silently
                // retargets what Proceed is about to delete. GTK's popover
                // and AlertDialog are grabs; this is that grab's keyboard
                // half (the unfocus on raise is the terminal half).
                if self.notice.is_some()
                    || self.update_card.is_some()
                    || self.confirm.is_some()
                    || self.context_menu.is_some()
                    || self.usage_open
                {
                    return Task::none();
                }
                // Palette navigation first (its input consumes typing but
                // not Esc/arrows).
                if self.palette_open {
                    // GTK's FocusTerminal hides the palette first; so does
                    // its chord here (Ctrl+Right by default).
                    if self.app_keys.action_for(&key, modifiers) == Some(AppAction::FocusTerminal) {
                        return self.close_palette();
                    }
                    return match key.as_ref() {
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) => {
                            self.close_palette()
                        }
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::ArrowUp) => {
                            self.palette_index = self.palette_index.saturating_sub(1);
                            self.palette_snap()
                        }
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::ArrowDown) => {
                            let max = self.palette_matches().len().saturating_sub(1);
                            self.palette_index = (self.palette_index + 1).min(max);
                            self.palette_snap()
                        }
                        _ => Task::none(),
                    };
                }
                if self.search_open
                    && matches!(
                        key.as_ref(),
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape)
                    )
                {
                    return self.update(Event::SearchClose);
                }
                if self.filter_open
                    && matches!(
                        key.as_ref(),
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape)
                    )
                {
                    return self.toggle_filter();
                }
                if let Some(action) = self.app_keys.action_for(&key, modifiers) {
                    return self.apply_action(action);
                }
                match key.as_ref() {
                    // GTK's hardcoded branch beside the configurable Paste
                    // chord (`AppAction::Paste` above): plain Ctrl+V on a
                    // remote AGENT terminal, where start() rebinds it to
                    // the widget's Paste. Reaching here means the widget
                    // found no text to paste — the clipboard holds an image,
                    // copied files (fork patch 37) or nothing; the guard
                    // keeps a stray unfocused chord from typing into a
                    // terminal it was never aimed at.
                    iced::keyboard::Key::Character(c)
                        if c.eq_ignore_ascii_case("v")
                            && modifiers.control()
                            && !modifiers.shift()
                            && self.remote_agent_selected() =>
                    {
                        self.paste_image()
                    }
                    _ => Task::none(),
                }
            }
            Event::Hotkey(_) => Task::none(),
            Event::SearchQueryChanged(query) => {
                self.search_query = query;
                if self.search_query.is_empty() {
                    self.search_hit = None;
                    self.send_search(BackendCommand::SearchClear);
                } else {
                    let cmd = BackendCommand::SearchNext(
                        self.search_query.clone(),
                        SearchDirection::Left,
                    );
                    self.send_search(cmd);
                }
                Task::none()
            }
            Event::SearchStep(direction) => {
                if !self.search_query.is_empty() {
                    let cmd = BackendCommand::SearchNext(self.search_query.clone(), direction);
                    self.send_search(cmd);
                }
                Task::none()
            }
            Event::SearchSubmit => {
                // GTK's terminal_search: Enter = next, Shift+Enter = previous.
                // iced's text_input publishes one submit with no modifiers,
                // so Shift is read off the tracked modifier state instead.
                let direction = if self.shift_held {
                    SearchDirection::Right
                } else {
                    SearchDirection::Left
                };
                log::debug!("search submit: {direction:?} (shift {})", self.shift_held);
                self.update(Event::SearchStep(direction))
            }
            Event::SearchClose => {
                self.search_open = false;
                self.search_query.clear();
                self.search_hit = None;
                self.send_search(BackendCommand::SearchClear);
                self.focus_selected_terminal()
            }
            Event::PaletteInput(value) => {
                self.palette_query = value;
                self.palette_index = 0;
                Task::none()
            }
            Event::PaletteSubmit => {
                // Ctrl+Return is GTK's focus-terminal alias, and its window
                // controller runs in the capture phase — so in the palette
                // it hides the palette without picking anything. Here the
                // text_input has already turned the chord into a submit.
                if self.ctrl_held {
                    return self.close_palette();
                }
                let target = self
                    .palette_matches()
                    .get(self.palette_index)
                    .map(|row| row.entry.clone());
                match target {
                    Some(entry) => self.activate_palette(entry),
                    None => self.close_palette(),
                }
            }
            Event::PaletteActivate(entry) => self.activate_palette(entry),
            Event::PaletteClose => match self.palette_open {
                true => self.close_palette(),
                false => Task::none(),
            },
            Event::ImagePasted {
                project,
                term,
                run,
                result,
            } => {
                match result {
                    Ok(bytes) => {
                        // Only if the run that asked is still the one on the
                        // other end — a restart between paste and upload
                        // must not type a stale path into the fresh run.
                        let target = self.project_index(project).and_then(|pidx| {
                            self.projects[pidx]
                                .entries
                                .iter_mut()
                                .find(|e| e.term_id == Some(term) && e.run_id == run)
                                .filter(|e| e.is_running())
                                .and_then(|e| e.terminal.as_mut())
                        });
                        if let Some(terminal) = target {
                            terminal.handle(iced_term::Command::ProxyToBackend(
                                BackendCommand::Write(bytes),
                            ));
                        }
                    }
                    Err(e) => log::error!("image paste failed: {e}"),
                }
                Task::none()
            }
            Event::ComposerAction(action) => {
                self.composer.perform(action);
                Task::none()
            }
            Event::ComposerPaste => iced::clipboard::read().map(Event::ComposerClipboard),
            Event::ComposerClipboard(text) => match text {
                Some(text) if !text.is_empty() => {
                    self.composer
                        .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                            std::sync::Arc::new(text),
                        )));
                    Task::none()
                }
                _ => self.composer_attach_image(),
            },
            Event::ComposerSend => {
                // Ctrl+Return: GTK's capture-phase focus-terminal alias wins
                // over the composer's own Enter, so it leaves the draft in
                // place and moves focus.
                if self.ctrl_held {
                    return self.focus_selected_terminal();
                }
                // The composer types into the selected terminal like the
                // GTK composer_bar does via feed_child — local input beats
                // ssh typing latency for remote agents.
                let Some((project, term, run)) = self.selected_run() else {
                    return Task::none();
                };
                let text = self.composer.text().trim_end().to_string();
                if text.is_empty() && self.composer_attachments.is_empty() {
                    return Task::none();
                }
                // GTK's deliver_composed: each attachment goes first through
                // the agent's NATIVE route (staged as its clipboard, then
                // Ctrl+V — Claude shows [Image #N] rather than a path),
                // then the text in one bracketed paste (a newline inside it
                // inserts, so a multi-line draft stays one message), then
                // Enter.
                let remaining: std::collections::VecDeque<Attachment> =
                    std::mem::take(&mut self.composer_attachments).into();
                self.composer = text_editor::Content::new();
                self.composer_context = None;
                self.composer_deliver(project, term, run, remaining, text, false)
            }
            Event::ComposerAttach {
                project,
                term,
                result,
            } => {
                match result {
                    // Only for the selection it was pasted into — a switch
                    // mid-upload must not attach a host's path to a local
                    // agent, or another project's.
                    Ok(att)
                        if self
                            .selected_run()
                            .is_some_and(|(p, t, _)| (p, t) == (project, term)) =>
                    {
                        log::info!(
                            "composer: attached {} ({}x{})",
                            att.path,
                            att.width,
                            att.height
                        );
                        self.composer_attachments.push(att);
                        self.composer_context = Some((project, term));
                    }
                    Ok(att) => {
                        log::info!("composer: attachment {} dropped, selection moved", att.path)
                    }
                    Err(e) => log::warn!("composer image paste failed: {e}"),
                }
                Task::none()
            }
            Event::ComposerRemoveAttachment(i) => {
                if i < self.composer_attachments.len() {
                    self.composer_attachments.remove(i);
                }
                if self.composer_attachments.is_empty() {
                    self.composer_context = None;
                }
                Task::none()
            }
            Event::ComposerDeliver {
                project,
                term,
                run,
                remaining,
                text,
                after,
            } => self.composer_deliver(project, term, run, remaining, text, after),
            Event::ComposerStaged {
                project,
                term,
                run,
                remaining,
                text,
                result,
            } => {
                match result {
                    Ok(()) => self.write_to_run(project, term, run, vec![0x16]),
                    Err(e) => log::error!("composer send: staging attachment failed: {e}"),
                }
                Task::perform(tokio::time::sleep(COMPOSER_INGEST), move |_| {
                    Event::ComposerDeliver {
                        project,
                        term,
                        run,
                        remaining,
                        text,
                        after: true,
                    }
                })
            }
            Event::ComposerEnter { project, term, run } => {
                self.write_to_run(project, term, run, vec![b'\r']);
                Task::none()
            }
            Event::InstanceOpen(keys) => {
                let mut tasks = Vec::new();
                for key in keys {
                    match self.projects.iter().position(|p| p.location.key() == key) {
                        Some(idx) => tasks.push(self.activate_project(idx)),
                        None => {
                            log::info!("instance: opening {key}");
                            if !self.saved.directories.iter().any(|d| d == &key) {
                                self.place_new_project(&key);
                            }
                            tasks.push(self.open_new_project(&key));
                        }
                    }
                }
                // GTK's `activate`: the window comes forward whether or not
                // anything was opened.
                tasks.push(iced::window::oldest().and_then(iced::window::gain_focus));
                Task::batch(tasks)
            }
            Event::NotificationClicked(term) => {
                // The window comes forward whatever the click finds; the
                // process may have been deleted since it notified.
                let raise = iced::window::oldest().and_then(iced::window::gain_focus);
                let Some((pidx, index)) = self.entry_for_term(term) else {
                    return raise;
                };
                // Under a card the selection is what the card acts on (the
                // chord gate's reason), so the card keeps it. A context
                // menu is transient, and Settings saves per change, so
                // both give way; Git Changes and the forms hold typing
                // and close only by the usual project-switch rules.
                if self.notice.is_some() || self.update_card.is_some() || self.confirm.is_some() {
                    return raise;
                }
                self.context_menu = None;
                self.usage_open = false;
                self.settings_ui = None;
                self.schedule_ui = None;
                let project = self.projects[pidx].id;
                let select = self.update(Event::SelectProcess { project, index });
                Task::batch([raise, select])
            }
            Event::OpenBadge => {
                if let Some(project) = self.active_project()
                    && let Some(entry) = project.entries.get(project.selected)
                {
                    open_badge(project, entry);
                }
                Task::none()
            }
            Event::OpenBadgeFor { project, index } => {
                if let Some(pidx) = self.project_index(project)
                    && let Some(entry) = self.projects[pidx].entries.get(index)
                {
                    open_badge(&self.projects[pidx], entry);
                }
                Task::none()
            }
            Event::OpenAddProject => {
                // The host list is read once per raise, not per frame — it is
                // a file read, and the picker is rebuilt on every keystroke.
                //
                // The epoch stride keeps this instance's stamps disjoint from
                // every earlier one's: in-flight listings and probes outlive
                // a closed form, and with counters restarting at 0 a reopened
                // form would accept the abandoned instance's replies as its
                // own — up to and including a Configure stage for the
                // previously typed project.
                self.add_form_epoch += 1 << 32;
                self.schedule_ui = None;
                self.add_project = Some(add_project::State::new(
                    ssh::parse_ssh_config(),
                    self.add_form_epoch,
                ));
                self.add_command = None;
                self.add_ssh = None;
                self.edit_project = None;
                Task::none()
            }
            Event::AddProjectMsg(msg) => self.update_add_project(msg),
            Event::OpenAddCommand { project, agent } => {
                let Some(pidx) = self.project_index(project) else {
                    return Task::none();
                };
                // Submit adds to the ACTIVE project, so raising the form on
                // another card has to switch to it first (as selecting one
                // of its processes would).
                let switched = self.active != pidx;
                self.active = pidx;
                self.schedule_ui = None;
                self.add_command = Some(ProcessForm {
                    name: String::new(),
                    command: String::new(),
                    working_dir: String::new(),
                    agent,
                    name_touched: false,
                    start_with_project: false,
                    auto_restart: false,
                    open_in_browser: false,
                    watch: String::new(),
                    editing: None,
                    original_category: if agent {
                        ProcessCategory::Agent
                    } else {
                        ProcessCategory::Command
                    },
                    error: None,
                    hand_task: None,
                });
                // Mutually exclusive with the other form panes (see
                // `open_edit_form`).
                self.add_project = None;
                self.add_ssh = None;
                self.edit_project = None;
                if switched {
                    self.poll_git_fetch()
                } else {
                    Task::none()
                }
            }
            Event::OpenEditProcess => {
                if let Some(project) = self.active_project() {
                    let (pidx, index) = (self.active, project.selected);
                    self.open_edit_form(pidx, index);
                }
                Task::none()
            }
            Event::FormWorkingDir(v) => {
                if let Some(form) = &mut self.add_command {
                    form.working_dir = v;
                }
                Task::none()
            }
            Event::FormWatch(v) => {
                if let Some(form) = &mut self.add_command {
                    form.watch = v;
                }
                Task::none()
            }
            Event::FormToggleStartWith(v) => {
                if let Some(form) = &mut self.add_command {
                    form.start_with_project = v;
                }
                Task::none()
            }
            Event::FormToggleAutoRestart(v) => {
                if let Some(form) = &mut self.add_command {
                    form.auto_restart = v;
                }
                Task::none()
            }
            Event::FormToggleOpenBrowser(v) => {
                if let Some(form) = &mut self.add_command {
                    form.open_in_browser = v;
                }
                Task::none()
            }
            Event::DeleteProcess => {
                let Some(form) = self.add_command.take() else {
                    return Task::none();
                };
                let Some((project_id, index)) = form.editing else {
                    return Task::none();
                };
                let Some(pidx) = self.project_index(project_id) else {
                    return Task::none();
                };
                self.delete_process(pidx, index);
                Task::none()
            }
            Event::AddCommandName(value) => {
                if let Some(form) = &mut self.add_command {
                    // An emptied field goes back to being the preset's to
                    // fill, so clearing it and picking another agent works.
                    form.name_touched = !value.trim().is_empty();
                    form.name = value;
                    form.error = None;
                }
                Task::none()
            }
            Event::AgentPreset(index) => {
                let taken: Vec<String> = self
                    .active_project()
                    .map(|p| p.entries.iter().map(|e| e.config.name.clone()).collect())
                    .unwrap_or_default();
                if let Some(form) = &mut self.add_command
                    && let Some(preset) = agents::AGENT_PRESETS.get(index)
                {
                    form.command = preset.command.to_string();
                    if !form.name_touched {
                        form.name = agents::unique_agent_name(&taken, preset.slug);
                    }
                }
                Task::none()
            }
            Event::AddCommandCommand(value) => {
                if let Some(form) = &mut self.add_command {
                    form.command = value;
                    form.error = None;
                }
                Task::none()
            }
            Event::AddCommandCancel => {
                self.add_command = None;
                Task::none()
            }
            Event::OpenAddSsh(project) => self.open_add_ssh(project),
            Event::AddSshMsg(msg) => self.update_add_ssh(msg),
            Event::OpenEditProject(project) => self.open_edit_project(project),
            Event::EditProjectMsg(msg) => self.update_edit_project(msg),
            Event::EditProjectDetected {
                project,
                stamp,
                full,
            } => {
                self.edit_project_detected(project, stamp, full);
                Task::none()
            }
            Event::AddCommandSubmit => {
                let Some(form) = self.add_command.take() else {
                    return Task::none();
                };
                if let Some((project_id, index)) = form.editing {
                    // Edit: persist as the custom command that overrides
                    // same-named detection on every future load.
                    let Some(pidx) = self.project_index(project_id) else {
                        return Task::none();
                    };
                    if self.projects[pidx].entries.get(index).is_none() {
                        return Task::none();
                    }
                    let name = form.name.trim().to_string();
                    let command = form.command.trim().to_string();
                    if name.is_empty() || command.is_empty() {
                        let mut form = form;
                        form.error = Some(String::from("A name and a command are both required."));
                        self.add_command = Some(form);
                        return Task::none();
                    }
                    let taken = self.projects[pidx]
                        .entries
                        .iter()
                        .enumerate()
                        .any(|(i, e)| i != index && e.config.name == name);
                    if taken {
                        let mut form = form;
                        form.error = Some(format!(
                            "A process named \u{201c}{name}\u{201d} already exists in this project."
                        ));
                        self.add_command = Some(form);
                        return Task::none();
                    }
                    let wd = form.working_dir.trim();
                    let working_dir = if wd.is_empty() {
                        None
                    } else {
                        Some(wd.to_string())
                    };
                    let mut config = self.projects[pidx].entries[index].config.clone();
                    let old_name = config.name.clone();
                    let name_changed = old_name != name;
                    // GTK's edit handler kills a running process before the
                    // edit and respawns it after, on every Save. Ported for
                    // the edits a running process cannot absorb — its name
                    // (a remote session is NAMED after it), command and
                    // working directory. A flag flip alone leaves it be:
                    // toggling "Restart on crash" on a busy agent must not
                    // kill its session. Restart-backoff and reconnect count
                    // as live too — their timer would otherwise respawn
                    // under the new name and orphan the host-side session.
                    let respawn = name_changed
                        || config.command != command
                        || config.working_dir != working_dir;
                    let live = !matches!(
                        self.projects[pidx].entries[index].status,
                        Status::Stopped | Status::Crashed(_)
                    );
                    if live && respawn {
                        self.stop(pidx, index);
                    }
                    config.name = name.clone();
                    config.command = command;
                    config.working_dir = working_dir;
                    config.start_with_project = form.start_with_project;
                    config.auto_restart = form.auto_restart;
                    config.open_in_browser = form.open_in_browser;
                    // A pattern edit needs no respawn: the watcher
                    // subscription is keyed on the patterns and rebuilds
                    // itself on the next frame.
                    config.restart_when_changed = watch::parse_patterns(&form.watch);
                    let key = self.projects[pidx].key();
                    if name_changed {
                        // GTK's mark_process_deleted + save_custom_command:
                        // the old name's custom copy goes, and its deletion
                        // record keeps detection from resurrecting the old
                        // name beside the renamed one on the next load.
                        // The new name stops being "deleted" (a detected
                        // process removed earlier) — it is present now —
                        // and stops being auto-named: the user chose it.
                        self.saved.remove_custom_command(&key, &old_name);
                        self.saved.add_deleted_process(&key, &old_name);
                        self.saved.unmark_process_deleted(&key, &name);
                        self.projects[pidx].ports.rename(&old_name, &name);
                        config.auto_named = false;
                    }
                    self.saved.add_custom_command(&key, config.clone());
                    // Saved now, so it stays: a throwaway the user edited
                    // is one they mean to keep.
                    self.projects[pidx].entries[index].throwaway = false;
                    self.projects[pidx].entries[index].config = config;
                    if name_changed {
                        self.persist_process_order(pidx);
                    }
                    if live && respawn {
                        return self.start_fresh(pidx, index);
                    }
                    return Task::none();
                }
                let (name, command) = (form.name.trim().to_string(), form.command.trim());
                if name.is_empty() || command.is_empty() {
                    let mut form = form;
                    form.error = Some(String::from("A name and a command are both required."));
                    self.add_command = Some(form);
                    return Task::none();
                }
                let pidx = self.active;
                let Some(project) = self.projects.get(pidx) else {
                    // No project to add to — nothing the form can do.
                    return Task::none();
                };
                if project.entries.iter().any(|e| e.config.name == name) {
                    // Refuse, but KEEP the form: taking it down here threw
                    // away everything typed, with no hint why.
                    let mut form = form;
                    form.error = Some(format!(
                        "A process named \u{201c}{name}\u{201d} already exists in this project."
                    ));
                    self.add_command = Some(form);
                    return Task::none();
                }
                let wd = form.working_dir.trim();
                let config = ProcessConfig {
                    name,
                    command: command.to_string(),
                    working_dir: if wd.is_empty() {
                        None
                    } else {
                        Some(wd.to_string())
                    },
                    start_with_project: form.start_with_project,
                    auto_restart: form.auto_restart,
                    open_in_browser: form.open_in_browser,
                    restart_when_changed: watch::parse_patterns(&form.watch),
                    env: Default::default(),
                    category: if form.agent {
                        ProcessCategory::Agent
                    } else {
                        ProcessCategory::Command
                    },
                    // An agent left at the preset's name (`claude`,
                    // `claude-2`) is auto-named, as GTK's were: its row
                    // follows the task title the agent sets. A typed name
                    // is the user's and stays.
                    auto_named: form.agent && !form.name_touched,
                    display_name: None,
                };
                // Persist as a custom command — survives restarts and
                // overrides same-named detection, like the GTK dialogs.
                let key = self.projects[pidx].key();
                self.saved.add_custom_command(&key, config.clone());
                // Added from a task card: its first message is the task.
                let handed = form
                    .hand_task
                    .as_deref()
                    .and_then(|id| Some((id, self.schedule.get(id)?)))
                    .filter(|(_, task)| task.project == key)
                    .and_then(|(id, task)| {
                        let prompt = tuxflow_core::mcp::tasks::agent_prompt(id, task);
                        Some((
                            agents::initial_prompt_command(&config.command, &prompt)?,
                            task.title.clone(),
                        ))
                    });
                self.projects[pidx].entries.push(ProcessEntry::new(config));
                let index = self.projects[pidx].entries.len() - 1;
                let toast = match handed {
                    Some((command, title)) => {
                        self.projects[pidx].entries[index].command_override = Some(command);
                        self.ensure_expanded(pidx);
                        let label = self.projects[pidx].entries[index].label().to_string();
                        self.show_toast(Toast::task(&format!("Task handed to {label}"), title))
                    }
                    None => Task::none(),
                };
                let start = self.start_fresh(pidx, index);
                Task::batch([start, toast, self.reveal_started(pidx)])
            }
            Event::Terminal(iced_term::Event::BackendCall(term_id, cmd)) => {
                let Some((pidx, index)) = self.entry_for_term(term_id) else {
                    return Task::none();
                };

                let mut side_task = Task::none();
                let mut rescan = false;
                if let BackendCommand::ProcessAlacrittyEvent(run, ev) = &cmd {
                    // A terminal spans runs, so the queue can still hold a
                    // PREVIOUS run's events — most damagingly its ChildExit/
                    // Exit, parked there when a child died right as the user
                    // hit restart. Unstamped, that flipped the fresh run to
                    // Crashed and fed a crash banner into its running grid.
                    let current = self.projects[pidx].entries[index]
                        .terminal
                        .as_ref()
                        .map(|t| t.backend().run_generation());
                    if current != Some(*run) {
                        return Task::none();
                    }
                    match ev {
                        AEvent::Wakeup => {
                            rescan = true;
                            // The repaint signal the working-agent sweep
                            // reads — VTE's contents-changed on GTK.
                            let entry = &mut self.projects[pidx].entries[index];
                            entry.activity_burst = entry.activity_burst.saturating_add(1);
                            entry.last_activity = Some(Instant::now());
                            entry.idle_notified = false;
                        }
                        AEvent::ChildExit(code) => {
                            self.projects[pidx].entries[index].last_exit = Some(*code);
                        }
                        AEvent::Bell => {
                            // The primary "agent waiting for input" signal
                            // — GTK's `connect_bell` on agent VTEs. The
                            // fork's backend files the event as Ignore, so
                            // this is the only place it is read; the run
                            // stamp above already dropped a stale run's.
                            log::debug!(
                                "bell from {}",
                                self.projects[pidx].entries[index].config.name
                            );
                            self.agent_went_quiet(pidx, index);
                        }
                        AEvent::ClipboardStore(ty, data) if !data.is_empty() => {
                            // OSC 52 — agents' and tmux's copies; empty
                            // clears are ignored (multiplex emits them).
                            side_task = match ty {
                                ClipboardType::Clipboard => iced::clipboard::write(data.clone()),
                                ClipboardType::Selection => {
                                    iced::clipboard::write_primary(data.clone())
                                }
                            };
                        }
                        _ => {}
                    }
                }

                let action = {
                    let entry = &mut self.projects[pidx].entries[index];
                    // The user started a prompt here: a pending
                    // "continue" would send it half-written.
                    if let BackendCommand::Write(bytes) = &cmd {
                        entry.user_wrote(bytes);
                    }
                    match entry.terminal.as_mut() {
                        Some(term) => term.handle(iced_term::Command::ProxyToBackend(cmd)),
                        None => iced_term::actions::Action::Ignore,
                    }
                };

                let action_task = match action {
                    iced_term::actions::Action::ChangeTitle(title) => {
                        self.projects[pidx].entries[index].title = Some(title);
                        Task::none()
                    }
                    iced_term::actions::Action::Shutdown => self.finalize_exit(pidx, index),
                    iced_term::actions::Action::PublishSelection(text) => {
                        // Copy-on-select: a finished widget selection lands
                        // on CLIPBOARD and PRIMARY both — what GTK's
                        // selection-changed handler does for local panes,
                        // and the tmux bridge for remote ones.
                        Task::batch([
                            iced::clipboard::write(text.clone()),
                            iced::clipboard::write_primary(text),
                        ])
                    }
                    iced_term::actions::Action::HoldRepeat => {
                        self.hold_repeat(pidx, index, term_id);
                        Task::none()
                    }
                    iced_term::actions::Action::HoldRelease => {
                        if let Some(relay) = self.hold_relays.remove(&term_id) {
                            relay.stop();
                        }
                        Task::none()
                    }
                    iced_term::actions::Action::ReportedSelectionGesture => {
                        // The pane's app owns the mouse, so the selection
                        // this gesture made — if any — lives on the HOST
                        // (tmux's paste buffer). A local pane reporting
                        // (vim with mouse on) has no host and no bridge;
                        // fetch_tmux_clip returns none for it.
                        self.fetch_tmux_clip(pidx, remote::ClipRoute::Selection)
                    }
                    iced_term::actions::Action::OpenUrl(url) => {
                        // Ctrl+click: the terminal shows the HOST's port —
                        // rewrite through the tunnel map, creating/reviving
                        // the forward the click is about to use.
                        let project = &mut self.projects[pidx];
                        let tunnels = &mut project.tunnels;
                        let port_map = &mut project.port_map;
                        let rewritten = rewrite_clicked_url(&url, |port| {
                            let local = tunnels.as_mut()?.ensure(port)?;
                            port_map.insert(port, local);
                            Some(local)
                        });
                        log::info!("open link {rewritten}");
                        if let Err(e) = open::that(&rewritten) {
                            log::warn!("open {rewritten} failed: {e}");
                        }
                        Task::none()
                    }
                    _ => Task::none(),
                };

                let scan_task = if rescan {
                    self.rescan_ports(pidx, index)
                } else {
                    Task::none()
                };

                Task::batch([side_task, action_task, scan_task])
            }
        }
    }

    fn view(&'_ self) -> Element<'_, Event> {
        let mut body = row![].height(Length::Fill);
        if self.sidebar_visible || !self.sidebar_anim.settled() {
            // Mid-glide the sidebar keeps its own content, clipped to the
            // animated width. The rail is a different layout — the same
            // four icons stacked instead of in a row — so swapping to it
            // before the collapse lands reads as a flicker, not a slide.
            body = body.push(self.view_sidebar()).push(vline());
        } else {
            // Collapsed: the cluster survives as a slim icon rail, so the
            // toggle (and everything else) stays reachable by mouse.
            body = body.push(self.view_rail()).push(vline());
        }
        body = body.push(
            container(self.view_main())
                .width(Length::Fill)
                .height(Length::Fill),
        );

        let base: Element<'_, Event> = column![body, hline(), self.view_status_bar()].into();

        // Overlay order: palette, then a context menu, then a pending
        // confirmation, then a notice on the very top — a notice reports
        // something that already happened, so it outranks a question.
        let mut layers = vec![base];
        // The lifted row and the drop rule ride above the base while a
        // drag is active.
        if self.dragging() {
            layers.push(self.view_drag_layer());
        }
        // Under every modal: it asks nothing, so it never covers a question.
        if let Some(toast) = &self.toast {
            layers.push(view_toast(toast));
        }
        if self.palette_open {
            layers.push(self.view_palette());
        }
        if self.context_menu.is_some() {
            layers.push(self.view_context_menu());
        }
        if self.usage_open {
            layers.push(self.view_usage_card());
        }
        if self.confirm.is_some() {
            layers.push(self.view_confirm());
        }
        if let Some(card) = &self.update_card {
            layers.push(self.view_update_card(card));
        }
        if let Some((heading, body)) = &self.notice {
            layers.push(self.view_notice(heading, body));
        }
        // ALWAYS a Stack, even with nothing over the base. Returning the base
        // directly when there are no overlays would change the ROOT widget's
        // type as soon as one opens (Column -> Stack), and iced diffs the
        // tree by widget tag: a tag mismatch at the root discards the whole
        // subtree's state and rebuilds it. Every scrollable under it snaps
        // back to the top — right-clicking a project at the bottom of a long
        // sidebar scrolled it to the first card. A one-child Stack lays out
        // identically and costs nothing, and it keeps the base at
        // `children[0]` whether or not a layer sits above it.
        // Where a context menu opens: `self.cursor` follows CursorMoved
        // through a subscription, which hears nothing sent before it was
        // running, so a window that came up under a still pointer opened
        // its first right-click menu at (0, 0). iced's own pointer, read
        // here at the press, is always current. Reported before the row's
        // OpenContextMenu for the same press.
        dnd::DragArea::new(iced::widget::Stack::with_children(layers))
            .on_right_press(Event::CursorMoved)
            .into()
    }

    /// Machines whose agents leave usage behind (`None` = this one): any
    /// loaded project with a Claude or Codex agent row, running or not —
    /// the limit is the account's, and "can I start one?" is a fair
    /// question to ask the ring.
    fn usage_machines(&self) -> BTreeSet<Option<String>> {
        self.projects
            .iter()
            .filter(|p| matches!(p.phase, Phase::Ready))
            .filter(|p| p.entries.iter().any(reports_usage))
            .map(|p| p.location.host().map(String::from))
            .collect()
    }

    /// May this project's Claude agents be started with TuxFlow's usage
    /// status line? Only once the project's machine has answered that the
    /// user has none of their own: Claude Code runs a single status line,
    /// and an agent started before the first answer simply goes without
    /// until its next start.
    fn usage_line_for(&self, pidx: usize) -> bool {
        let machine = self.projects[pidx].location.host().map(String::from);
        self.usage_own_status_line.get(&machine) == Some(&false)
    }

    /// The accounts worth drawing: those of a provider with an agent
    /// RUNNING somewhere, minus any whose windows have all started over
    /// since they were read (a login no longer in use). A machine keeps a CLI's numbers long after its
    /// last use, and a provider nobody has open is noise in the card and
    /// must never be what the ring shows.
    fn usage_shown(&self) -> impl Iterator<Item = &AccountUsage> {
        let running = self.usage_running_kinds();
        let now = unix_now();
        self.usage
            .iter()
            .filter(move |a| running.contains(&a.provider) && a.in_use && !a.expired(now))
    }

    /// Providers with a reporting agent running, in any project.
    fn usage_running_kinds(&self) -> Vec<agents::AgentKind> {
        let mut kinds = Vec::new();
        for entry in self.projects.iter().flat_map(|p| &p.entries) {
            let kind = agents::AgentKind::from_command(&entry.config.command);
            if entry.is_running() && reports_usage(entry) && !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds
    }

    fn usage_ring_shown(&self) -> bool {
        !self.usage.is_empty()
            || self
                .projects
                .iter()
                .any(|p| p.entries.iter().any(reports_usage))
    }

    /// Ask `machines` for their usage, each on a worker. Without `force`
    /// a machine asked within `usage::MIN_GAP` is left alone.
    fn read_usage(&mut self, machines: BTreeSet<Option<String>>, force: bool) -> Task<Event> {
        let now = Instant::now();
        let due: Vec<_> = machines
            .into_iter()
            .filter(|m| {
                force
                    || self
                        .usage_asked
                        .get(m)
                        .is_none_or(|at| now.duration_since(*at) >= usage::MIN_GAP)
            })
            .collect();
        let tasks: Vec<_> = due
            .into_iter()
            .map(|machine| {
                self.usage_asked.insert(machine.clone(), now);
                self.usage_pending += 1;
                Task::perform(
                    tokio::task::spawn_blocking({
                        let machine = machine.clone();
                        move || usage::read(machine.as_deref())
                    }),
                    move |joined| Event::UsageRead(machine, joined.ok().flatten()),
                )
            })
            .collect();
        Task::batch(tasks)
    }

    /// "Claude", or "Claude \u{b7} dev@example.com" once a second account of the
    /// same provider makes the bare name ambiguous.
    fn usage_account_name(&self, account: &AccountUsage) -> String {
        let name = usage::provider_name(account.provider);
        let shared = self
            .usage_shown()
            .filter(|a| a.provider == account.provider)
            .count()
            > 1;
        if !shared {
            return name.to_string();
        }
        let which = account
            .label
            .as_deref()
            .or(account.host.as_deref())
            .unwrap_or("this machine");
        format!("{name} \u{b7} {which}")
    }

    /// The usage card under the header ring: every account's two windows,
    /// behind a click-away backdrop like the context menu's.
    fn view_usage_card(&'_ self) -> Element<'_, Event> {
        let now = unix_now();
        let status = if self.usage_pending > 0 {
            String::from("Reading\u{2026}")
        } else {
            match self.usage_read_at.map(|at| at.elapsed().as_secs()) {
                Some(secs) if secs < 60 => String::from("Read just now"),
                Some(secs) => format!("Read {} ago", usage::span(secs)),
                None => String::new(),
            }
        };
        let mut col = column![
            row![
                text("Agent usage").size(15).font(bold()).color(pal().text),
                iced::widget::space::horizontal(),
                text(status).size(12.5).color(pal().text_secondary),
            ]
            .align_y(iced::Alignment::Center)
        ]
        .spacing(14);

        for account in self.usage_shown() {
            // An old sample says so: the numbers under it are what the
            // account stood at THEN, not now.
            let aged = match account.aged(now) {
                Some(secs) => format!("as of {} ago", usage::span(secs)),
                None => String::new(),
            };
            let mut block = column![
                row![
                    text(self.usage_account_name(account))
                        .size(14)
                        .font(bold())
                        .color(pal().text),
                    text(aged)
                        .size(12.5)
                        .color(pal().text_secondary)
                        .wrapping(iced::widget::text::Wrapping::None)
                        .width(Length::Fill)
                        .align_x(iced::Alignment::End),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center)
            ]
            .spacing(8);
            for (kind, window) in [
                (usage::WindowKind::FiveHour, account.five_hour),
                (usage::WindowKind::Week, account.week),
            ] {
                let Some(window) = window else { continue };
                let used = window.used_at(now);
                let resets = match window.resets_at {
                    Some(at) if at > now => format!("resets in {}", usage::span(at - now)),
                    _ => String::new(),
                };
                block = block.push(
                    row![
                        text(usage_window_name(kind))
                            .size(13)
                            .color(pal().text_secondary)
                            .width(58),
                        usage_bar(used),
                        text(format!("{used:.0}%"))
                            .size(13)
                            .color(usage_color(used, pal().text))
                            .width(40)
                            .align_x(iced::Alignment::End),
                        text(resets)
                            .size(12.5)
                            .color(pal().text_secondary)
                            .wrapping(iced::widget::text::Wrapping::None)
                            .width(Length::Fill)
                            .align_x(iced::Alignment::End),
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                );
            }
            col = col.push(block);
        }

        // A provider with an agent row here and no reading: say so, rather
        // than leave its absence to be read as "no usage".
        let running = self.usage_running_kinds();
        let read: Vec<_> = self.usage_shown().map(|a| a.provider).collect();
        let note = |line: String| text(line).size(13).color(pal().text_secondary);
        if running.is_empty() {
            col = col.push(note("No Claude or Codex agent is running.".into()));
        }
        for kind in running.into_iter().filter(|k| !read.contains(k)) {
            col = col.push(note(format!(
                "No reading from {} yet. It arrives with the first reply of an agent started from now on.",
                usage::provider_name(kind)
            )));
        }

        col = col.push(
            container(
                button(text("Refresh").size(13))
                    .padding([4, 10])
                    .style(theme::menu_item(false))
                    .on_press(Event::UsageRefresh),
            )
            .width(Length::Fill)
            .align_x(iced::Alignment::End),
        );

        let card = container(col)
            .width(USAGE_CARD_WIDTH)
            .padding(14)
            .style(theme::menu_card);
        // Under the ring: below the header row, or beside the rail.
        let (x, y) = if self.sidebar_visible {
            (10.0, 44.0)
        } else {
            (SIDEBAR_RAIL + 6.0, 8.0)
        };
        let placed = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(iced::Padding {
                top: y,
                left: x,
                right: 0.0,
                bottom: 0.0,
            });
        let backdrop = iced::widget::mouse_area(
            container(column![])
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Event::CloseUsage)
        .on_right_press(Event::CloseUsage);
        iced::widget::stack![backdrop, placed].into()
    }

    /// The GTK sidebar popovers, rebuilt: a click-away backdrop plus an
    /// item card at the right-click position.
    fn view_context_menu(&'_ self) -> Element<'_, Event> {
        // None = separator; (label, event, destructive) otherwise.
        type Item = Option<(&'static str, Event, bool)>;

        let target = match self.context_menu {
            Some(t) => t,
            None => return column![].into(),
        };
        let mut items: Vec<Item> = Vec::new();
        if let Some(pidx) = self.projects.iter().position(|p| p.id == target.project) {
            let project = &self.projects[pidx];
            match target.index {
                // Project header — mirrors GTK's project_row menu.
                None => {
                    items.push(Some(("Start All", Event::StartAll(project.id), false)));
                    items.push(Some(("Stop All", Event::StopAll(project.id), false)));
                    items.push(Some(("Restart All", Event::RestartAll(project.id), false)));
                    items.push(None);
                    items.push(Some((
                        "New Terminal",
                        Event::AddTerminal(project.id),
                        false,
                    )));
                    // GTK keeps these two in the command palette; here the
                    // pane toolbar was their only home, so they join the
                    // other creator on the project's own menu.
                    items.push(Some((
                        "New Command",
                        Event::OpenAddCommand {
                            project: project.id,
                            agent: false,
                        },
                        false,
                    )));
                    items.push(Some((
                        "New Agent",
                        Event::OpenAddCommand {
                            project: project.id,
                            agent: true,
                        },
                        false,
                    )));
                    items.push(Some((
                        "New SSH Connection",
                        Event::OpenAddSsh(project.id),
                        false,
                    )));
                    items.push(Some((
                        "Open in Editor",
                        Event::OpenInEditor(project.id),
                        false,
                    )));
                    // GTK's slot, between the editor and Copy Path. Only
                    // once the probe delivered — the form's command union
                    // needs the entries and the detection list.
                    if matches!(project.phase, Phase::Ready) {
                        items.push(Some((
                            "Edit Project",
                            Event::OpenEditProject(project.id),
                            false,
                        )));
                    }
                    items.push(Some((
                        "Copy Path",
                        Event::CopyText(copyable_path(&project.location)),
                        false,
                    )));
                    items.push(None);
                    items.push(Some((
                        "Remove Project",
                        Event::ConfirmRequest(ConfirmAction::RemoveProject(project.id)),
                        true,
                    )));
                }
                // Process row — mirrors GTK's process_row menu (minus
                // Clear Output / Redraw Terminal: no backend command yet).
                Some(index) => {
                    if let Some(entry) = project.entries.get(index) {
                        items.push(Some((
                            "Start / Stop",
                            Event::ToggleProcessAt {
                                project: project.id,
                                index,
                            },
                            false,
                        )));
                        items.push(Some((
                            "Restart",
                            Event::Restart {
                                project: project.id,
                                index,
                            },
                            false,
                        )));
                        if entry.config.category == ProcessCategory::Agent {
                            // Same table as the phone picker's continue/pick;
                            // an agent without a chooser (OpenCode) shows
                            // only the first row.
                            for (label, how) in [
                                ("Resume Session", Resume::Last),
                                ("Session History…", Resume::Pick),
                            ] {
                                if resume_command(&entry.config.command, how).is_some() {
                                    items.push(Some((
                                        label,
                                        Event::ResumeAgentAt {
                                            project: project.id,
                                            index,
                                            how,
                                        },
                                        false,
                                    )));
                                }
                            }
                        }
                        if browser_url(project, &entry.config.name).is_some() {
                            items.push(None);
                            items.push(Some((
                                "Open in Browser",
                                Event::OpenBadgeFor {
                                    project: project.id,
                                    index,
                                },
                                false,
                            )));
                        }
                        items.push(None);
                        items.push(Some((
                            "Edit Command",
                            Event::EditProcessAt {
                                project: project.id,
                                index,
                            },
                            false,
                        )));
                        items.push(Some((
                            "Copy Command",
                            Event::CopyText(entry.config.command.clone()),
                            false,
                        )));
                        items.push(None);
                        items.push(Some((
                            "Delete Command",
                            Event::ConfirmRequest(ConfirmAction::DeleteProcess {
                                project: project.id,
                                index,
                            }),
                            true,
                        )));
                    }
                }
            }
        }

        const MENU_WIDTH: f32 = 190.0;
        let mut height = 8.0; // card padding
        let mut col = column![].width(Length::Fill);
        for item in items {
            match item {
                Some((label, event, destructive)) => {
                    height += 27.0;
                    col = col.push(
                        button(text(label).size(12.5))
                            .width(Length::Fill)
                            .padding([5, 12])
                            .style(theme::menu_item(destructive))
                            .on_press(Event::MenuAction(Box::new(event))),
                    );
                }
                None => {
                    height += 7.0;
                    col = col.push(container(hline()).padding([3, 6]));
                }
            }
        }
        let menu = container(col)
            .width(MENU_WIDTH)
            .padding(4)
            .style(theme::menu_card);

        // Open at the pointer, nudged inside the window edges.
        let x = target
            .at
            .x
            .min(self.window_size.width - MENU_WIDTH - 8.0)
            .max(0.0);
        let y = target
            .at
            .y
            .min(self.window_size.height - height - 8.0)
            .max(0.0);
        let placed = container(menu)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(iced::Padding {
                top: y,
                left: x,
                right: 0.0,
                bottom: 0.0,
            });

        let backdrop = iced::widget::mouse_area(
            container(column![])
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Event::CloseContextMenu)
        .on_right_press(Event::CloseContextMenu);

        iced::widget::stack![backdrop, placed].into()
    }

    /// GTK's AlertDialog for destructive sidebar actions: dimmed ground,
    /// centered card, Cancel default.
    fn view_confirm(&'_ self) -> Element<'_, Event> {
        let Some(action) = self.confirm else {
            return column![].into();
        };
        let (heading, body, verb) = match action {
            ConfirmAction::RemoveProject(project) => {
                let name = self
                    .projects
                    .iter()
                    .find(|p| p.id == project)
                    .map(|p| p.name.clone())
                    .unwrap_or_default();
                (
                    format!("Remove '{name}'?"),
                    "This will remove the project and all its processes from the sidebar.",
                    "Remove",
                )
            }
            ConfirmAction::DeleteProcess { project, index } => {
                let name = self
                    .projects
                    .iter()
                    .find(|p| p.id == project)
                    .and_then(|p| p.entries.get(index))
                    .map(|e| e.config.name.clone())
                    .unwrap_or_default();
                (
                    format!("Delete '{name}'?"),
                    "This will stop the process and remove it from the sidebar.",
                    "Delete",
                )
            }
        };

        let card = container(
            column![
                text(heading).size(15).font(bold()).color(pal().text),
                text(body).size(12).color(pal().text_secondary),
                container(
                    row![
                        button(text("Cancel").size(12))
                            .padding([6, 16])
                            .style(theme::pill_button(LOCAL_ACCENT))
                            .on_press(Event::ConfirmCancel),
                        button(text(verb).size(12))
                            .padding([6, 16])
                            .style(theme::danger())
                            .on_press(Event::ConfirmProceed),
                    ]
                    .spacing(8),
                )
                .width(Length::Fill)
                .align_x(iced::Alignment::End),
            ]
            .spacing(12),
        )
        .padding(18)
        .width(380)
        .style(theme::form_card);

        let backdrop = widgets::backdrop(Event::ConfirmCancel);

        let placed = container(card)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        iced::widget::stack![backdrop, placed].into()
    }

    /// GTK's update dialog as a card: the notes stage, the blocking
    /// install stage, the restart offer. Same furniture as the
    /// confirmation; the notes scroll under a cap like GTK's scroller.
    fn view_update_card<'a>(&'a self, card: &'a UpdateCard) -> Element<'a, Event> {
        let later = |label: &'static str| {
            button(text(label).size(12))
                .padding([6, 16])
                .style(theme::pill_button(LOCAL_ACCENT))
                .on_press(Event::UpdateCardDismiss)
        };
        let (heading, body, buttons): (String, Element<'a, Event>, Element<'a, Event>) = match card
        {
            UpdateCard::Available { info, can_install } => {
                let notes = info.notes.trim();
                let body: Element<'a, Event> = if notes.is_empty() {
                    column![].into()
                } else {
                    scrollable(
                        container(text(notes).size(12).color(pal().text_secondary))
                            .width(Length::Fill)
                            .padding(iced::Padding::ZERO.right(12)),
                    )
                    .height(Length::Shrink)
                    .style(theme::overlay_scrollbar)
                    .into()
                };
                let mut buttons = row![
                    later("Later"),
                    button(text("View release").size(12))
                        .padding([6, 16])
                        .style(theme::pill_button(LOCAL_ACCENT))
                        .on_press(Event::UpdateViewRelease),
                ]
                .spacing(8);
                // Installing in place only works for a dpkg-owned binary; a
                // tarball or `cargo run` build has nothing for apt to upgrade.
                if *can_install {
                    buttons = buttons.push(
                        button(text("Install and restart").size(12).font(bold()))
                            .padding([6, 16])
                            .style(theme::primary(LOCAL_ACCENT))
                            .on_press(Event::UpdateInstall),
                    );
                }
                (
                    format!("TuxFlow v{} is available", info.latest_version),
                    body,
                    buttons.into(),
                )
            }
            UpdateCard::Installing => (
                "Installing update".into(),
                text("TuxFlow restarts when it is done. Remote processes keep running.")
                    .size(12)
                    .color(pal().text_secondary)
                    .into(),
                row![].into(),
            ),
            UpdateCard::Installed => (
                "Update installed".into(),
                text("Restart TuxFlow to run the new version. Remote processes keep running while it restarts.")
                    .size(12)
                    .color(pal().text_secondary)
                    .into(),
                row![
                    later("Later"),
                    button(text("Restart now").size(12).font(bold()))
                        .padding([6, 16])
                        .style(theme::primary(LOCAL_ACCENT))
                        .on_press(Event::UpdateRestart),
                ]
                .spacing(8)
                .into(),
            ),
        };

        let card = container(
            column![
                text(heading).size(15).font(bold()).color(pal().text),
                container(body).max_height(320),
                container(buttons)
                    .width(Length::Fill)
                    .align_x(iced::Alignment::End),
            ]
            .spacing(12),
        )
        .padding(18)
        .width(460)
        .style(theme::form_card);

        let backdrop = widgets::backdrop(Event::UpdateCardDismiss);

        iced::widget::stack![
            backdrop,
            container(card)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
        ]
        .into()
    }

    /// Report-only card: what GTK opens an AlertDialog for when something
    /// failed and there is nothing to decide. Same furniture as the
    /// confirmation, one button.
    fn view_notice<'a>(&'a self, heading: &'a str, body: &'a str) -> Element<'a, Event> {
        let card = container(
            column![
                text(heading).size(15).font(bold()).color(pal().text),
                text(body).size(12).color(pal().text_secondary),
                container(
                    button(text("OK").size(12))
                        .padding([6, 16])
                        .style(theme::pill_button(LOCAL_ACCENT))
                        .on_press(Event::NoticeDismiss),
                )
                .width(Length::Fill)
                .align_x(iced::Alignment::End),
            ]
            .spacing(12),
        )
        .padding(18)
        .width(380)
        .style(theme::form_card);

        let backdrop = widgets::backdrop(Event::NoticeDismiss);

        iced::widget::stack![
            backdrop,
            container(card)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
        ]
        .into()
    }

    /// GTK's command palette: one list, category chip on the left of each
    /// row, the New tier first, then Switch to / GO TO. The list scrolls
    /// under GTK's 400 px cap with the highlighted row kept in view by
    /// `palette_snap`; the footer hints are GTK's verbatim.
    fn view_palette(&'_ self) -> Element<'_, Event> {
        let matches = self.palette_matches();
        let mut list = column![].spacing(1);
        for (row_i, palette_row) in matches.iter().enumerate() {
            let category = text(palette_row.category)
                .size(10)
                .color(pal().dim)
                .width(84);
            let (accent, content): (iced::Color, Element<'_, Event>) = match &palette_row.entry {
                PaletteEntry::Process { project, index } => {
                    let Some(project) = self.projects.iter().find(|p| p.id == *project) else {
                        continue;
                    };
                    let Some(entry) = project.entries.get(*index) else {
                        continue;
                    };
                    let accent = accent_for(project.location.is_remote());
                    let dot_color = match entry.status {
                        Status::Running => accent,
                        Status::Stopped => pal().stopped,
                        Status::Crashed(_) => CRASHED,
                        Status::Restarting(_) | Status::Reconnecting(_) => pal().restarting,
                    };
                    (
                        accent,
                        row![
                            text("\u{25cf}").size(10).color(dot_color),
                            text(&project.name).size(12).color(pal().dim),
                            text(&entry.config.name).size(13).color(pal().text),
                        ]
                        .spacing(9)
                        .align_y(iced::Alignment::Center)
                        .into(),
                    )
                }
                PaletteEntry::Project(id) => {
                    let remote = self
                        .projects
                        .iter()
                        .find(|p| p.id == *id)
                        .is_some_and(|p| p.location.is_remote());
                    (
                        accent_for(remote),
                        text(palette_row.label.clone())
                            .size(13)
                            .color(pal().text)
                            .into(),
                    )
                }
                PaletteEntry::Action(_) => (
                    LOCAL_ACCENT,
                    text(palette_row.label.clone())
                        .size(13)
                        .color(pal().text)
                        .into(),
                ),
            };
            list = list.push(
                button(
                    row![category, content, iced::widget::space::horizontal()]
                        .spacing(10)
                        .align_y(iced::Alignment::Center),
                )
                .width(Length::Fill)
                .padding([6, 12])
                .style(theme::process_row(accent, row_i == self.palette_index))
                .on_press(Event::PaletteActivate(palette_row.entry.clone())),
            );
        }
        if matches.is_empty() {
            list =
                list.push(container(text("No matches").size(12).color(pal().dim)).padding([6, 12]));
        }

        let hint = |key: &'static str, what: &'static str| {
            row![
                text(key).size(11).color(pal().text_secondary),
                text(what).size(11).color(pal().dim),
            ]
            .spacing(5)
        };
        let footer = row![
            hint("\u{2191} \u{2193}", "navigate"),
            hint("\u{21b5}", "select"),
            hint("esc", "close"),
        ]
        .spacing(16);

        let card = container(
            column![
                text_input(
                    "New command, terminal, or agent\u{2026}",
                    &self.palette_query
                )
                .id(self.palette_input.clone())
                .on_input(Event::PaletteInput)
                .on_submit(Event::PaletteSubmit)
                .style(theme::input(LOCAL_ACCENT))
                .padding([8, 14])
                .size(14),
                container(
                    scrollable(list)
                        .id(self.palette_scroll.clone())
                        .style(theme::overlay_scrollbar)
                )
                .max_height(400.0),
                footer,
            ]
            .spacing(10)
            .width(560),
        )
        .padding(12)
        .style(theme::form_card);

        // The dim is a click-away backdrop, as under the confirm card: a
        // bare container let the press fall through to the pane, which
        // focused the terminal beneath — and a focused terminal consumes
        // Esc, so the palette could no longer be closed at all.
        let backdrop = widgets::backdrop(Event::PaletteClose);

        // Opaque: a press on the card's own padding or footer is not a
        // press on the backdrop.
        let placed = container(iced::widget::opaque(card))
            .center_x(Length::Fill)
            .padding(iced::Padding {
                top: 90.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            });

        iced::widget::stack![backdrop, placed].into()
    }

    /// The GTK header bar's button cluster: sidebar toggle, sidebar
    /// filter, settings, add — the same four Adwaita symbolic icons in the
    /// same order, flat until hovered, washed while toggled on. Lives at
    /// the top of the sidebar; `vertical` renders the collapsed rail.
    fn header_cluster(&'_ self, vertical: bool) -> Element<'_, Event> {
        let kb = &self.settings.keybindings;
        // A collapsed rail's tooltips open away from the edge they hug.
        let position = if vertical {
            iced::widget::tooltip::Position::Right
        } else {
            iced::widget::tooltip::Position::Bottom
        };
        let btn = |icon: &'static [u8], active: bool, tip: String, event: Event| {
            iced::widget::tooltip(
                button(symbolic(icon, 16.0, pal().text))
                    .padding(7)
                    .style(theme::toolbar_icon(active))
                    .on_press(event),
                text(tip).size(11),
                position,
            )
            .gap(4)
            .padding(7)
            .style(theme::tooltip)
        };
        // On the rail the cards are out of sight, so the toggle that brings
        // them back carries the attention badge for all of them. Always the
        // same wrapper, badge or not, so its arrival keeps the tree's shape.
        let toggle = btn(
            ICON_SIDEBAR,
            self.sidebar_visible,
            format!("Toggle Sidebar ({})", kb.toggle_sidebar),
            Event::ToggleSidebar,
        );
        let toggle: Element<'_, Event> = if vertical {
            let most = (0..self.projects.len())
                .filter_map(|p| self.project_attention(p).map(|why| (why, p)))
                .max();
            let badge = most.map(|(why, p)| {
                let color = theme::attention_for(self.projects[p].location.is_remote());
                (color, pal().ground, why)
            });
            attention_corner(toggle, badge)
        } else {
            toggle.into()
        };
        let mut buttons: Vec<Element<'_, Event>> = vec![
            toggle,
            btn(
                ICON_FIND,
                self.filter_open,
                format!("Filter Sidebar ({})", kb.filter_processes),
                Event::ToggleFilter,
            )
            .into(),
            btn(
                ICON_GEAR,
                self.settings_ui.is_some(),
                format!("Settings ({})", kb.settings),
                Event::OpenSettings,
            )
            .into(),
            // Always the same wrapper, dot or not (see the toggle above).
            attention_corner(
                btn(
                    ICON_CALENDAR,
                    self.schedule_ui.is_some(),
                    format!(
                        "Schedule ({}) \u{b7} {}",
                        kb.schedule,
                        schedule_view::summary(self.schedule_counts)
                    ),
                    Event::ToggleSchedule,
                ),
                // Due today is not late: yellow, and only an overdue task
                // turns the dot red. The attention colour stays with agents
                // waiting on the user.
                match self.schedule_counts {
                    (0, 0) => None,
                    (0, _) => Some((pal().due_today, pal().ground, Attention::Finished)),
                    _ => Some((CRASHED, pal().ground, Attention::Finished)),
                },
            ),
            btn(
                ICON_ADD,
                self.add_project.is_some(),
                String::from("Add Project"),
                Event::OpenAddProject,
            )
            .into(),
        ];
        // The usage ring: the account nearest a limit, on the far side of
        // the cluster. Present from the first reporting agent on, read or
        // not, so it does not pop in under the pointer later.
        let ring = self.usage_ring_shown().then(|| {
            let now = unix_now();
            let nearest = usage::nearest_limit(self.usage_shown(), now);
            let tip = match nearest {
                Some((account, kind, used)) => format!(
                    "{} \u{b7} {} {used:.0}%",
                    self.usage_account_name(account),
                    usage_window_name(kind).to_lowercase(),
                ),
                None => String::from("Agent Usage"),
            };
            let used = nearest.map(|(_, _, used)| used);
            iced::widget::tooltip(
                button(usage_ring::ring(
                    used.map(|u| u / 100.0),
                    used.map_or(pal().text, |u| usage_color(u, usage_calm())),
                    theme::alpha(pal().wash, 0.22),
                ))
                .padding(7)
                .style(theme::toolbar_icon(self.usage_open))
                .on_press(Event::ToggleUsage),
                text(tip).size(11),
                position,
            )
            .gap(4)
            .padding(7)
            .style(theme::tooltip)
        });
        if vertical {
            buttons.extend(ring.map(Element::from));
            let mut col = column![].spacing(2).align_x(iced::Alignment::Center);
            for b in buttons {
                col = col.push(b);
            }
            col.into()
        } else {
            let mut r = row![].spacing(4).align_y(iced::Alignment::Center);
            for b in buttons {
                r = r.push(b);
            }
            if let Some(ring) = ring {
                r = r.push(iced::widget::space::horizontal()).push(ring);
            }
            r.into()
        }
    }

    /// The hidden-sidebar stand-in: the same four buttons as a slim
    /// vertical rail on the window edge.
    fn view_rail(&'_ self) -> Element<'_, Event> {
        // Pinned to SIDEBAR_RAIL rather than left to its content: that
        // constant is the floor the collapse glide aims at, and a rail
        // even a pixel off it would jump on arrival.
        container(self.header_cluster(true))
            .width(SIDEBAR_RAIL)
            .height(Length::Fill)
            .padding([6, 4])
            .style(theme::ground)
            .into()
    }

    /// The sidebar's full width — GTK's quarter-of-the-window rule.
    fn sidebar_width(&self) -> f32 {
        (self.window_size.width * SIDEBAR_FRACTION).clamp(SIDEBAR_MIN, SIDEBAR_MAX)
    }

    /// How wide the sidebar column is drawn right now: rail width at one
    /// end of the glide, full width at the other.
    fn sidebar_extent(&self) -> f32 {
        let f = self.sidebar_anim.eased();
        let open = if self.sidebar_visible { f } else { 1.0 - f };
        SIDEBAR_RAIL + (self.sidebar_width() - SIDEBAR_RAIL) * open
    }

    /// The sidebar filter's query while one is narrowing the list.
    fn sidebar_filter(&self) -> Option<String> {
        let query = self.filter_query.trim().to_lowercase();
        (self.filter_open && !query.is_empty()).then_some(query)
    }

    /// Whether a card is drawn under the filter: a project matching by
    /// name keeps all its rows, otherwise it needs a matching process row.
    fn project_shown(project: &ProjectState, filter: Option<&str>) -> bool {
        let Some(q) = filter else {
            return true;
        };
        project.name.to_lowercase().contains(q)
            || project
                .entries
                .iter()
                .any(|e| e.config.name.to_lowercase().contains(q))
    }

    /// The cards the sidebar draws, in order — the list the view walks, so
    /// a drop can reconcile the hovered row by tree position.
    fn shown_projects(&self) -> Vec<usize> {
        let filter = self.sidebar_filter();
        (0..self.projects.len())
            .filter(|&i| Self::project_shown(&self.projects[i], filter.as_deref()))
            .collect()
    }

    fn view_sidebar(&'_ self) -> Element<'_, Event> {
        // The filter narrows the whole sidebar (GTK semantics): a project
        // matching by name keeps all its rows; otherwise only matching
        // process rows stay, and a project with no match hides entirely.
        let query = self.sidebar_filter();
        let filter = query.as_deref();

        // Numbered over the whole workspace, not per visible card: a filter
        // hides rows but does not rebind the chords, so the hint a row keeps
        // is still the one that reaches it.
        let targets = self.switch_targets();

        let mut col = column![].spacing(10).padding([12, 10]);
        for pidx in self.shown_projects() {
            let project = &self.projects[pidx];
            // Always wrapped (an id costs no tree state): `RevealProject`
            // finds the card's bounds by it.
            col = col.push(
                container(self.view_project_block(pidx, project, filter, &targets))
                    .id(sidebar_card_id(project.id)),
            );
        }

        let mut inner = column![
            container(self.header_cluster(false)).padding(iced::Padding {
                top: 6.0,
                right: 8.0,
                bottom: 2.0,
                left: 8.0,
            })
        ];
        if self.filter_open {
            // The input eats the first Esc to unfocus itself; the sensor
            // hears it first, so one Esc closes and clears the filter like
            // the terminal search bar.
            inner = inner.push(
                container(
                    dnd::DragArea::new(
                        text_input("Filter projects & processes\u{2026}", &self.filter_query)
                            .id(self.filter_input.clone())
                            .on_input(Event::FilterInput)
                            .style(theme::input(LOCAL_ACCENT))
                            .padding([6, 12])
                            .size(12),
                    )
                    .on_escape(|| Event::ToggleFilter),
                )
                .padding(iced::Padding {
                    top: 6.0,
                    right: 10.0,
                    bottom: 0.0,
                    left: 10.0,
                }),
            );
        }
        // The list root is a drag sensor too: while a drag is active it
        // reports how close the pointer is to the visible edges, which is
        // what auto-scroll runs on. Always wrapped, so the tree's shape is
        // the same with or without a drag.
        let mut list = dnd::DragArea::new(col);
        if self.dragging() {
            list = list.on_track(Event::DragEdges);
        }
        inner = inner.push(
            scrollable(list)
                .id(self.sidebar_scroll.clone())
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new().width(4).scroller_width(4),
                ))
                .style(theme::overlay_scrollbar)
                .height(Length::Fill)
                .width(Length::Fill),
        );

        // Two boxes on purpose: the inner one holds the content at the
        // sidebar's FULL width so the glide reveals a finished layout,
        // while the outer one carries the animated width and clips it.
        // Laying the content out at the animated width instead would
        // re-wrap every clipped label and re-flow every card each frame —
        // the cards would visibly rearrange themselves mid-slide.
        container(container(inner).width(self.sidebar_width()))
            .width(self.sidebar_extent())
            .height(Length::Fill)
            .clip(true)
            .style(theme::ground)
            .into()
    }

    /// One floating project card; the active one is lit by its accent
    /// gradient. A filter query forces the card open on its matching rows
    /// (all of them when the project matched by name).
    fn view_project_block<'a>(
        &'a self,
        pidx: usize,
        project: &'a ProjectState,
        filter: Option<&str>,
        targets: &[(usize, usize)],
    ) -> Element<'a, Event> {
        let remote = project.location.is_remote();
        let accent = accent_for(remote);
        let active = pidx == self.active;

        // 26px avatar: the project's own artwork, or an initials square —
        // the shared drawing, so the Edit Project preview can't disagree.
        // The attention badge rides its top-right corner. The stack is
        // there with or without it: a conditional wrapper would change the
        // header's tree shape whenever an agent finished.
        let badge = self
            .project_attention(pidx)
            .map(|why| (theme::attention_for(remote), pal().card, why));
        let icon = attention_corner(
            widgets::avatar(project.icon.as_deref(), &project.name, accent, remote, 26.0),
            badge,
        );

        // GTK's hover controls on the project row: start the marked set,
        // restart the running, stop everything. They take the counter
        // pill's seat while the pointer is on the header.
        // GTK's `.project-has-running .project-name`: the title lights up in
        // the project's accent while anything inside is up. (The border
        // ring that went with it now marks the open card instead.) Idle
        // cards keep the plain title.
        let running = project.has_running();
        let row_id = (project.id, None);
        let pointed = self.hovered_row == Some(row_id);
        let dragging = self.dragging();
        // No hover chrome under a drag (GTK applies none during DnD): a
        // pointer crossing rows is aiming, not pointing.
        let hovered = pointed && !dragging;
        let slot = self.drop_slot(row_id);
        let lifted = self.drag_source() == Some(row_id);
        let title_ink = if running { accent } else { pal().text };
        let title_ink = if lifted {
            theme::alpha(title_ink, theme::LIFTED_ALPHA)
        } else {
            title_ink
        };
        let mut title = self.project_title(project, icon, title_ink, lifted, true);
        if !hovered {
            let counter = format!("{}/{}", project.running(), project.entries.len());
            title = title.push(
                container(text(counter).size(10))
                    .padding([2, 8])
                    .style(theme::pill),
            );
        }
        let mut header = row![
            button(title)
                .width(Length::Fill)
                .padding([2, 4])
                .style(theme::header_title)
                .on_press(Event::ToggleExpanded(project.id)),
        ]
        .spacing(2)
        .align_y(iced::Alignment::Center);
        if hovered {
            let p = self.hover_progress();
            let cluster = row![
                row_action(
                    ICON_PLAY,
                    theme::alpha(LOCAL_ACCENT, p),
                    String::from("Start all marked processes"),
                    Event::StartAll(project.id),
                ),
                row_action(
                    ICON_RESTART,
                    theme::alpha(pal().text_secondary, p),
                    String::from("Restart all running processes"),
                    Event::RestartAll(project.id),
                ),
                row_action(
                    ICON_STOP,
                    theme::alpha(CRASHED, p),
                    String::from("Stop all"),
                    Event::StopAll(project.id),
                ),
            ]
            .spacing(1)
            .align_y(iced::Alignment::Center);
            header = header.push(self.slide_in(cluster));
        }
        // No ✕ here: removing a project lives in the right-click menu
        // behind a confirmation, like GTK.
        // The wash marks the pointed header — or, under a drag, the header
        // a drop would land on (GTK's `.drop-target-*` background).
        let header = container(header)
            .width(Length::Fill)
            .style(theme::project_header(
                accent,
                pointed && (!dragging || slot.is_some()),
            ));
        let header = iced::widget::mouse_area(header)
            .on_enter(Event::RowEnter {
                project: project.id,
                index: None,
            })
            .on_exit(Event::RowExit {
                project: project.id,
                index: None,
            })
            .on_right_press(Event::OpenContextMenu {
                project: project.id,
                index: None,
            });
        let header = self.drag_row(header.into(), row_id, slot);

        let mut block = column![header].spacing(2);

        let name_match = filter.is_some_and(|q| project.name.to_lowercase().contains(q));
        if project.expanded || filter.is_some() {
            // The header is a group of its own, so it gets the same gap
            // under it that separates the categories below. Without it the
            // title sits tighter to the first row than the rows sit to each
            // other (the header's button padding is 2 against their 5), and
            // a hovered header's tint touches the selected row's.
            block = block.push(group_gap());
            match &project.phase {
                Phase::Loading => {
                    block = block.push(
                        container(text("Connecting\u{2026}").size(11).color(pal().dim))
                            .padding([3, 10]),
                    );
                }
                Phase::Failed(_, retryable) => {
                    let mut r = row![text("Unreachable").size(11).color(CRASHED)].spacing(8);
                    if *retryable {
                        r = r.push(
                            button(text("Retry").size(10))
                                .padding([1, 8])
                                .style(theme::pill_button(accent))
                                .on_press(Event::RetryProbe(project.id)),
                        );
                    }
                    block = block.push(container(r).padding([3, 10]));
                }
                Phase::Ready => {
                    // The gap leads each category rather than trailing it:
                    // a separator after the last one is padding, and it made
                    // the card bottom-heavy against the 8px above the header.
                    let mut first = true;
                    for category in SIDEBAR_CATEGORIES {
                        let members: Vec<usize> = (0..project.entries.len())
                            .filter(|&i| project.entries[i].config.category == category)
                            .filter(|&i| match filter {
                                Some(q) if !name_match => {
                                    project.entries[i].config.name.to_lowercase().contains(q)
                                }
                                _ => true,
                            })
                            .collect();
                        if members.is_empty() {
                            continue;
                        }
                        // The caption carries its own air above; under a
                        // filter the card shows only matching rows and a
                        // count over them would be counting the filter,
                        // so the plain gap stands in. A filter matching
                        // the project's NAME hides no row, and the card
                        // keeps the captions it has unfiltered.
                        if filter.is_some() && !name_match {
                            if !first {
                                block = block.push(group_gap());
                            }
                        } else {
                            let running = members
                                .iter()
                                .filter(|&&i| project.entries[i].is_running())
                                .count();
                            block = block.push(section_caption(category, running, members.len()));
                        }
                        first = false;
                        for i in members {
                            block = block.push(self.view_row(pidx, i, targets));
                        }
                    }
                }
            }
        }

        let sweep = project.sweeping.then_some(self.sweep.phase);
        let attention = self
            .project_attention(pidx)
            .map(|_| theme::attention_for(remote));
        // The card is marked open only while something in it runs: a
        // project stopped from its header still owns the pane, but a ring
        // around a card with nothing up read as "still selected" (Nikola).
        container(block)
            .width(Length::Fill)
            .padding(8)
            .style(theme::project_card(
                accent,
                active && running,
                running,
                sweep,
                attention,
            ))
            .into()
    }

    fn view_row(
        &'_ self,
        pidx: usize,
        index: usize,
        targets: &[(usize, usize)],
    ) -> Element<'_, Event> {
        let project = &self.projects[pidx];
        let remote = project.location.is_remote();
        let accent = accent_for(remote);
        let entry = &project.entries[index];

        let row_id = (project.id, Some(index));
        let hovered = self.hovered_row == Some(row_id) && !self.dragging();
        let slot = self.drop_slot(row_id);
        let lifted = self.drag_source() == Some(row_id);
        let selected = pidx == self.active && index == project.selected;
        let fade = |c: iced::Color| {
            if lifted {
                theme::alpha(c, theme::LIFTED_ALPHA)
            } else {
                c
            }
        };
        // The light rides the card sweep's phase instead of keeping one of
        // its own: every working row turns in step, and a busy agent still
        // costs exactly one timer no matter how many rows are lit. A
        // stalled agent keeps its accent and changes SHAPE; a failed one
        // wears the "needs you" badge's colour too (see `Light`).
        let light = if entry.stall.is_some() {
            Light::Stalled
        } else if entry.failure.is_some() {
            Light::Failed
        } else if entry.busy() {
            Light::Working(self.sweep.phase)
        } else if entry.background.is_some() {
            Light::Waiting
        } else {
            Light::Rest
        };
        let dot_color = fade(match light {
            Light::Failed => theme::attention_for(project.location.is_remote()),
            _ => dot_color(&entry.status, accent),
        });
        let name = entry.label();

        // GTK hangs the command off the whole row (`set_tooltip_text` in
        // sidebar/process_row.rs); here it rides the NAME instead, because
        // iced opens a parent's card *and* a child's at once where GTK
        // lets the innermost win — over the row it would collide with the
        // lifecycle glyphs, whose tooltips sit at the same edge.
        // The name is the row's Fill element, so that is everything but
        // the dot and the trailing pills anyway.
        // The lifted row's ink fades like its dot; at rest the button's own
        // text colour applies (selected or not), so it is only set here
        // when fading.
        let label_text = || {
            let t = text(name).size(12.5);
            if lifted {
                t.color(fade(if selected {
                    pal().text
                } else {
                    pal().text_secondary
                }))
            } else {
                t
            }
        };
        let label = match entry.config.command.trim() {
            // A plain terminal carries no command (it spawns a login
            // shell); an empty card is worse than no card.
            "" => clipped_label(label_text()),
            // Nor mid-drag: rows crossed while aiming would pop their
            // commands (GTK shows no tooltips during DnD either).
            _ if self.dragging() => clipped_label(label_text()),
            command => tip_after(
                clipped_label(label_text()),
                command.to_string(),
                iced::widget::tooltip::Position::Bottom,
                // Instant is right for a glyph you had to aim at; this
                // one covers most of the row, so without the delay it
                // fires on every row the pointer crosses on its way
                // somewhere else. GTK's own tooltip timeout, near enough.
                Duration::from_millis(500),
            ),
        };

        // Fixed content height: hover swaps elements in and out (hint ↔
        // glyph cluster), and the row must measure the same with any of
        // them or the rows below shift while the pointer moves.
        let mut content = row![status_dot(dot_color, light), label]
            .spacing(8)
            .height(17)
            .align_y(iced::Alignment::Center);

        // Ctrl+1..9 keycaps, revealed only while Ctrl is actually down.
        //
        // Numbered off the very list the switcher indexes into — the label
        // is a lookup, never a count of its own, so the two cannot drift.
        // Standing hints were the wrong shape for what this became: the
        // sequence is global and skips stopped rows, so it is at most nine
        // marks scattered over the whole sidebar, and holding a slot on
        // every row to show them was paying full chrome for a sparse
        // overlay. On the modifier the sparseness is the point — only the
        // reachable rows answer.
        //
        // The cap carries the digit alone. `⌃` is the half of the chord
        // that never varies, it is illegible at this size, and while the
        // reveal is running the modifier is being held anyway.
        //
        // Still yields to the lifecycle glyphs under the pointer: they
        // share this slot, and the row's fixed height is what keeps that
        // swap from re-flowing the rows below.
        if self.ctrl_held
            && !hovered
            && self.settings.sidebar.show_keybind_hints
            && let Some(slot) = targets.iter().position(|&t| t == (pidx, index))
        {
            content = content.push(
                container(text(slot + 1).size(10))
                    .padding([0, 4])
                    .style(theme::keycap),
            );
        }

        match entry.status {
            Status::Restarting(attempt) => {
                content = content.push(
                    text(format!(
                        "Retry {attempt}/{}",
                        processes::MAX_RESTART_ATTEMPTS
                    ))
                    .size(9)
                    .color(pal().restarting),
                );
            }
            Status::Reconnecting(attempt) => {
                content = content.push(
                    text(format!("Reconnect {attempt}"))
                        .size(9)
                        .color(pal().restarting),
                );
            }
            _ => {}
        }
        // The retry pill: the wait as the agent printed it, in the dim
        // ink rather than the Restarting pill's amber, which on a remote
        // row is one more yellow beside the gold title and dot. The glyph
        // carries the state; this only says how long. The reason rides
        // the status bar, where there is room for it.
        let pill = match (&entry.stall, &entry.failure) {
            (Some(stall), _) => Some(match &stall.wait {
                Some(wait) => format!("API {wait}"),
                None => String::from("API"),
            }),
            (None, Some(_)) => Some(String::from("API error")),
            (None, None) => None,
        };
        if let Some(pill) = pill {
            content = content.push(text(pill).size(9).color(pal().dim));
        }

        // The lifecycle glyphs (design round F): bare icons sliding in
        // while the pointer is on the row — play when idle, restart+stop
        // when running, stop-as-cancel while coming back.
        if hovered {
            let p = self.hover_progress();
            let mut cluster = row![].spacing(1).align_y(iced::Alignment::Center);
            match entry.status {
                Status::Stopped | Status::Crashed(_) => {
                    cluster = cluster.push(row_action(
                        ICON_PLAY,
                        theme::alpha(LOCAL_ACCENT, p),
                        // A plain terminal has no command to show.
                        match entry.config.command.trim() {
                            "" => String::from("Start"),
                            command => command.to_string(),
                        },
                        Event::Start {
                            project: project.id,
                            index,
                        },
                    ));
                }
                Status::Running => {
                    cluster = cluster
                        .push(row_action(
                            ICON_RESTART,
                            theme::alpha(pal().text_secondary, p),
                            String::from("Restart"),
                            Event::Restart {
                                project: project.id,
                                index,
                            },
                        ))
                        .push(row_action(
                            ICON_STOP,
                            theme::alpha(CRASHED, p),
                            String::from("Stop"),
                            Event::Stop {
                                project: project.id,
                                index,
                            },
                        ));
                }
                Status::Restarting(_) | Status::Reconnecting(_) => {
                    cluster = cluster.push(row_action(
                        ICON_STOP,
                        theme::alpha(CRASHED, p),
                        String::from("Cancel"),
                        Event::Stop {
                            project: project.id,
                            index,
                        },
                    ));
                }
            }
            content = content.push(self.slide_in(cluster));
        }

        // A waiting agent's row wears the selected row's wash in the
        // attention colour; its status dot stays what it is.
        let waiting = self.shows_attention(pidx, index).is_some();
        let wash = if waiting {
            theme::attention_for(remote)
        } else {
            accent
        };
        let base = button(content)
            .width(Length::Fill)
            .padding([5, 9])
            .style(theme::process_row(wash, selected || waiting))
            .on_press(Event::SelectProcess {
                project: project.id,
                index,
            });

        let area = iced::widget::mouse_area(base)
            .on_enter(Event::RowEnter {
                project: project.id,
                index: Some(index),
            })
            .on_exit(Event::RowExit {
                project: project.id,
                index: Some(index),
            })
            .on_right_press(Event::OpenContextMenu {
                project: project.id,
                index: Some(index),
            });
        self.drag_row(area.into(), row_id, slot)
    }

    /// A drag is past its threshold: the ghost is up and rows are targets.
    fn dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.active)
    }

    /// The row a live drag lifted, drawn faded in its seat.
    fn drag_source(&self) -> Option<(u64, Option<usize>)> {
        self.drag.as_ref().filter(|d| d.active).map(|d| d.source)
    }

    /// Which half of `row` the drop indicator marks, if the live drag is
    /// over it: Some(true) = above, Some(false) = below.
    fn drop_slot(&self, row: (u64, Option<usize>)) -> Option<bool> {
        self.drag
            .as_ref()
            .filter(|d| d.active)
            .and_then(|d| d.over)
            .filter(|(r, _)| *r == row)
            .map(|(_, over)| over.before)
    }

    /// A sidebar row wired for drag-and-drop: the press/half sensor around
    /// it, inside a container that opens GTK's 4px gap on the targeted edge
    /// (`.drop-target-*`: 2px border + 2px padding). The gap is the half of
    /// the indicator that survives under the ghost — rows below shift, so
    /// the slot reads even where the rule itself is covered. The rule is
    /// drawn in the drag layer (see `view_drag_layer`). Both wrappers are
    /// ALWAYS in the tree: a wrapper that comes and goes changes the tree's
    /// shape and resets what it wraps (the overlay-root lesson, per row).
    fn drag_row<'a>(
        &'a self,
        row: Element<'a, Event>,
        row_id: (u64, Option<usize>),
        slot: Option<bool>,
    ) -> Element<'a, Event> {
        let mut area =
            dnd::DragArea::new(row).on_press(move |grab| Event::DragPress { row: row_id, grab });
        if self.dragging() {
            area = area.on_over(move |over| Event::DragOver { row: row_id, over });
        }
        let (top, bottom) = match slot {
            Some(true) => (DROP_GAP, 0.0),
            Some(false) => (0.0, DROP_GAP),
            None => (0.0, 0.0),
        };
        container(area)
            .width(Length::Fill)
            .padding(iced::Padding {
                top,
                bottom,
                left: 0.0,
                right: 0.0,
            })
            .into()
    }

    /// The drag layer: the lifted row following the pointer — GTK's drag
    /// icon (a WidgetPaintable of the row) as a card in the row's own
    /// colours, sized to the row it left and offset by the grab point, so
    /// it never jumps at lift-off — with the drop rule above it.
    fn view_drag_layer(&'_ self) -> Element<'_, Event> {
        let Some(drag) = self.drag.as_ref().filter(|d| d.active) else {
            return column![].into();
        };
        let Some(pidx) = self.project_index(drag.source.0) else {
            return column![].into();
        };
        let project = &self.projects[pidx];
        let remote = project.location.is_remote();
        let accent = accent_for(remote);
        let size = drag.grab.size;
        // The header button pads [2, 4] and a process row [5, 9]; matching
        // them keeps the ghost's text exactly over where the row's was.
        let (content, padding): (Element<'_, Event>, iced::Padding) = match drag.source.1 {
            None => (
                self.project_title(
                    project,
                    widgets::avatar(project.icon.as_deref(), &project.name, accent, remote, 26.0),
                    pal().text,
                    false,
                    false,
                )
                .into(),
                [2, 4].into(),
            ),
            Some(index) => {
                let Some(entry) = project.entries.get(index) else {
                    return column![].into();
                };
                let name = entry.label();
                (
                    row![
                        status_dot(dot_color(&entry.status, accent), Light::Rest),
                        clipped_label(text(name).size(12.5).color(pal().text)),
                    ]
                    .spacing(8)
                    .height(17)
                    .align_y(iced::Alignment::Center)
                    .into(),
                    [5, 9].into(),
                )
            }
        };
        let card = container(content)
            .width(size.width)
            .height(size.height)
            .padding(padding)
            .align_y(iced::alignment::Vertical::Center)
            .style(theme::drag_ghost(accent));
        let x = (self.cursor.x - drag.grab.offset.x)
            .min(self.window_size.width - size.width)
            .max(0.0);
        let y = (self.cursor.y - drag.grab.offset.y)
            .min(self.window_size.height - size.height)
            .max(0.0);
        let ghost = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(iced::Padding {
                top: y,
                left: x,
                right: 0.0,
                bottom: 0.0,
            });
        // GTK's 2px accent rule marking the slot, drawn HERE rather than on
        // the target row: the ghost is grabbed wherever the row was pressed,
        // so a rule on the row's edge sits under it more often than not.
        // Placed from the pointer and the offset the row reported, in the
        // gap the target opened (`drag_row`), in the TARGET's accent.
        let mut layer = iced::widget::stack![ghost];
        if let Some((row, over)) = drag.over
            && let Some(tpidx) = self.project_index(row.0)
        {
            let target_accent = accent_for(self.projects[tpidx].location.is_remote());
            let top = self.cursor.y - over.offset.y;
            let rule_y = if over.before {
                top - DROP_GAP + 1.0
            } else {
                top + over.size.height + 1.0
            };
            let rule = container(column![])
                .width(over.size.width)
                .height(2)
                .style(theme::drop_line(target_accent));
            layer = layer.push(
                container(rule)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(iced::Padding {
                        top: rule_y.max(0.0),
                        left: (self.cursor.x - over.offset.x).max(0.0),
                        right: 0.0,
                        bottom: 0.0,
                    }),
            );
        }
        layer.into()
    }

    /// Eased slide progress (0..1) of the current hover reveal.
    fn hover_progress(&self) -> f32 {
        self.hover_anim.eased()
    }

    /// F's glide: the cluster starts 6px right of its seat and settles,
    /// swapping padding side for side so total width never changes (a
    /// varying width would wobble the clipped name next to it).
    fn slide_in<'a>(&self, cluster: iced::widget::Row<'a, Event>) -> Element<'a, Event> {
        let p = self.hover_progress();
        container(cluster)
            .padding(iced::Padding {
                top: 0.0,
                right: 6.0 * p,
                bottom: 0.0,
                left: 6.0 * (1.0 - p),
            })
            .into()
    }

    fn view_main(&'_ self) -> Element<'_, Event> {
        if let Some(state) = &self.settings_ui {
            return settings_ui::view(state, &self.settings).map(Event::SettingsMsg);
        }
        if let Some(state) = &self.git_ui {
            return git_view::view(state).map(Event::GitMsg);
        }
        if let Some(state) = &self.schedule_ui {
            let projects = self
                .projects
                .iter()
                .enumerate()
                .map(|(pidx, p)| schedule_view::Project {
                    key: p.key(),
                    name: &p.name,
                    icon: p.icon.as_deref(),
                    remote: p.location.is_remote(),
                    ready: matches!(p.phase, Phase::Ready),
                    agents: self.schedule_agents(pidx),
                })
                .collect();
            return schedule_view::view(state, &self.schedule, projects, self.now_local)
                .map(Event::ScheduleMsg);
        }
        if let Some(form) = &self.add_command {
            return self.view_add_command(form);
        }
        if let Some(state) = &self.add_ssh {
            let accent = self
                .active_project()
                .map(|p| accent_for(p.location.is_remote()))
                .unwrap_or(LOCAL_ACCENT);
            return add_ssh::view(state, accent).map(Event::AddSshMsg);
        }
        if let Some(state) = &self.add_project {
            return add_project::view(state).map(Event::AddProjectMsg);
        }
        if let Some(state) = &self.edit_project {
            return edit_project::view(state).map(Event::EditProjectMsg);
        }

        let Some(project) = self.active_project() else {
            return welcome_pane(
                "No projects yet",
                button(text("+ Add Project").size(13))
                    .padding([7, 16])
                    .style(theme::primary(LOCAL_ACCENT))
                    .on_press(Event::OpenAddProject)
                    .into(),
            );
        };
        let remote = project.location.is_remote();
        let accent = accent_for(remote);

        match &project.phase {
            Phase::Loading => {
                return container(
                    text(format!("Connecting to {}\u{2026}", project.key()))
                        .size(14)
                        .color(pal().dim),
                )
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .style(theme::pane)
                .into();
            }
            Phase::Failed(message, retryable) => {
                let mut col = column![text(message).size(14).color(CRASHED)]
                    .spacing(14)
                    .align_x(iced::Alignment::Center);
                if *retryable {
                    col = col.push(
                        button(text("\u{27f3} Retry").size(12))
                            .padding([6, 14])
                            .style(theme::primary(accent))
                            .on_press(Event::RetryProbe(project.id)),
                    );
                }
                return container(col)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                    .style(theme::pane)
                    .into();
            }
            Phase::Ready => {}
        }

        let Some(entry) = project.entries.get(project.selected) else {
            return welcome_pane(
                "No processes",
                row![
                    button(text("+ Command").size(12))
                        .padding([6, 14])
                        .style(theme::primary(accent))
                        .on_press(Event::OpenAddCommand {
                            project: project.id,
                            agent: false,
                        }),
                    button(text("+ Agent").size(12))
                        .padding([6, 14])
                        .style(theme::primary(accent))
                        .on_press(Event::OpenAddCommand {
                            project: project.id,
                            agent: true,
                        }),
                ]
                .spacing(8)
                .into(),
            );
        };

        let body: Element<'_, Event> = match &entry.terminal {
            // Flush, like VTE in the GTK shell — padding here frames any
            // program that repaints its own background (the grid carries
            // the color, the padding keeps the pane's) in a visible band.
            // The widget marks its own focus state (dim, a line, a ring —
            // Settings → Appearance) — the cursor can't say so under an
            // agent TUI, which hides it. See `theme::focus_mark`.
            // The press sensor is `dnd::DragArea`, which peeks at the press
            // BEFORE delegating: the terminal captures every press, and a
            // stock mouse_area returns before its own handlers on a
            // captured event — it would never see the click.
            Some(term) => dnd::DragArea::new({
                let mark = theme::focus_mark(
                    &self.settings.appearance.focus_indicator,
                    accent,
                    &self.settings.appearance.terminal_theme,
                );
                // The border indicator is painted around the grid, not
                // over it; this is the room it paints into. Padding, not a
                // wrapper — the tree keeps its shape across the setting.
                let frame = match mark.map(|m| m.style) {
                    Some(iced_term::FocusMarkStyle::Border { width, .. }) => width,
                    _ => 0.0,
                };
                // A hovering file drag swaps the mark, never the padding:
                // resizing the grid mid-drag would reflow the program.
                let mark = if self.file_hover && self.accepts_file_drop() {
                    Some(theme::drop_mark(accent, frame))
                } else {
                    mark
                };
                container(TerminalView::show_marked(term, mark).map(Event::Terminal))
                    .padding(frame)
                    .style(theme::terminal_pane(
                        &self.settings.appearance.terminal_theme,
                    ))
            })
            .on_press(|_| Event::TerminalPressed)
            .into(),
            // Only before a process's FIRST run: from then on its terminal
            // stays for good, showing what the last run printed — and its
            // exit banner, which is where the status is spelled out.
            None => {
                let label = match entry.status {
                    Status::Crashed(_) => "Could not start \u{2014} check the command",
                    _ => "Not running",
                };
                welcome_pane(
                    label,
                    button(text("\u{25b6} Start").size(12))
                        .padding([6, 14])
                        .style(theme::primary(accent))
                        .on_press(Event::Start {
                            project: project.id,
                            index: project.selected,
                        })
                        .into(),
                )
            }
        };

        // No strip above the terminal: the process name, its OSC title and
        // its status live in the window title bar and the sidebar row, and
        // the actions that were pills here are on the row's hover cluster
        // and its context menu.
        let mut col = column![];

        if self.search_open {
            let hint: Element<'_, Event> = match self.search_hit {
                Some(false) => text("No matches").size(11).color(CRASHED).into(),
                _ => text("").size(11).into(),
            };
            // The input eats the first Esc to unfocus itself; the sensor
            // hears it first, so one Esc closes the bar like GTK's.
            col = col
                .push(
                    dnd::DragArea::new(
                        container(
                            row![
                                text_input("Search scrollback (regex)\u{2026}", &self.search_query)
                                    .id(self.search_input.clone())
                                    .on_input(Event::SearchQueryChanged)
                                    .on_submit(Event::SearchSubmit)
                                    .style(theme::input(accent))
                                    .padding([5, 12])
                                    .size(12.5),
                                hint,
                                button(text("\u{25b4}").size(12))
                                    .padding([3, 9])
                                    .style(theme::pill_button(accent))
                                    .on_press(Event::SearchStep(SearchDirection::Left)),
                                button(text("\u{25be}").size(12))
                                    .padding([3, 9])
                                    .style(theme::pill_button(accent))
                                    .on_press(Event::SearchStep(SearchDirection::Right)),
                                button(text("\u{00d7}").size(11))
                                    .padding([3, 8])
                                    .style(theme::ghost(CRASHED))
                                    .on_press(Event::SearchClose),
                            ]
                            .spacing(8)
                            .align_y(iced::Alignment::Center),
                        )
                        .padding([6, 10])
                        .style(theme::chrome),
                    )
                    .on_escape(|| Event::SearchClose),
                )
                .push(hline());
        }

        col = col.push(container(body).width(Length::Fill).height(Length::Fill));

        if entry.config.category == ProcessCategory::Agent
            && entry.is_running()
            && self.settings.tools.agent_composer
        {
            let placeholder = format!("Message to {}\u{2026}", entry.config.name);
            // The chips slot is ALWAYS in the tree, empty or not: a
            // conditional row above the text input changes the tree's
            // shape and iced then rebuilds the input, dropping its focus
            // and cursor the moment the first chip lands (the DROP_GAP
            // rule — only the padding varies).
            let chips = self.composer_attachments.iter().enumerate().fold(
                row![].spacing(6),
                |r, (i, att)| {
                    r.push(
                        container(
                            row![
                                iced::widget::image(att.thumb.clone()).height(Length::Fixed(44.0)),
                                button(text("\u{00d7}").size(13))
                                    .padding([2, 6])
                                    .style(theme::pill_button(accent))
                                    .on_press(Event::ComposerRemoveAttachment(i)),
                            ]
                            .spacing(4)
                            .align_y(iced::Alignment::Center),
                        )
                        .padding(3)
                        .style(theme::menu_card),
                    )
                },
            );
            let chips_pad = if self.composer_attachments.is_empty() {
                0.0
            } else {
                8.0
            };
            let mut composer = column![
                container(
                    scrollable(chips).direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::new().width(0).scroller_width(0),
                    ))
                )
                .padding(iced::Padding::ZERO.bottom(chips_pad))
            ];
            composer = composer.push(
                row![
                    // Grows with the draft up to GTK's cap (MAX_GROW_LINES ≈
                    // 110 px), then scrolls inside; the font follows the
                    // terminal's size setting as GTK's apply_terminal_style
                    // did.
                    text_editor(&self.composer)
                        .placeholder(placeholder)
                        .max_height(110)
                        .padding([7, 14])
                        .size(self.settings.appearance.font_size as f32 + 1.0)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                        .style(theme::editor(accent))
                        .key_binding(|kp| {
                            use iced::keyboard::{Key, key::Named};
                            match kp.key.as_ref() {
                                // Enter sends; Shift+Enter is the newline.
                                // Ctrl+Enter reaches the same handler, which
                                // turns it into focus-terminal (GTK's
                                // capture-phase alias).
                                Key::Named(Named::Enter) if !kp.modifiers.shift() => {
                                    Some(text_editor::Binding::Custom(Event::ComposerSend))
                                }
                                Key::Named(Named::Enter) => Some(text_editor::Binding::Enter),
                                Key::Character(c)
                                    if c.eq_ignore_ascii_case("v")
                                        && kp.modifiers.command()
                                        && !kp.modifiers.alt()
                                        && matches!(
                                            kp.status,
                                            text_editor::Status::Focused { .. }
                                        ) =>
                                {
                                    Some(text_editor::Binding::Custom(Event::ComposerPaste))
                                }
                                _ => text_editor::Binding::from_key_press(kp),
                            }
                        })
                        .on_action(Event::ComposerAction),
                    button(text("Send").size(12).font(bold()))
                        .padding([7, 16])
                        .style(theme::primary(accent))
                        .on_press(Event::ComposerSend),
                ]
                .spacing(8)
                .align_y(iced::Alignment::End),
            );
            col = col
                .push(hline())
                .push(container(composer).padding([8, 10]).style(theme::chrome));
        }

        col.into()
    }

    fn view_add_command<'a>(&'a self, form: &'a ProcessForm) -> Element<'a, Event> {
        let accent = self
            .active_project()
            .map(|p| accent_for(p.location.is_remote()))
            .unwrap_or(LOCAL_ACCENT);
        let editing = form.editing.is_some();
        // The category rides the TITLE while editing — it is the one thing
        // the form cannot change. It used to sit as a bare "Command" label
        // beside the Name field, where it read as that field's caption:
        // a Makefile target is detected with its name EQUAL to its command,
        // so both inputs showed "make deploy" and the only word in sight
        // said the first one was the command. A rename typed into the
        // second field then rewrote the command and left the name alone.
        let title = match (editing, form.agent, &form.original_category) {
            (true, _, ProcessCategory::Agent) => "Edit Agent",
            (true, _, ProcessCategory::Terminal) => "Edit Terminal",
            (true, _, ProcessCategory::SSH) => "Edit SSH Connection",
            (true, _, ProcessCategory::Command) => "Edit Command",
            (false, true, _) => "Add Agent",
            (false, false, _) => "Add Command",
        };
        // GTK's EntryRows carry their titles ("Name", "Command") inside the
        // field; iced's text_input has only a placeholder, which vanishes
        // the moment the field holds a value — on the edit form, always.
        let caption = |label: &'static str| {
            text(label)
                .size(11.5)
                .font(bold())
                .color(pal().text_secondary)
        };
        let labeled = |label: &'static str, input: Element<'a, Event>| -> Element<'a, Event> {
            column![caption(label), input].spacing(6).into()
        };

        // GTK's edit dialog is the add form pre-filled, Name row included
        // — a rename is an edit like any other.
        let name_row = labeled(
            "Name",
            text_input("e.g. web", &form.name)
                .on_input(Event::AddCommandName)
                .style(theme::input(accent))
                .padding([8, 14])
                .size(13)
                .into(),
        );

        let mut col = column![text(title).size(16).font(bold())].spacing(14);

        // Picking an agent is choosing WHICH one first; the fields below are
        // the starting point it fills in, all still editable. Only offered
        // when creating — an existing process's command is the thing being
        // edited, and a preset row would silently overwrite it.
        if form.agent && !editing {
            let typed = form.command.trim();
            let mut list = column![].spacing(0);
            for (i, preset) in agents::AGENT_PRESETS.iter().enumerate() {
                let picked = typed == preset.command;
                list = list.push(
                    button(
                        row![
                            text(preset.label).size(12.5).color(pal().text),
                            iced::widget::space::horizontal(),
                            text(preset.command).size(11).color(pal().dim),
                        ]
                        .align_y(iced::Alignment::Center),
                    )
                    .width(Length::Fill)
                    .padding([6, 12])
                    .style(theme::process_row(accent, picked))
                    .on_press(Event::AgentPreset(i)),
                );
            }
            col = col.push(
                column![
                    caption("Agent"),
                    container(list)
                        .padding([4, 0])
                        .style(theme::settings_card)
                        .width(Length::Fill),
                ]
                .spacing(6),
            );
        }

        col = col.push(name_row).push(labeled(
            "Command",
            text_input(
                match form.agent {
                    true => "e.g. claude --model opus",
                    false => "e.g. npm run dev",
                },
                &form.command,
            )
            .on_input(Event::AddCommandCommand)
            .on_submit(Event::AddCommandSubmit)
            .style(theme::input(accent))
            .padding([8, 14])
            .size(13)
            .into(),
        ));
        col = col.push(labeled(
            "Working directory",
            text_input("Optional, defaults to the project", &form.working_dir)
                .on_input(Event::FormWorkingDir)
                .style(theme::input(accent))
                .padding([8, 14])
                .size(13)
                .into(),
        ));
        col = col
            .push(
                iced::widget::checkbox(form.start_with_project)
                    .label("Start with project")
                    .on_toggle(Event::FormToggleStartWith)
                    .size(16)
                    .text_size(12.5),
            )
            .push(
                iced::widget::checkbox(form.auto_restart)
                    .label("Restart on crash")
                    .on_toggle(Event::FormToggleAutoRestart)
                    .size(16)
                    .text_size(12.5),
            );
        // An agent serves no port, so "open in browser when a port appears"
        // is dead weight on this form. The stored flag is left alone rather
        // than forced off, so nothing changes under an existing process.
        if !form.agent {
            col = col.push(
                iced::widget::checkbox(form.open_in_browser)
                    .label("Open in browser when a port appears")
                    .on_toggle(Event::FormToggleOpenBrowser)
                    .size(16)
                    .text_size(12.5),
            );
            // GTK's "Watch Patterns" row. Agents are left out like the
            // browser flag: a file save killing an agent's session is
            // never what anyone wants, and GTK's agent flow has no
            // options at all.
            col = col.push(labeled(
                "Watch patterns",
                text_input(
                    "Comma-separated globs that restart it, e.g. src/**/*.rs, config/*.toml",
                    &form.watch,
                )
                .on_input(Event::FormWatch)
                .style(theme::input(accent))
                .padding([8, 14])
                .size(13)
                .into(),
            ));
        }
        if let Some(error) = &form.error {
            col = col.push(text(error).size(12).color(CRASHED));
        }

        let mut buttons = row![
            button(
                text(if editing { "Save" } else { "Add & Start" })
                    .size(12)
                    .font(bold()),
            )
            .padding([7, 16])
            .style(theme::primary(accent))
            .on_press(Event::AddCommandSubmit),
            button(text("Cancel").size(12))
                .padding([7, 16])
                .style(theme::pill_button(accent))
                .on_press(Event::AddCommandCancel),
        ]
        .spacing(8);
        if editing {
            buttons = buttons.push(iced::widget::space::horizontal()).push(
                button(text("Delete Process").size(12))
                    .padding([7, 16])
                    .style(theme::pill_intent(accent, CRASHED))
                    .on_press(Event::DeleteProcess),
            );
        }
        col = col.push(buttons);

        form_card(col)
    }

    /// The status bar's API caption: the selected agent's own trouble
    /// when it has some — its retry line ("Waiting for API response ·
    /// retry in 2m 34s") or what stopped its turn ("Stopped: Connection
    /// lost mid-response") — otherwise how many agents anywhere are stuck
    /// or stopped. A remote project's request leaves from its HOST, so the
    /// caption names it — Claude Code's "check your network" never says
    /// which network. Each part comes with its colour: amber while
    /// something is still going to happen on its own (a retry, a pending
    /// "continue"), the error red once the agent waits on the user.
    fn api_trouble_summary(&self) -> Vec<(String, iced::Color)> {
        let waiting = pal().restarting;
        let selected = self
            .active_project()
            .and_then(|p| p.entries.get(p.selected).map(|e| (p, e)));
        if let Some((p, e)) = selected {
            let on_host = |mut line: String| {
                if let ProjectLocation::Ssh { host, .. } = &p.location {
                    line.push_str(&format!(" on {host}"));
                }
                line
            };
            if let Some(stall) = &e.stall {
                let mut line = on_host(stall.reason.clone());
                if let Some(wait) = &stall.wait {
                    line.push_str(&format!(" \u{00b7} retry {wait}"));
                }
                return vec![(line, waiting)];
            }
            if let Some(failure) = &e.failure {
                let mut line = on_host(format!("Stopped: {}", failure.reason));
                if let Some(at) = failure.continue_at {
                    let left = at.saturating_duration_since(Instant::now()).as_secs();
                    line.push_str(&format!(
                        " \u{00b7} continuing in {}:{:02}",
                        left / 60,
                        left % 60
                    ));
                } else if failure.held_by_user {
                    line.push_str(" \u{00b7} not continuing: you typed here");
                }
                let color = match failure.continue_at {
                    Some(_) => waiting,
                    None => CRASHED,
                };
                return vec![(line, color)];
            }
        }
        let entries = || self.projects.iter().flat_map(|p| &p.entries);
        let stalled = entries().filter(|e| e.stall.is_some()).count();
        let failed = entries().filter(|e| e.failure.is_some()).count();
        [
            match stalled {
                0 => None,
                1 => Some(String::from("1 agent waiting for its API")),
                n => Some(format!("{n} agents waiting for their API")),
            }
            .map(|line| (line, waiting)),
            match failed {
                0 => None,
                1 => Some(String::from("1 agent stopped by an API error")),
                n => Some(format!("{n} agents stopped by API errors")),
            }
            .map(|line| (line, CRASHED)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The bottom bar, GTK's `status_bar.rs` laid out in the same order:
    /// remote hint + per-project counter + across-projects total on the
    /// left, the git chips and the action buttons on the right.
    fn view_status_bar(&'_ self) -> Element<'_, Event> {
        let project = self.active_project();

        let mut bar = row![].spacing(8).align_y(iced::Alignment::Center);

        // ── Left: where and how much is running ─────────────────────────
        if let Some(hint) = project.and_then(|p| remote_hint(&p.location)) {
            bar = bar.push(tip(
                symbolic(ICON_REMOTE, 13.0, pal().dim).into(),
                hint,
                iced::widget::tooltip::Position::Top,
            ));
        }
        if let Some(p) = project {
            let label = if p.entries.is_empty() {
                p.name.clone()
            } else {
                format!("{} {}/{}", p.name, p.running(), p.entries.len())
            };
            bar = bar.push(text(label).size(11).color(pal().text_secondary));
        }

        // Across every open project — the counter that says something is
        // still running in a project you aren't looking at.
        let total: usize = self.projects.iter().map(|p| p.entries.len()).sum();
        if total > 0 {
            let running: usize = self.projects.iter().map(|p| p.running()).sum();
            if project.is_some() {
                bar = bar.push(text("\u{00b7}").size(11).color(pal().dim));
            }
            let counter = text(format!("Total {running}/{total}"))
                .size(11)
                .color(pal().dim);
            bar = match self.running_summary() {
                Some(summary) => bar.push(tip(
                    counter.into(),
                    summary,
                    iced::widget::tooltip::Position::Top,
                )),
                None => bar.push(counter),
            };
        }

        // An agent stuck retrying its API, or stopped by an error: the
        // selected one by its own line, else a count of those elsewhere —
        // the sidebar's pills say which, this says why.
        for (trouble, color) in self.api_trouble_summary() {
            bar = bar.push(text("\u{00b7}").size(11).color(pal().dim));
            bar = bar.push(text(trouble).size(11).color(color));
        }

        // GTK's update chip: amber caption text in the left cluster, two
        // states behind one click (`OpenUpdateCard` dispatches on the
        // badge, as GTK's single handler does).
        let chip = match &self.update_badge {
            UpdateBadge::Hidden => None,
            UpdateBadge::Available(info) => Some((
                format!("Update available: v{}", info.latest_version),
                "See what changed and install",
            )),
            UpdateBadge::RestartRequired => Some((
                "Restart to finish updating".to_string(),
                "A newer TuxFlow is installed; this window is still running the old one",
            )),
        };
        if let Some((label, hint)) = chip {
            bar = bar.push(tip(
                button(text(label).size(11).font(bold()).color(pal().update_chip))
                    .padding([2, 6])
                    .style(theme::ghost(pal().update_chip))
                    .on_press(Event::OpenUpdateCard)
                    .into(),
                hint.to_string(),
                iced::widget::tooltip::Position::Top,
            ));
        }

        // The open project's next task, once it is due today or overdue:
        // the sidebar card says the same, but the sidebar can be hidden.
        if let Some(project) = project
            && let Some(hint) = self.schedule_hints.get(&project.id)
            && hint.tone != DueTone::Soon
        {
            let ink = if hint.tone == DueTone::Late {
                CRASHED
            } else {
                pal().text_secondary
            };
            bar = bar.push(text("\u{00b7}").size(11).color(pal().dim));
            bar = bar.push(tip(
                button(text(banner::ellipsize(&hint.line, 48)).size(11).color(ink))
                    .padding([2, 6])
                    .style(theme::ghost(ink))
                    .on_press(Event::OpenSchedule(Some(project.id)))
                    .into(),
                String::from("Open this project's schedule"),
                iced::widget::tooltip::Position::Top,
            ));
        }

        bar = bar.push(iced::widget::space::horizontal());

        // ── Right: git chips, then the actions ──────────────────────────
        if let Some(chip) = self.view_git_sync_chip() {
            bar = bar.push(chip);
        }
        if let Some(chip) = self.view_git_changes_chip() {
            bar = bar.push(chip);
        }

        // GTK's browser button: icon-only, the URL on hover (its `Open
        // {url}` tooltip verbatim). A text chip sat here first — a real
        // URL is wide enough to crowd out the actions beside it. Ahead of
        // Focus (GTK puts it after) on Nikola's ask: it comes and goes
        // with the badge, and appearing between two standing buttons made
        // the whole right end jump.
        let url = project.and_then(|p| {
            p.entries
                .get(p.selected)
                .and_then(|e| browser_url(p, &e.config.name))
        });
        if let Some(url) = url {
            bar = bar.push(tip(
                button(symbolic(ICON_EXTERNAL, 13.0, pal().text_secondary))
                    .padding([3, 7])
                    .style(theme::toolbar_icon(false))
                    .on_press(Event::OpenBadge)
                    .into(),
                format!("Open {url}"),
                iced::widget::tooltip::Position::Top,
            ));
        }

        bar = bar.push(tip(
            button(symbolic(ICON_FOCUS, 13.0, pal().text_secondary))
                .padding([3, 7])
                .style(theme::toolbar_icon(!self.sidebar_visible))
                .on_press(Event::ToggleSidebar)
                .into(),
            String::from("Focus"),
            iced::widget::tooltip::Position::Top,
        ));

        // Clear / Stop / Restart act on the SELECTED process, so they are
        // dead without one. Stop is hidden rather than disabled when it
        // isn't running — you can't stop what isn't going (GTK parity).
        let selected = project.and_then(|p| {
            p.entries
                .get(p.selected)
                .map(|e| (p.id, p.selected, e.is_running()))
        });
        if let Some((id, index, running)) = selected {
            bar = bar.push(tip(
                button(symbolic(ICON_CLEAR, 13.0, pal().text_secondary))
                    .padding([3, 7])
                    .style(theme::toolbar_icon(false))
                    .on_press(Event::ClearTerminal)
                    .into(),
                String::from("Clear"),
                iced::widget::tooltip::Position::Top,
            ));
            if running {
                bar = bar.push(tip(
                    button(symbolic(ICON_STOP, 13.0, CRASHED))
                        .padding([3, 7])
                        .style(theme::toolbar_icon(false))
                        .on_press(Event::Stop { project: id, index })
                        .into(),
                    String::from("Stop"),
                    iced::widget::tooltip::Position::Top,
                ));
            }
            bar = bar.push(tip(
                button(symbolic(ICON_RESTART, 13.0, pal().text_secondary))
                    .padding([3, 7])
                    .style(theme::toolbar_icon(false))
                    .on_press(Event::Restart { project: id, index })
                    .into(),
                String::from("Restart"),
                iced::widget::tooltip::Position::Top,
            ));
        }

        container(bar)
            .padding([5, 12])
            .width(Length::Fill)
            .style(theme::chrome)
            .into()
    }

    /// "project: proc, proc" per project, for the total counter's tooltip.
    /// None when nothing is running — an empty tooltip is worse than none.
    fn running_summary(&self) -> Option<String> {
        let lines: Vec<String> = self
            .projects
            .iter()
            .filter_map(|p| {
                let names: Vec<&str> = p
                    .entries
                    .iter()
                    .filter(|e| e.is_running())
                    .map(|e| e.config.name.as_str())
                    .collect();
                (!names.is_empty()).then(|| format!("{}: {}", p.name, names.join(", ")))
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// Branch + ↓ to pull / ↑ to push; one click syncs both ways. Needs a
    /// branch as well as a repo — a detached HEAD has nothing to pull to
    /// or push from, so the whole chip goes away.
    fn view_git_sync_chip(&'_ self) -> Option<Element<'_, Event>> {
        let project = self.active_project()?;
        let git = project.git.as_ref()?;
        if git.branch.is_empty() || git.branch == "(detached)" {
            return None;
        }
        // THIS project's sync, not anyone's: a sync started on another card
        // must not dress this chip in a spinner it didn't ask for.
        let syncing = self.git_syncing.contains(&project.id);

        let mut content = row![text(format!("\u{2387} {}", git.branch)).size(10.5)]
            .spacing(5)
            .align_y(iced::Alignment::Center);
        // While a sync runs the counters stand down: the pre-sync numbers
        // sitting next to a spinner read as "the sync did nothing". The
        // spinner holds through the settle window too (`GitSyncSettled`),
        // so it hands over to fresh numbers, never a stale flash.
        if syncing {
            content = content.push(spinner(pal().text_secondary, self.sync_spin.phase));
        } else {
            if git.behind > 0 {
                content = content.push(
                    text(format!("\u{2193}{}", git.behind))
                        .size(10.5)
                        .color(pal().git_behind),
                );
            }
            if git.ahead > 0 {
                content = content.push(
                    text(format!("\u{2191}{}", git.ahead))
                        .size(10.5)
                        .color(pal().git_added),
                );
            }
        }

        let hint = match (git.ahead, git.behind) {
            _ if syncing => String::from("Syncing\u{2026}"),
            (0, 0) => String::from("Pull & Push (in sync \u{2014} click to fetch)"),
            (a, 0) => format!("Pull & Push ({a} to push)"),
            (0, b) => format!("Pull & Push ({b} to pull)"),
            (a, b) => format!("Pull & Push ({a} to push, {b} to pull)"),
        };

        let mut chip = button(content)
            .padding([3, 9])
            .style(theme::pill_button(pal().text_secondary));
        if !syncing {
            chip = chip.on_press(Event::GitSync);
        }
        Some(tip(chip.into(), hint, iced::widget::tooltip::Position::Top))
    }

    /// Working-tree `+N −M`; click opens the Git Changes view. Text only,
    /// and shown only while the tree is dirty: a clean repo has nothing to
    /// see there, and the sync chip beside it already says where the
    /// branch stands. `changes_chip_parts` decides what it carries.
    fn view_git_changes_chip(&'_ self) -> Option<Element<'_, Event>> {
        let project = self.active_project()?;
        project.git.as_ref()?;
        let stat = project.diffstat;

        let mut content = row![].spacing(5).align_y(iced::Alignment::Center);
        for (label, color) in changes_chip_parts(stat)? {
            content = content.push(text(label).size(10.5).color(color));
        }

        // Exact numbers live in the tooltip; the chip carries the compact
        // ones. Untracked files can't show in the line counts — git diff
        // doesn't see them — so they are named here instead.
        let mut parts = Vec::new();
        if stat.files > 0 {
            parts.push(format!(
                "{} files: +{} \u{2212}{}",
                stat.files, stat.added, stat.removed
            ));
        }
        if stat.untracked > 0 {
            parts.push(format!("{} untracked", stat.untracked));
        }
        let hint = if parts.is_empty() {
            String::from("Git Changes")
        } else {
            format!("Git Changes ({})", parts.join(", "))
        };

        Some(tip(
            button(content)
                .padding([3, 9])
                .style(theme::pill_button(pal().text_secondary))
                .on_press(Event::OpenGitChanges)
                .into(),
            hint,
            iced::widget::tooltip::Position::Top,
        ))
    }

    /// Arm (or re-arm) the debounced geometry save: one write ~1 s after
    /// the last move/resize. Without it, only a clean close would save —
    /// and `make dev-iced` (cargo watch) kills the process on rebuild.
    fn debounce_geometry_save(&mut self) -> Task<Event> {
        self.geometry_gen += 1;
        let generation = self.geometry_gen;
        Task::perform(tokio::time::sleep(Duration::from_secs(1)), move |_| {
            Event::GeometrySettled(generation)
        })
    }

    /// A capture-mode keypress from the hotkeys page: bind it, or report
    /// the conflict, GTK-style.
    fn finish_capture(
        &mut self,
        action: tuxflow_core::config::keybindings::ShortcutAction,
        key: &iced::keyboard::Key,
        modifiers: iced::keyboard::Modifiers,
    ) -> Task<Event> {
        use iced::keyboard::Key;
        let Some(state) = &mut self.settings_ui else {
            return Task::none();
        };
        // Esc cancels; lone modifiers keep listening.
        if matches!(key.as_ref(), Key::Named(iced::keyboard::key::Named::Escape)) {
            state.capturing = None;
            return Task::none();
        }
        let Some(display) = keys::chord_string(key, modifiers) else {
            return Task::none();
        };
        // Conflict: some *other* action already holds this chord.
        let conflict = tuxflow_core::config::keybindings::action_metadata()
            .into_iter()
            .find(|(other, _, _)| {
                *other != action && self.settings.keybindings.get(*other) == display
            });
        if let Some((_, holder, _)) = conflict {
            state.capturing = None;
            state.conflict = Some((action, holder));
            return Task::none();
        }
        state.capturing = None;
        state.conflict = None;
        self.settings.keybindings.set(action, display);
        self.settings.save();
        self.rebuild_keys();
        Task::none()
    }

    /// New chords take effect now: rebuild the matcher and re-reserve in
    /// every live terminal. Reservations are additive: the OLD chord's
    /// Passthrough stays in terminals open at the time, so that chord is
    /// swallowed there (neither typed nor acted on) until the terminal is
    /// respawned; a stale Copy/Paste row keeps the widget's own action,
    /// which is what the stock table had there anyway.
    fn rebuild_keys(&mut self) {
        self.app_keys = AppKeys::from_settings(&self.settings.keybindings);
        let reservations = self.app_keys.reservations();
        for project in &mut self.projects {
            for entry in &mut project.entries {
                if let Some(term) = entry.terminal.as_mut() {
                    term.handle(iced_term::Command::AddBindings(reservations.clone()));
                }
            }
        }
    }

    /// One settings change: mutate, save immediately (GTK-dialog manners),
    /// and apply live wherever this shell has the consumer.
    fn handle_settings(&mut self, msg: settings_ui::Msg) -> Task<Event> {
        use settings_ui::Msg;
        // Interacting clears stale capture feedback.
        if let Some(state) = &mut self.settings_ui
            && !matches!(msg, Msg::Capture(_))
        {
            state.conflict = None;
        }
        match msg {
            Msg::Close => {
                self.settings_ui = None;
                return self.focus_selected_terminal();
            }
            Msg::Page(page) => {
                if let Some(state) = &mut self.settings_ui {
                    state.page = page;
                    state.capturing = None;
                    state.copied = None;
                    state.sound_error = None;
                }
                return Task::none();
            }
            Msg::ColorScheme(label) => {
                self.settings.appearance.theme = label.to_lowercase();
                self.apply_scheme();
            }
            Msg::AccentApp(label) => {
                self.settings.appearance.accent_color = accent_name_for_label(label);
            }
            Msg::AccentLocal(label) => {
                self.settings.appearance.local_accent_color = accent_name_for_label(label);
                self.apply_accents();
            }
            Msg::AccentRemote(label) => {
                self.settings.appearance.remote_accent_color = accent_name_for_label(label);
                self.apply_accents();
            }
            Msg::AttentionColor(label) => {
                let palette = tuxflow_core::config::palette::ATTENTION_COLORS;
                if let Some(c) = palette.iter().find(|c| c.label == label) {
                    self.settings.appearance.attention_color = c.name.to_string();
                    theme::set_attention(c.name);
                }
            }
            Msg::FocusIndicator(label) => {
                // Read by the view each frame — nothing to broadcast.
                if let Some((name, _)) = tuxflow_core::config::settings::FOCUS_INDICATOR_CHOICES
                    .iter()
                    .find(|(_, l)| *l == label)
                {
                    self.settings.appearance.focus_indicator = name.to_string();
                }
            }
            Msg::TermTheme(label) => {
                let idx = tuxflow_core::config::palette::theme_choices()
                    .iter()
                    .position(|l| *l == label)
                    .unwrap_or(0);
                self.settings.appearance.terminal_theme =
                    tuxflow_core::config::palette::theme_name(idx as u32).to_string();
                self.broadcast_theme();
            }
            Msg::UiFontFamily(family) => {
                fonts::apply_ui_family(&family);
                self.settings.appearance.ui_font_family = family;
            }
            Msg::FontFamily(family) => {
                self.settings.appearance.font_family = family;
                self.broadcast_font();
            }
            Msg::FontSize(v) => {
                self.settings.appearance.font_size = v;
                self.broadcast_font();
            }
            Msg::FontWeight(v) => {
                self.settings.appearance.font_weight = v;
                self.broadcast_font();
            }
            Msg::BoldWeight(v) => {
                self.settings.appearance.bold_font_weight = v;
                self.broadcast_font();
            }
            Msg::LineHeight(v) => {
                self.settings.appearance.line_height = v;
                self.broadcast_font();
            }
            Msg::LetterSpacing(v) => {
                self.settings.appearance.letter_spacing = v;
                self.broadcast_font();
            }
            Msg::Scrollback(v) => {
                self.settings.appearance.scrollback_lines = v;
            }
            Msg::SingleExpand(v) => {
                self.settings.sidebar.single_project_expand = v;
                if v {
                    self.collapse_all_but_active();
                }
            }
            Msg::AutoHide(v) => self.settings.sidebar.auto_hide_sidebar = v,
            Msg::KeybindHints(v) => self.settings.sidebar.show_keybind_hints = v,
            Msg::RecentFirst(v) => {
                self.settings.sidebar.recent_first = v;
                // Both directions re-sort — GTK's set_recent_first applies
                // the manual order when switched OFF, not a freeze of
                // whatever recency had produced.
                self.sort_projects();
            }
            Msg::NotifyCrash(v) => self.settings.notifications.on_crash = v,
            Msg::NotifyRestart(v) => self.settings.notifications.on_auto_restart = v,
            Msg::NotifyFileWatch(v) => self.settings.notifications.on_file_watch_restart = v,
            Msg::NotifyFinish(v) => self.settings.notifications.on_process_finish = v,
            Msg::NotifyTaskDue(v) => self.settings.notifications.on_task_due = v,
            Msg::NotifyAgentIdle(v) => self.settings.notifications.on_agent_idle = v,
            Msg::NotifySilenceFallback(v) => {
                self.settings.notifications.on_agent_idle_silence_fallback = v;
            }
            Msg::IdleThreshold(v) => self.settings.notifications.agent_idle_silence_seconds = v,
            Msg::SuppressFocused(v) => self.settings.notifications.suppress_when_focused = v,
            Msg::SoundEnabled(v) => self.settings.notifications.sound_enabled = v,
            Msg::Sound(label) => {
                if let Some(id) = sound_id_for_label(label) {
                    self.settings.notifications.sound_name = id;
                }
            }
            Msg::AgentSound(agent, label) => {
                let value = sound_id_for_label(label);
                match agent {
                    0 => self.settings.notifications.claude_sound_name = value,
                    1 => self.settings.notifications.codex_sound_name = value,
                    _ => self.settings.notifications.gemini_sound_name = value,
                }
            }
            Msg::TestNotification => {
                notify::test(&self.settings.notifications);
                return Task::none();
            }
            Msg::PreviewSound(agent) => {
                let n = &self.settings.notifications;
                let id = match agent {
                    Some(0) => n.claude_sound_name.clone(),
                    Some(1) => n.codex_sound_name.clone(),
                    Some(_) => n.gemini_sound_name.clone(),
                    None => None,
                }
                .unwrap_or_else(|| n.sound_name.clone());
                let result = tuxflow_core::util::sounds::play_sound(&id);
                if let Some(state) = &mut self.settings_ui {
                    state.sound_error = result.err();
                }
                return Task::none();
            }
            Msg::Capture(action) => {
                if let Some(state) = &mut self.settings_ui {
                    state.conflict = None;
                    state.capturing = Some(action);
                }
                return Task::none();
            }
            Msg::ResetKeys => {
                self.settings.keybindings =
                    tuxflow_core::config::keybindings::KeybindingsSettings::default();
                self.rebuild_keys();
            }
            Msg::Composer(v) => self.settings.tools.agent_composer = v,
            Msg::AutoContinue(v) => self.settings.tools.agent_auto_continue = v,
            Msg::RemoteMic(v) => {
                self.settings.tools.remote_microphone = v;
                // Applies live, to projects that are already open, in both
                // directions — on bridges them, off tears every bridge down.
                remote::mic::set_enabled(v);
                // Flipping this on is the one moment the user is actually
                // looking for a result, so report failures instead of only
                // logging them. Saves here because the arm returns early.
                if v {
                    self.settings.save();
                    return Task::perform(
                        tokio::task::spawn_blocking(remote::mic::wait_ready_all),
                        |joined| Event::MicBridgeReport(joined.unwrap_or_default()),
                    );
                }
            }
            Msg::Editor(label) => {
                if let Some((cmd, _)) = tuxflow_core::config::settings::EDITOR_CHOICES
                    .iter()
                    .find(|(_, l)| *l == label)
                {
                    self.settings.tools.default_editor = cmd.to_string();
                }
            }
            Msg::ReuseEditor(v) => self.settings.tools.reuse_editor_window = v,
            Msg::TerminalApp(label) => {
                if let Some((cmd, _)) = tuxflow_core::config::settings::TERMINAL_CHOICES
                    .iter()
                    .find(|(_, l)| *l == label)
                {
                    self.settings.tools.default_terminal = cmd.to_string();
                }
            }
            Msg::McpEnabled(v) => {
                self.settings.integrations.mcp_enabled = v;
                // Live, both ways, on every Ready project — GTK's switch
                // needs a restart to rebind. Processes already running keep
                // the socket path they were born with (a deterministic path,
                // so it is right again the moment the server is back).
                self.settings.save();
                let tasks: Vec<Task<Event>> = (0..self.projects.len())
                    .map(|pidx| {
                        if v {
                            self.start_mcp(pidx)
                        } else {
                            self.stop_mcp(pidx);
                            Task::none()
                        }
                    })
                    .collect();
                return Task::batch(tasks);
            }
            Msg::ToggleSetup(idx) => {
                if let Some(state) = &mut self.settings_ui {
                    state.setup_open = if state.setup_open == Some(idx) {
                        None
                    } else {
                        Some(idx)
                    };
                    state.copied = None;
                }
                return Task::none();
            }
            Msg::CopySetup(tool, config) => {
                if let Some(state) = &mut self.settings_ui {
                    state.copied = Some(tool);
                }
                return iced::clipboard::write(config.to_string());
            }
            Msg::OpenSource => {
                if let Err(e) = open::that("https://github.com/markovic-nikola/tuxflow") {
                    log::warn!("open source url: {e}");
                }
                return Task::none();
            }
        }
        self.settings.save();
        Task::none()
    }

    /// Make the palette match Settings → Color Scheme (System follows the
    /// portal). Live: every view helper reads `theme::pal()` per frame.
    fn apply_scheme(&mut self) {
        theme::set_scheme(effective_light(
            &self.settings.appearance.theme,
            self.system_light,
        ));
    }

    fn apply_accents(&mut self) {
        theme::set_accents(
            &self.settings.appearance.local_accent_color,
            &self.settings.appearance.remote_accent_color,
        );
    }

    /// Single-expand just switched on: only the active project stays open.
    fn collapse_all_but_active(&mut self) {
        for (i, project) in self.projects.iter_mut().enumerate() {
            project.expanded = i == self.active;
        }
        self.persist_expanded();
    }

    /// Open or close one project's card and save it. GTK parity:
    /// single-expand collapses the others when one opens.
    fn set_expanded(&mut self, pidx: usize, open: bool) {
        self.projects[pidx].expanded = open;
        if open && self.settings.sidebar.single_project_expand {
            for (i, p) in self.projects.iter_mut().enumerate() {
                if i != pidx {
                    p.expanded = false;
                }
            }
        }
        self.persist_expanded();
    }

    /// A filter shows the rows of a collapsed project without opening it,
    /// so a process picked or started from those rows vanished again the
    /// moment the filter closed. Acting on a row is the user opening the
    /// project: make it stick.
    fn keep_filtered_open(&mut self, pidx: usize) {
        if self.sidebar_filter().is_some() {
            self.ensure_expanded(pidx);
        }
    }

    /// Open a project's card if it is closed: a filtered row acted on, a
    /// task handed to an agent or a session adopted from the host, whose
    /// row would otherwise stay hidden.
    fn ensure_expanded(&mut self, pidx: usize) {
        if !self.projects[pidx].expanded {
            self.set_expanded(pidx, true);
        }
    }

    /// Save every project's open/closed state — single-expand changes the
    /// OTHER projects too, and saving only the clicked one brought them
    /// back open at the next launch (or on the other machine).
    fn persist_expanded(&mut self) {
        let states: Vec<(String, bool)> = self
            .projects
            .iter()
            .map(|p| (p.key(), p.expanded))
            .collect();
        self.saved.record_expanded(states);
    }

    /// The running tier's project keys, top to bottom as drawn under
    /// recent-first (`self.projects` is kept sorted).
    fn running_keys(&self) -> Vec<String> {
        self.projects
            .iter()
            .filter(|p| p.has_running())
            .map(|p| p.key())
            .collect()
    }

    /// Order the sidebar by whichever rule the setting names.
    fn sort_projects(&mut self) {
        if self.settings.sidebar.recent_first {
            self.sort_projects_recent_first();
        } else {
            self.sort_projects_manual();
        }
    }

    /// GTK's sidebar order (`sort_project_rows` in project_list.rs), not a
    /// flat recency sort: TWO TIERS. Projects with something running sit on
    /// top in stable start order (`last_used` ASCENDING — a newly started
    /// project appends BELOW the already-running, so their positions hold
    /// still), stopped ones below it most-recently-used first, and
    /// never-used projects tie at zero and keep the manual order at the
    /// bottom. "Used" is the last tier FLIP, start or stop — see
    /// [`Self::refresh_recent_order`]. Project ids keep timers safe — only
    /// the vec order changes.
    fn sort_projects_recent_first(&mut self) {
        let active_id = self.projects.get(self.active).map(|p| p.id);
        let (saved, state) = (&self.saved, &self.state);
        let keys: HashMap<u64, (std::cmp::Reverse<bool>, i64, usize)> = self
            .projects
            .iter()
            .map(|p| {
                let key = p.key();
                let manual = saved
                    .directories
                    .iter()
                    .position(|d| d == &key)
                    .unwrap_or(usize::MAX);
                (
                    p.id,
                    recent_order_key(p.has_running(), state.get_last_used(&key), manual),
                )
            })
            .collect();
        self.projects.sort_by_key(|p| keys[&p.id]);
        if let Some(id) = active_id
            && let Some(idx) = self.projects.iter().position(|p| p.id == id)
        {
            self.active = idx;
        }
    }

    /// The order with recent-first OFF: the manual (saved) one — GTK's
    /// `desired = order` branch. Turning the setting off must actually go
    /// back, not freeze whatever recency had produced.
    fn sort_projects_manual(&mut self) {
        let active_id = self.projects.get(self.active).map(|p| p.id);
        let saved = &self.saved;
        let keys: HashMap<u64, usize> = self
            .projects
            .iter()
            .map(|p| {
                let key = p.key();
                let manual = saved
                    .directories
                    .iter()
                    .position(|d| d == &key)
                    .unwrap_or(usize::MAX);
                (p.id, manual)
            })
            .collect();
        self.projects.sort_by_key(|p| keys[&p.id]);
        if let Some(id) = active_id
            && let Some(idx) = self.projects.iter().position(|p| p.id == id)
        {
            self.active = idx;
        }
    }

    /// Stamp and re-sort on running-tier FLIPS — GTK's
    /// `refresh_project_running_state`, centralized: both edges stamp
    /// `last_used` (starting floats the project to the bottom of the
    /// running tier, stopping slots it at the TOP of the stopped tier —
    /// stamping only on start would order stopped projects by when they
    /// were last STARTED, so stopping the one you started first would drop
    /// it below projects you had already stopped). Runs at the top of
    /// `update()`, the git-view invalidation idiom, so no status-mutation
    /// site can be missed — exits arrive async, and stop/start/restart are
    /// eight call sites. The event AFTER the mutating one applies the
    /// order (a release always follows a press), which is also GTK's
    /// deferred-to-idle timing.
    /// The socket a process of this project should be told about — the
    /// host-side one for a remote project (where the agent runs), the local
    /// one otherwise; `None` while the server is switched off.
    fn mcp_socket_for(&self, pidx: usize) -> Option<String> {
        if !self.settings.integrations.mcp_enabled {
            return None;
        }
        let project = &self.projects[pidx];
        Some(if project.location.is_remote() {
            tuxflow_core::mcp::remote::remote_socket_path(&project.name)
        } else {
            tuxflow_core::mcp::server::socket_path(&project.name)
        })
    }

    /// Bring the project's MCP server up (setting on, not already up):
    /// its own bridge and socket, and for a remote project the reverse
    /// forward that puts that socket on the host. Returns the task that
    /// turns the agent's commands into events; it ends when the server's
    /// last sender is dropped and is aborted by [`Self::stop_mcp`].
    fn start_mcp(&mut self, pidx: usize) -> Task<Event> {
        use tuxflow_core::mcp::{bridge::McpBridge, remote as mcp_remote, server};
        if !self.settings.integrations.mcp_enabled || self.projects[pidx].mcp.is_some() {
            return Task::none();
        }
        let (bridge, rx) = McpBridge::isolated();
        let project = &self.projects[pidx];
        let handle =
            server::start_mcp_server(&project.name, &project.location.dir_str(), bridge.clone());
        let id = project.id;
        let stream = iced::futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|cmd| (mcp::Request::new(cmd), rx))
        });
        let (task, commands) = Task::run(stream, move |request| Event::McpCommand {
            project: id,
            request,
        })
        .abortable();
        self.projects[pidx].mcp = Some(McpLink {
            handle,
            bridge,
            commands,
            // Force the first sync to write the table.
            fingerprint: 0,
        });
        if let Some((key, spec)) = self.mcp_forward_spec(pidx) {
            mcp_remote::ensure(&key, spec);
        }
        self.sync_mcp_snapshots();
        task
    }

    /// The reverse forward a remote project's running server needs, under
    /// the key core files it by; `None` for local projects and while the
    /// server is down.
    fn mcp_forward_spec(
        &self,
        pidx: usize,
    ) -> Option<(String, tuxflow_core::mcp::remote::ForwardSpec)> {
        let project = &self.projects[pidx];
        let link = project.mcp.as_ref()?;
        let ProjectLocation::Ssh { host, dir } = &project.location else {
            return None;
        };
        Some((
            project.key(),
            tuxflow_core::mcp::remote::ForwardSpec {
                host: host.clone(),
                project_name: project.name.clone(),
                remote_dir: dir.clone(),
                local_socket: link.handle.socket_path().to_string(),
            },
        ))
    }

    /// Stop the project's server: socket files removed, command stream
    /// aborted, and a remote project's forward torn down (its host-side
    /// socket files with it).
    fn stop_mcp(&mut self, pidx: usize) {
        let Some(link) = self.projects[pidx].mcp.take() else {
            return;
        };
        link.handle.stop();
        link.commands.abort();
        let project = &self.projects[pidx];
        if let Some(host) = project.location.host() {
            tuxflow_core::mcp::remote::close(&project.key(), host, &project.name);
        }
    }

    /// Republish a remote project's launch list on its host (core
    /// `remote::launch`) when what it is built from has moved: a process
    /// added, renamed, edited or removed, the project renamed, the MCP
    /// setting flipped. Only once the probe has delivered the real process
    /// list — an empty list published during load would wipe the host's.
    /// Runs on every event; the fingerprint is hashed without allocating,
    /// and the publish itself goes to a background worker.
    fn sync_launch_lists(&mut self) {
        for pidx in 0..self.projects.len() {
            let project = &self.projects[pidx];
            let Some(host) = project.location.host() else {
                continue;
            };
            if !matches!(project.phase, Phase::Ready) {
                continue;
            }
            let mcp_socket = self.mcp_socket_for(pidx);
            let usage_line = self.usage_line_for(pidx);
            let project = &self.projects[pidx];
            let fingerprint = processes::launch_fingerprint(
                &project.name,
                mcp_socket.as_deref(),
                usage_line,
                project.icon.as_deref(),
                project.entries.iter().map(|e| &e.config),
            );
            if fingerprint == project.launch_fingerprint {
                continue;
            }
            let key = project.key();
            let entries: Vec<_> = project
                .entries
                .iter()
                .filter_map(|e| {
                    processes::launch_entry(
                        &project.location,
                        &e.config,
                        mcp_socket.as_deref(),
                        usage_line,
                    )
                })
                .collect();
            let name = project.name.clone();
            let dir = project.location.dir_str();
            let icon = project.icon.clone();
            remote::launch::ensure_picker(host);
            // Built on the publish worker: the avatar is decoded and
            // rendered there, never on this thread.
            remote::launch::submit_with(host, &key.clone(), move || {
                let png = icon.and_then(|path| avatar_png::render(&path, remote::launch::ICON_PX));
                remote::launch::publish_script(&key, &name, &dir, &entries, png.as_deref())
            });
            self.projects[pidx].launch_fingerprint = fingerprint;
        }
        self.sync_launch_order();
    }

    /// Tell each host the order the sidebar shows its projects in, so the
    /// phone app lists them the same way (core `launch::order_script`).
    /// `self.projects` IS that order, whichever rule sorted it; a project
    /// starting or stopping moves it under recent-first. Hashed without
    /// allocating on every event; every host is rewritten when it moves.
    fn sync_launch_order(&mut self) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for p in &self.projects {
            if let remote::ProjectLocation::Ssh { host, dir } = &p.location {
                (host, dir).hash(&mut h);
            }
        }
        let fingerprint = h.finish() | 1;
        if fingerprint == self.launch_order {
            return;
        }
        self.launch_order = fingerprint;
        let mut hosts: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
        for p in &self.projects {
            if let Some(host) = p.location.host() {
                hosts.entry(host).or_default().push(p.key());
            }
        }
        for (host, keys) in hosts {
            remote::launch::submit(
                host,
                remote::launch::ORDER_JOB,
                remote::launch::order_script(&keys),
            );
        }
    }

    /// Rewrite each live server's snapshot table when what it is built
    /// from has moved (status, detected URL, a new run). Runs on every
    /// event; the fingerprint is hashed without allocating, the rebuild
    /// clones strings only when it fires.
    fn sync_mcp_snapshots(&mut self) {
        let now = Instant::now();
        for project in &mut self.projects {
            let Some(link) = project.mcp.as_mut() else {
                continue;
            };
            let ports = &project.ports;
            let fingerprint = mcp::fingerprint(
                project
                    .entries
                    .iter()
                    .map(|e| (e, ports.get_url(&e.config.name))),
            );
            if fingerprint == link.fingerprint {
                continue;
            }
            link.fingerprint = fingerprint;
            let dir = project.location.dir_str();
            let snapshots = project
                .entries
                .iter()
                .map(|e| mcp::snapshot(e, ports.get_url(&e.config.name), &dir, now))
                .collect();
            link.bridge.replace_snapshots(snapshots);
        }
    }

    /// An agent's tool call, answered through the oneshot it carries. The
    /// lifecycle half goes through the same paths as the sidebar's
    /// buttons, but leaves the user on the process they are looking at
    /// (`keep_view`); logs come straight off the grid (fork patch 25).
    fn handle_mcp_command(&mut self, project: u64, request: mcp::Request) -> Task<Event> {
        use tuxflow_core::mcp::bridge::{CommandResult, McpCommand};
        let Some(command) = request.take() else {
            return Task::none();
        };
        let (name, reply, action) = match command {
            McpCommand::StartProcess { name, reply } => (name, reply, "start"),
            McpCommand::StopProcess { name, reply } => (name, reply, "stop"),
            McpCommand::RestartProcess { name, reply } => (name, reply, "restart"),
            McpCommand::AgentEvent(report) => {
                self.agent_event(project, report);
                return Task::none();
            }
            McpCommand::CopyText { text, reply } => {
                let Some(pidx) = self.project_index(project) else {
                    let _ = reply.send(CommandResult::Error("Project is closed".into()));
                    return Task::none();
                };
                let chars = text.chars().count();
                let name = self.projects[pidx].name.clone();
                log::info!("MCP: clipboard ← {chars} characters from '{name}'");
                let _ = reply.send(CommandResult::Ok(format!(
                    "Copied {chars} characters to the user's clipboard"
                )));
                return Task::batch([
                    iced::clipboard::write(text),
                    self.show_toast(Toast::copied(&name, chars)),
                ]);
            }
            McpCommand::ListTasks {
                include_done,
                reply,
            } => {
                // A closed project answers with an empty list.
                let list = self.project_index(project).map(|pidx| {
                    self.schedule_changed();
                    tuxflow_core::mcp::tasks::list(
                        &self.schedule,
                        &self.projects[pidx].key(),
                        include_done,
                        self.now_local,
                    )
                });
                let _ = reply.send(list.unwrap_or_default());
                return Task::none();
            }
            McpCommand::AddTask {
                title,
                date,
                time,
                notes,
                reply,
            } => {
                let Some(pidx) = self.project_index(project) else {
                    let _ = reply.send(CommandResult::Error("Project is closed".into()));
                    return Task::none();
                };
                let (key, name) = (self.projects[pidx].key(), self.projects[pidx].name.clone());
                self.schedule_changed();
                let added = tuxflow_core::mcp::tasks::add(
                    &mut self.schedule,
                    &key,
                    &title,
                    &date,
                    time.as_deref(),
                    notes.as_deref(),
                    self.now_local,
                );
                self.schedule_changed();
                return match added {
                    Ok(added) => {
                        log::info!("MCP: task '{}' added to '{name}'", added.title);
                        let _ = reply.send(CommandResult::Ok(format!(
                            "Added for {} (id {})",
                            added.when, added.id
                        )));
                        // Never silently: a task nobody saw arrive is a
                        // reminder nobody expects.
                        self.show_toast(Toast::task(
                            "Agent scheduled a task",
                            format!("{} \u{b7} {} \u{b7} {name}", added.title, added.when),
                        ))
                    }
                    Err(why) => {
                        let _ = reply.send(CommandResult::Error(why));
                        Task::none()
                    }
                };
            }
            McpCommand::CompleteTask { id, reply } => {
                let Some(pidx) = self.project_index(project) else {
                    let _ = reply.send(CommandResult::Error("Project is closed".into()));
                    return Task::none();
                };
                let (key, name) = (self.projects[pidx].key(), self.projects[pidx].name.clone());
                let done = tuxflow_core::mcp::tasks::complete(&mut self.schedule, &key, &id);
                self.schedule_changed();
                return match done {
                    Ok(title) => {
                        log::info!("MCP: task '{title}' ticked off in '{name}'");
                        let _ = reply.send(CommandResult::Ok(format!("Marked done: {title}")));
                        self.show_toast(Toast::task(
                            "Agent ticked off a task",
                            format!("{title} \u{b7} {name}"),
                        ))
                    }
                    Err(why) => {
                        let _ = reply.send(CommandResult::Error(why));
                        Task::none()
                    }
                };
            }
            McpCommand::SendFile { path, reply } => {
                let Some(pidx) = self.project_index(project) else {
                    let _ = reply.send(CommandResult::Error("Project is closed".into()));
                    return Task::none();
                };
                let state = &self.projects[pidx];
                let name = state.name.clone();
                let host = state.location.host().map(String::from);
                let resolved = remote::download::resolve(&state.location.dir_str(), &path);
                // The agent is answered from the worker: its tool call
                // waits on the transfer, not on this event loop.
                return Task::perform(
                    tokio::task::spawn_blocking(move || {
                        let result = receive_file(host.as_deref(), &resolved);
                        let _ = reply.send(match &result {
                            Ok(path) => CommandResult::Ok(match host {
                                Some(_) => {
                                    format!("Saved on the user's machine as {}", path.display())
                                }
                                None => format!("Given to the user: {}", path.display()),
                            }),
                            Err(e) => CommandResult::Error(e.clone()),
                        });
                        result
                    }),
                    move |joined| Event::FileReceived {
                        project: name.clone(),
                        result: joined
                            .unwrap_or_else(|e| Err(format!("download worker died: {e}"))),
                    },
                );
            }
            McpCommand::ReadLogs { name, lines, reply } => {
                let result = match self.entry_by_name(project, &name) {
                    Some((pidx, index)) => match &self.projects[pidx].entries[index].terminal {
                        Some(term) => CommandResult::Ok(term.recent_text(lines)),
                        None => CommandResult::Error(format!("Process '{name}' has not run yet")),
                    },
                    None => CommandResult::Error(format!("Process '{name}' not found")),
                };
                let _ = reply.send(result);
                return Task::none();
            }
        };
        let Some((pidx, index)) = self.entry_by_name(project, &name) else {
            let _ = reply.send(CommandResult::Error(format!("Process '{name}' not found")));
            return Task::none();
        };
        let running = self.projects[pidx].entries[index].is_running();
        let result = match action {
            "start" if running => {
                CommandResult::Error(format!("Process '{name}' is already running"))
            }
            "stop" if !running => CommandResult::Error(format!("Process '{name}' is not running")),
            "stop" => {
                self.stop(pidx, index);
                CommandResult::Ok(format!("Process '{name}' stopped"))
            }
            _ => {
                if running {
                    self.stop(pidx, index);
                }
                let past = if action == "start" {
                    "started"
                } else {
                    "restarted"
                };
                self.keep_view(pidx, |app| app.start_fresh(pidx, index));
                CommandResult::Ok(format!("Process '{name}' {past}"))
            }
        };
        log::info!(
            "MCP: {action} '{name}' → {}",
            match &result {
                CommandResult::Ok(m) | CommandResult::Error(m) => m.as_str(),
            }
        );
        let _ = reply.send(result);
        Task::none()
    }

    /// Raise `toast`, replacing whatever is up, and time its exit.
    fn show_toast(&mut self, mut toast: Toast) -> Task<Event> {
        self.toast_serial += 1;
        let id = self.toast_serial;
        toast.id = id;
        let stay = toast.stay();
        self.toast = Some(toast);
        Task::perform(tokio::time::sleep(stay), move |_| Event::ToastExpire(id))
    }

    /// The (project, entry) an MCP command names — the socket is per
    /// project, so the name resolves inside that project only.
    fn entry_by_name(&self, project: u64, name: &str) -> Option<(usize, usize)> {
        let pidx = self.project_index(project)?;
        let index = self.projects[pidx]
            .entries
            .iter()
            .position(|e| e.config.name == name)?;
        Some((pidx, index))
    }

    fn refresh_recent_order(&mut self) {
        let mut flipped = false;
        let now = unix_now();
        for pidx in 0..self.projects.len() {
            let running = self.projects[pidx].has_running();
            if self.projects[pidx].was_running == running {
                continue;
            }
            self.projects[pidx].was_running = running;
            let key = self.projects[pidx].key();
            self.state.set_last_used(&key, now);
            flipped = true;
        }
        if flipped && self.settings.sidebar.recent_first {
            self.sort_projects_recent_first();
        }
    }

    /// A maximized close keeps the last normal size and position on disk,
    /// so unmaximizing after relaunch restores them.
    fn save_window_state(&mut self, maximized: bool, position: Option<iced::Point>) {
        let window = &mut self.state.window;
        window.maximized = maximized;
        if !maximized {
            window.width = self.window_size.width as i32;
            window.height = self.window_size.height as i32;
            // `None` (Wayland: no positioning) keeps the values on disk.
            if let Some(pos) = position {
                window.x = Some(pos.x as i32);
                window.y = Some(pos.y as i32);
            }
        }
        self.state.save();
    }

    fn subscription(&self) -> Subscription<Event> {
        let subs: Vec<_> = self
            .projects
            .iter()
            .flat_map(|p| p.entries.iter())
            .filter_map(|e| e.terminal.as_ref())
            .map(|t| t.subscription())
            .collect();
        // One recursive directory watch per LOCAL project with patterns.
        // Keyed on the project id AND the pattern set, so an edit that adds
        // or removes a pattern rebuilds the watch on the next frame and a
        // project with none has no watcher at all (GTK's "No file watch
        // patterns configured"). Remote projects never qualify: their
        // files live on the host.
        let watchers: Vec<_> = self
            .projects
            .iter()
            .filter(|p| matches!(p.phase, Phase::Ready))
            .filter_map(|p| match &p.location {
                ProjectLocation::Local(dir) => Some((p, dir)),
                ProjectLocation::Ssh { .. } => None,
            })
            .filter_map(|(p, dir)| {
                let set = WatchSet::from_configs(p.entries.iter().map(|e| &e.config));
                (!set.is_empty())
                    .then(|| file_watch_subscription(p.id, dir.clone(), set.signature()))
            })
            .collect();
        Subscription::batch([
            Subscription::batch(subs).map(Event::Terminal),
            Subscription::batch(watchers),
            // Ignored-status keys only — anything a focused widget consumed
            // never reaches the hotkeys.
            iced::keyboard::listen().map(Event::Hotkey),
            // The palette's input consumes the first Esc to unfocus itself,
            // which left a palette that neither typed nor closed. Only while
            // it is up, and only the CAPTURED press (the ignored one is the
            // Hotkey cascade's) — a terminal's vim Esc never comes this way.
            if self.palette_open {
                iced::event::listen_with(|event, status, _| match (event, status) {
                    (
                        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                            ..
                        }),
                        iced::event::Status::Captured,
                    ) => Some(Event::PaletteClose),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
            iced::window::resize_events().map(|(_, size)| Event::WindowResized(size)),
            iced::event::listen_with(|event, _, _| match event {
                iced::Event::Window(iced::window::Event::Moved(_)) => Some(Event::WindowMoved),
                iced::Event::Window(iced::window::Event::FileDropped(path)) => {
                    Some(Event::FileDropped(path))
                }
                iced::Event::Window(iced::window::Event::FileHovered(_)) => {
                    Some(Event::FileHover(true))
                }
                iced::Event::Window(iced::window::Event::FilesHoveredLeft) => {
                    Some(Event::FileHover(false))
                }
                // Tracked continuously because a right-press event carries
                // no position — this is where its context menu opens.
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                    Some(Event::CursorMoved(position))
                }
                // A drag ends wherever the button comes up — over the pane,
                // the ghost, off the list — so the release is read here,
                // whatever widget captured it.
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                    iced::mouse::Button::Left,
                )) => Some(Event::PointerReleased),
                // The keycap reveal. Taken from ModifiersChanged rather than
                // KeyPressed because a bare modifier is not a key press —
                // and read regardless of capture status, since the terminal
                // swallows the keyboard whenever it has focus, which is
                // exactly when the hint is wanted.
                iced::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(m)) => {
                    Some(Event::ModifiersHeld(m))
                }
                // Focus loss drops held state (keycaps, a drag) — see the
                // handler.
                iced::Event::Window(iced::window::Event::Unfocused) => Some(Event::WindowUnfocused),
                iced::Event::Window(iced::window::Event::Focused) => Some(Event::WindowFocused),
                _ => None,
            }),
            // exit_on_close_request(false): the close button routes through
            // update so geometry gets saved first (GTK parity).
            iced::window::close_requests().map(Event::WindowCloseRequested),
        ])
    }
}

/// A corner card reporting what an agent did on this machine.
#[derive(Debug, Clone)]
struct Toast {
    id: u64,
    title: String,
    detail: String,
    /// A delivered file: the card gains Open / Show in folder and stays
    /// long enough to reach them.
    file: Option<std::path::PathBuf>,
}

impl Toast {
    /// The clipboard was replaced — said aloud, because otherwise the next
    /// paste is a surprise.
    fn copied(project: &str, chars: usize) -> Self {
        Toast {
            id: 0,
            title: "Agent copied to your clipboard".into(),
            detail: format!(
                "{chars} character{} · {project}",
                if chars == 1 { "" } else { "s" }
            ),
            file: None,
        }
    }

    fn file(project: &str, path: std::path::PathBuf) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Toast {
            id: 0,
            title: format!("{name} from {project}"),
            detail: home_relative(&path),
            file: Some(path),
        }
    }

    /// The schedule changed at an agent's hand.
    fn task(title: &str, detail: String) -> Self {
        Toast {
            id: 0,
            title: title.into(),
            detail,
            file: None,
        }
    }

    fn stay(&self) -> Duration {
        Duration::from_secs(if self.file.is_some() { 15 } else { 4 })
    }
}

/// Where a host stands with keeping its own tasks (`App::host_links`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostLink {
    /// A connect is under way.
    Connecting,
    /// It keeps them; `busy` = a batch or a refresh is under way.
    Owned { busy: bool },
    /// It cannot (another architecture, no binary in this install): its
    /// tasks stay in this desktop's file.
    Unsupported,
    /// Out of reach since then; asked again after [`HOST_RETRY`].
    Failed(Instant),
}

/// "1 task change" / "3 task changes".
fn changes(n: usize) -> String {
    format!("{n} task change{}", if n == 1 { "" } else { "s" })
}

/// `path` with the home directory written as `~`.
fn home_relative(path: &std::path::Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(|p| p.to_owned())) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// The file an agent's `send_file` names, on this machine: fetched into
/// Downloads from `host`, or — the project being local — the file itself,
/// since a copy would only be a second file to keep in step. A local file
/// under the temp directory is the exception: agents are told to make
/// hand-over files there, and it does not outlive a reboot, so it is
/// copied to Downloads like a remote one.
/// Blocking — call from a worker.
fn receive_file(host: Option<&str>, resolved: &str) -> Result<std::path::PathBuf, String> {
    let downloads = || {
        dirs::download_dir()
            .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
            .ok_or("this machine has no Downloads folder".to_string())
    };
    match host {
        Some(host) => remote::download::fetch_file(host, resolved, &downloads()?),
        None => {
            let path = remote::download::local_path(resolved);
            if !path.is_file() {
                return Err(format!("not a file: {}", path.display()));
            }
            if path.starts_with(std::env::temp_dir()) {
                remote::download::copy_unique(&path, &downloads()?)
            } else {
                Ok(path)
            }
        }
    }
}

/// The toast, bottom right above the status bar. Its layer fills the
/// window but only the buttons take the pointer, so the terminal under it
/// stays clickable.
fn view_toast(toast: &Toast) -> Element<'_, Event> {
    let close = button(text("\u{00d7}").size(12))
        .padding([2, 7])
        .style(theme::ghost(pal().text))
        .on_press(Event::ToastDismiss);
    let mut card = column![
        row![
            text(&toast.title)
                .size(13)
                .font(bold())
                .color(pal().text)
                .width(Length::Fill),
            close,
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center),
        text(&toast.detail).size(11).color(pal().text_secondary),
    ]
    .spacing(4);
    if let Some(path) = &toast.file {
        let action = |label: &'static str, target: std::path::PathBuf| {
            button(text(label).size(11))
                .padding([4, 12])
                .style(theme::pill_button(LOCAL_ACCENT))
                .on_press(Event::ToastOpen(target))
        };
        let mut actions = row![action("Open", path.clone())].spacing(8);
        if let Some(folder) = path.parent() {
            actions = actions.push(action("Show in folder", folder.to_path_buf()));
        }
        card = card.push(container(actions).padding(iced::Padding::ZERO.top(6)));
    }
    container(
        container(card)
            .padding(12)
            .width(320)
            .style(theme::form_card),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(iced::Alignment::End)
    .align_y(iced::Alignment::End)
    .padding(iced::Padding::new(16.0).bottom(44))
    .into()
}

/// The bytes to type for `files`: each path as the machine running the
/// terminal sees it — uploaded first when that machine is `host`.
/// Blocking — call from a worker.
/// Does the clipboard hold files copied in a file manager? Asked by a
/// remote terminal's Paste (fork patch 37) on the UI thread: one selection
/// round trip, and only when the paste chord is pressed.
fn clipboard_has_files() -> bool {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard_file_list(&mut clipboard))
        .is_ok_and(|files| !files.is_empty())
}

/// The files a file manager copied. A `text/uri-list` ends its lines in
/// CRLF (RFC 2483, and GTK writes it so), and arboard splits on `\n`
/// alone, so every path came back ending in a carriage return — a name
/// no file has, and the upload failed.
fn clipboard_file_list(
    clipboard: &mut arboard::Clipboard,
) -> Result<Vec<std::path::PathBuf>, arboard::Error> {
    Ok(clipboard
        .get()
        .file_list()?
        .into_iter()
        .map(without_cr)
        .collect())
}

fn without_cr(path: std::path::PathBuf) -> std::path::PathBuf {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    match path.as_os_str().as_bytes().strip_suffix(b"\r") {
        Some(bytes) => std::ffi::OsString::from_vec(bytes.to_vec()).into(),
        None => path,
    }
}

fn typed_file_paths(host: Option<&str>, files: &[std::path::PathBuf]) -> Result<Vec<u8>, String> {
    let mut typed = String::new();
    for (i, file) in files.iter().enumerate() {
        let path = match host {
            Some(host) => {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
                    + i as u128;
                let path = remote::upload_file(host, file, stamp)?;
                log::info!("file upload: {} → {host}:{path}", file.display());
                path
            }
            None => file.display().to_string(),
        };
        typed.push_str(&remote::typed_path(&path));
        typed.push(' ');
    }
    Ok(typed.into_bytes())
}

/// Which palette Settings → Color Scheme asks for: "light", "dark", or
/// "system" resolved through the portal's answer (no answer = dark, the
/// shell's native scheme).
fn effective_light(setting: &str, system_light: Option<bool>) -> bool {
    match setting {
        "light" => true,
        "system" => system_light.unwrap_or(false),
        _ => false,
    }
}

/// A CSS-style numeric weight (the settings file's unit, GTK's Pango
/// scale) to the nearest of iced's nine named weights.
fn font_weight(weight: u32) -> iced::font::Weight {
    match weight {
        0..=149 => iced::font::Weight::Thin,
        150..=249 => iced::font::Weight::ExtraLight,
        250..=349 => iced::font::Weight::Light,
        350..=449 => iced::font::Weight::Normal,
        450..=549 => iced::font::Weight::Medium,
        550..=649 => iced::font::Weight::Semibold,
        650..=749 => iced::font::Weight::Bold,
        750..=849 => iced::font::Weight::ExtraBold,
        _ => iced::font::Weight::Black,
    }
}

/// RGBA8 (what arboard hands over) → PNG bytes.
fn encode_png(image: &arboard::ImageData) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, image.width as u32, image.height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&image.bytes)
            .map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Centered elevated card on the main-pane surface.
/// Debounce before a remote path completion goes out — long enough to skip
/// probing on every keystroke, short enough to feel live over a warm
/// ControlMaster connection. GTK's `SUGGEST_DEBOUNCE_MS`.
const SUGGEST_DEBOUNCE: Duration = Duration::from_millis(250);

/// Detection for the ADD flow, mirroring GTK's `prepare_project_inner(dir,
/// conservative: false)`: an authored `tuxflow.toml` wins outright and leaves
/// nothing to choose between, otherwise the FULL detector runs — the add
/// dialog offers everything, and `finish_add_project` persists whatever the
/// startup loader wouldn't re-detect.
fn detect_for_add(dir: &std::path::Path) -> (String, Vec<detector::DetectedStack>, bool) {
    use tuxflow_core::config::loader;
    let base = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("project"));
    match loader::find_config(dir).and_then(|p| loader::load_config(&p).ok()) {
        Some(config) => (config.project.name, Vec::new(), true),
        None => (base, detector::detect_stacks(dir), false),
    }
}

/// GTK's advice verbatim: BatchMode can't answer a password or a first-time
/// host-key prompt, so the fix is always to connect once by hand.
fn connect_hint(host: &str, err: &ProbeError) -> String {
    match err {
        ProbeError::Invalid(msg) => msg.clone(),
        ProbeError::Unreachable(msg) => format!(
            "{msg}\n\nIf this host needs a password or first-time host-key \
             confirmation, connect once in a terminal (ssh {host}), then retry."
        ),
    }
}

/// Canonical project key from user input: ssh URLs pass through, local
/// paths canonicalize (relative ones against the cwd).
fn normalize_key(input: &str) -> String {
    // The desktop entry passes `%U`, so a directory opened from a file
    // manager arrives as a file:// URI (gio's `File::path` did this
    // conversion in the GTK app). Percent-decode it: a space in a project
    // path is `%20` on the way in.
    let input = match input.strip_prefix("file://") {
        Some(rest) => percent_decode(rest),
        None => input.to_string(),
    };
    match ProjectLocation::parse(&input) {
        ProjectLocation::Local(p) => ProjectLocation::Local(p.canonicalize().unwrap_or(p)).key(),
        remote => remote.key(),
    }
}

/// `%XX` escapes to bytes, lossily — a path is what comes out either way.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Palette label ("Green") back to its settings name ("green").
fn accent_name_for_label(label: &str) -> String {
    tuxflow_core::config::palette::ACCENT_COLORS
        .iter()
        .find(|c| c.label == label)
        .map(|c| c.name)
        .unwrap_or(tuxflow_core::config::palette::FALLBACK_LOCAL)
        .to_string()
}

/// Sound label ("Soft · Badge") back to its id ("soft-badge"); "(Use default)" and
/// unknown labels clear the override.
fn sound_id_for_label(label: &str) -> Option<String> {
    tuxflow_core::util::sounds::BUNDLED_SOUNDS
        .iter()
        .find(|b| b.label == label)
        .map(|b| b.id.to_string())
}

/// What a project's card and the status bar say of its next due task.
struct DueHint {
    /// "15:00 · Staging deploy".
    line: String,
    tone: DueTone,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DueTone {
    Late,
    Today,
    /// Within the days a card looks ahead (core `schedule::HINT_DAYS`).
    Soon,
}

/// A row label that soaks up the slack: it takes the leftover width and
/// clips a too-long name at the edge, instead of wrapping or shoving the
/// chips to its right out of the row (text paints past its bounds unless a
/// clipping container cuts it).
fn clipped_label(label: iced::widget::Text<'_>) -> Element<'_, Event> {
    container(label.wrapping(text::Wrapping::None))
        .width(Length::Fill)
        .clip(true)
        .into()
}

/// One small icon button inside a sidebar hover cluster.
fn row_action(
    icon: &'static [u8],
    tint: iced::Color,
    label: String,
    event: Event,
) -> Element<'static, Event> {
    tip(
        // 12px icon + 2px vertical padding = 16px, safely under the
        // row's text line — a taller button would grow the row on hover
        // and shove everything below it down a few pixels.
        button(symbolic(icon, 12.0, tint))
            .padding([2, 4])
            .style(theme::toolbar_icon(false))
            .on_press(event)
            .into(),
        label,
        iced::widget::tooltip::Position::Bottom,
    )
}

fn open_badge(project: &ProjectState, entry: &ProcessEntry) {
    if let Some(url) = browser_url(project, &entry.config.name) {
        log::info!("open badge {url}");
        if let Err(e) = open::that(&url) {
            log::warn!("open {url} failed: {e}");
        }
    }
}

/// A full URL for the browser, tunnel-mapped on remote projects.
fn browser_url(project: &ProjectState, name: &str) -> Option<String> {
    let port = project.ports.get_port(name)?;
    let local = project.port_map.get(&port).copied().unwrap_or(port);
    match project.ports.get_url(name) {
        Some(url) => Some(remap_url_port(url, port, local)),
        None => Some(format!("http://localhost:{local}")),
    }
}

/// The local ports the auto-open probe must see listening: the badge's
/// port plus every other local port the run printed (Vite's, beside a
/// Laravel server's) and every port in `served` (what the host saw the
/// run listen on), each through the tunnel map on a remote project — a
/// remote port with no forward yet has nothing here to knock on.
fn auto_open_probe_ports(project: &ProjectState, name: &str, served: &[u16]) -> Vec<u16> {
    let mut ports: Vec<u16> = project.ports.get_port(name).into_iter().collect();
    for port in project
        .ports
        .all_local_ports(name)
        .into_iter()
        .chain(served.iter().copied())
    {
        if !ports.contains(&port) {
            ports.push(port);
        }
    }
    if project.location.is_remote() {
        ports
            .into_iter()
            .filter_map(|p| project.port_map.get(&p).copied())
            .collect()
    } else {
        ports
    }
}

/// Whether every port accepts a TCP connect right now. Vite binds
/// `localhost`, which on some hosts is only `::1`, so both loopbacks are
/// tried before a port counts as down.
async fn ports_answer(ports: Vec<u16>) -> bool {
    use tokio::net::TcpStream;
    for port in ports {
        let mut up = false;
        for host in ["127.0.0.1", "::1"] {
            let connect = TcpStream::connect((host, port));
            if let Ok(Ok(_)) = tokio::time::timeout(AUTO_OPEN_PROBE_TIMEOUT, connect).await {
                up = true;
                break;
            }
        }
        if !up {
            log::info!("auto-open: port {port} not answering yet");
            return false;
        }
    }
    true
}

/// Displayed grid as trimmed lines — the detector's input, like VTE's
/// `text_range_format` feed in the GTK app.
fn visible_text(term: &iced_term::Terminal) -> String {
    let content = term.backend().renderable_content();
    let mut lines: Vec<String> = Vec::new();
    let mut current_line: Option<Line> = None;
    for indexed in &content.cells {
        if current_line != Some(indexed.point.line) {
            current_line = Some(indexed.point.line);
            lines.push(String::new());
        }
        lines.last_mut().unwrap().push(indexed.c);
    }
    lines
        .iter()
        .map(|l| l.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Does this row's agent leave usage numbers on its machine?
fn reports_usage(entry: &ProcessEntry) -> bool {
    entry.config.category == ProcessCategory::Agent
        && usage::reports_usage(agents::AgentKind::from_command(&entry.config.command))
}

fn usage_window_name(kind: usage::WindowKind) -> &'static str {
    match kind {
        usage::WindowKind::FiveHour => "5 hours",
        usage::WindowKind::Week => "Week",
    }
}

/// A used share's colour, so the level reads without the number: `calm`
/// while there is room, then the restarting amber, then crashed red — the
/// sidebar's own "attention" and "trouble" hues, both with light-scheme
/// twins.
fn usage_color(used: f32, calm: iced::Color) -> iced::Color {
    if used >= usage::CRIT_PERCENT {
        CRASHED
    } else if used >= usage::WARN_PERCENT {
        pal().restarting
    } else {
        calm
    }
}

/// The colour of a bar or ring with room left: the palette's semantic
/// green ("fine"), which unlike an accent the user cannot repaint. Numbers
/// stay in text colour until they need attention.
fn usage_calm() -> iced::Color {
    pal().git_added
}

/// One window's bar in the usage card.
fn usage_bar<'a>(used: f32) -> Element<'a, Event> {
    const WIDTH: f32 = 96.0;
    const HEIGHT: f32 = 6.0;
    let pill = |color: iced::Color| {
        move |_: &iced::Theme| container::Style {
            background: Some(iced::Background::Color(color)),
            border: iced::Border {
                radius: (HEIGHT / 2.0).into(),
                ..Default::default()
            },
            ..Default::default()
        }
    };
    let fill = usage_color(used, usage_calm());
    container(
        container(column![])
            .width(WIDTH * (used / 100.0).clamp(0.0, 1.0))
            .height(HEIGHT)
            .style(pill(fill)),
    )
    .width(WIDTH)
    .height(HEIGHT)
    .style(pill(theme::alpha(pal().wash, 0.14)))
    .into()
}

fn bold() -> iced::Font {
    iced::Font {
        weight: iced::font::Weight::Bold,
        ..iced::Font::DEFAULT
    }
}

/// Seconds since the epoch, as `last_used` stores them.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The recent-first comparison key for one project, sorted ascending:
/// running tier first, then within it `last_used` ASCENDING (stable start
/// order — GTK appends a newly started project BELOW the already-running),
/// while the stopped tier runs DESCENDING (most recently used first); the
/// sign flip encodes the direction switch into one key. Never-used stopped
/// projects tie at zero and fall to the manual position.
fn recent_order_key(
    running: bool,
    last_used: u64,
    manual: usize,
) -> (std::cmp::Reverse<bool>, i64, usize) {
    let tier_key = match running {
        true => last_used as i64,
        false => -(last_used as i64),
    };
    (std::cmp::Reverse(running), tier_key, manual)
}

/// Start stamps for a rearranged running tier: the tier's own stamps,
/// sorted, with ties pulled apart. Equal stamps (two projects started in
/// the same second) would fall through to the manual order and undo the
/// drop. Ties move DOWN, into the past — a stamp pushed up could outrank
/// the next project to start.
fn strictly_ascending(mut stamps: Vec<u64>) -> Vec<u64> {
    stamps.sort_unstable();
    for i in (0..stamps.len().saturating_sub(1)).rev() {
        stamps[i] = stamps[i].min(stamps[i + 1].saturating_sub(1));
    }
    stamps
}

/// An avatar path we can actually draw, or None for the initials square.
/// Existence is checked HERE, once at load, and never again: a saved icon
/// can outlive the file it names (a deleted logo, a cleared cache), and iced
/// draws a missing image as an empty hole where GTK's initials would be —
/// but `view` runs every frame and has no business touching the disk.
fn usable_icon(path: Option<String>) -> Option<PathBuf> {
    let path = PathBuf::from(path?);
    path.is_file().then_some(path)
}

/// What Copy Path puts on the clipboard: the local path, or the scp-style
/// `host:dir` a remote project pastes straight into scp/rsync.
fn copyable_path(location: &ProjectLocation) -> String {
    match location {
        ProjectLocation::Local(p) => p.to_string_lossy().into_owned(),
        ProjectLocation::Ssh { host, dir } => format!("{host}:{dir}"),
    }
}

/// 1px hairline (the GTK stylesheet's alpha(@borders, .3)) — horizontal.
fn hline() -> Element<'static, Event> {
    container(column![])
        .width(Length::Fill)
        .height(1)
        .style(theme::hairline)
        .into()
}

/// The sidebar card's group separator: the air under the project header
/// and between one category's rows and the next.
/// The sidebar dot's colour for a status (GTK's status-dot classes).
/// The attention badge: a 10 px disc whose 2 px ring is the colour of the
/// surface under it (`theme::attention_badge`). An agent that can't go on
/// without the user adds a halo — the "!" of the design round, which at
/// this size reads as a smudge where a halo still reads as louder.
/// `host` wearing the attention badge on its top-right corner (an avatar,
/// the rail's sidebar toggle); `None` draws none, through the same wrapper
/// so the badge's arrival keeps the tree's shape. "Finished" is a 10 px
/// dot tucked into the corner; "needs you" a 12 px disc carrying a "!",
/// ringed in `surface` and haloed, centred on the same point and so
/// spilling past the corner ([`badged`]) — inside it, it would cover most
/// of a 26 px avatar.
fn attention_corner<'a>(
    host: impl Into<Element<'a, Event>>,
    badge: Option<(iced::Color, iced::Color, Attention)>,
) -> Element<'a, Event> {
    let badge: Element<'a, Event> = match badge {
        None => iced::widget::Space::new().into(),
        Some((color, surface, Attention::Finished)) => container(iced::widget::Space::new())
            .width(10)
            .height(10)
            .style(theme::attention_badge(color, surface))
            .into(),
        Some((color, surface, Attention::NeedsYou)) => {
            let bang = text("!")
                .size(10)
                .line_height(1.0)
                .font(iced::Font {
                    weight: iced::font::Weight::ExtraBold,
                    ..iced::Font::DEFAULT
                })
                .color(theme::attention_ink(color));
            let disc = container(bang)
                .center(16)
                .style(theme::attention_badge(color, surface));
            container(disc)
                .padding(2)
                .style(theme::attention_halo(color))
                .into()
        }
    };
    badged::Badged::new(host, badge).into()
}

fn dot_color(status: &Status, accent: iced::Color) -> iced::Color {
    match status {
        Status::Running => accent,
        Status::Stopped => pal().stopped,
        Status::Crashed(_) => CRASHED,
        Status::Restarting(_) | Status::Reconnecting(_) => pal().restarting,
    }
}

fn group_gap() -> Element<'static, Event> {
    container(column![]).height(3).into()
}

/// The caption's glyph size — a step under the row glyphs at 12, so the
/// caption reads as a label over the rows, not a row of its own.
const CAPTION_ICON: f32 = 11.0;

/// The GTK section header (`sidebar/section_header.rs`), redrawn: the
/// kind's glyph, its title in small caps, a hairline out to the
/// running/total count, all in the dim ink. It takes the seat of the
/// gap between groups, so the category rhythm below it is unchanged.
fn section_caption(
    category: ProcessCategory,
    running: usize,
    total: usize,
) -> Element<'static, Event> {
    let title = match category {
        ProcessCategory::Agent => "AGENTS",
        ProcessCategory::Command => "COMMANDS",
        ProcessCategory::Terminal => "TERMINALS",
        ProcessCategory::SSH => "SSH",
    };
    let ink = pal().dim;
    container(
        row![
            symbolic(category_icon(category), CAPTION_ICON, ink),
            text(title).size(9.5).font(bold()).color(ink),
            container(hline()).width(Length::Fill).padding([0, 2]),
            text(format!("{running}/{total}")).size(9.5).color(ink),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center),
    )
    // Left inset puts the glyph's centre on the rows' dot centre line:
    // the row button pads its 10 px dot 9 px in, so the dot's centre is
    // 14 from the card content edge, and 8.5 + 11 / 2 lands there too.
    .padding(iced::Padding {
        top: 6.0,
        right: 6.0,
        bottom: 3.0,
        left: 8.5,
    })
    .width(Length::Fill)
    .into()
}

/// 1px hairline — vertical.
fn vline() -> Element<'static, Event> {
    container(column![])
        .width(1)
        .height(Length::Fill)
        .style(theme::hairline)
        .into()
}

// The GTK sidebar's icons, vendored from adwaita-icon-theme (see
// assets/icons/README.md) so the shells share the exact glyphs.
const ICON_SIDEBAR: &[u8] = include_bytes!("../assets/icons/sidebar-show-symbolic.svg");
const ICON_FIND: &[u8] = include_bytes!("../assets/icons/edit-find-symbolic.svg");
const ICON_LOGO: &[u8] = include_bytes!("../assets/icons/tuxflow-logo-symbolic.svg");
const ICON_GEAR: &[u8] = include_bytes!("../assets/icons/emblem-system-symbolic.svg");
const ICON_ADD: &[u8] = include_bytes!("../assets/icons/list-add-symbolic.svg");
const ICON_CALENDAR: &[u8] = include_bytes!("../assets/icons/x-office-calendar-symbolic.svg");
const ICON_PLAY: &[u8] = include_bytes!("../assets/icons/media-playback-start-symbolic.svg");
const ICON_STOP: &[u8] = include_bytes!("../assets/icons/media-playback-stop-symbolic.svg");
const ICON_RESTART: &[u8] = include_bytes!("../assets/icons/view-refresh-symbolic.svg");
const ICON_FOCUS: &[u8] = include_bytes!("../assets/icons/focus-windows-symbolic.svg");
const ICON_CLEAR: &[u8] = include_bytes!("../assets/icons/edit-clear-symbolic.svg");
const ICON_EXTERNAL: &[u8] = include_bytes!("../assets/icons/external-link-symbolic.svg");
const ICON_REMOTE: &[u8] = include_bytes!("../assets/icons/tuxflow-remote-symbolic.svg");
const ICON_AGENT: &[u8] = include_bytes!("../assets/icons/tuxflow-agent-symbolic.svg");
const ICON_COMMAND: &[u8] = include_bytes!("../assets/icons/view-list-symbolic.svg");
const ICON_TERMINAL: &[u8] = include_bytes!("../assets/icons/utilities-terminal-symbolic.svg");
const ICON_SSH: &[u8] = include_bytes!("../assets/icons/network-server-symbolic.svg");

/// The glyph a sidebar group wears in its gutter — the same four the GTK
/// app put on its section captions (`section_header.rs`), minus the
/// caption: the groups are already told apart by the gap between them,
/// the gutter only names them.
fn category_icon(category: ProcessCategory) -> &'static [u8] {
    match category {
        ProcessCategory::Agent => ICON_AGENT,
        ProcessCategory::Command => ICON_COMMAND,
        ProcessCategory::Terminal => ICON_TERMINAL,
        ProcessCategory::SSH => ICON_SSH,
    }
}

/// A symbolic icon: the baked-in fill is overridden by the tint, which
/// is what makes these behave like GTK's -symbolic icons.
fn symbolic(bytes: &'static [u8], px: f32, tint: iced::Color) -> iced::widget::svg::Svg<'static> {
    iced::widget::svg(iced::widget::svg::Handle::from_memory(bytes))
        .width(px)
        .height(px)
        .style(move |_, _| iced::widget::svg::Style { color: Some(tint) })
}

/// The pane with nothing to show — GTK's welcome StatusPage: the logo,
/// dimmed like a symbolic icon there, over what is missing and the way to
/// add it.
fn welcome_pane<'a>(message: &'a str, actions: Element<'a, Event>) -> Element<'a, Event> {
    container(
        column![
            symbolic(ICON_LOGO, 224.0, pal().dim.scale_alpha(0.45)),
            text(message).size(14).color(pal().dim),
            actions,
        ]
        .spacing(14)
        .align_x(iced::Alignment::Center),
    )
    .center_x(Length::Fill)
    .center_y(Length::Fill)
    .style(theme::pane)
    .into()
}

/// `host:dir` for a remote project — what the status bar's remote glyph
/// says on hover. None for a local one: the icon isn't shown at all.
fn remote_hint(location: &ProjectLocation) -> Option<String> {
    match location {
        ProjectLocation::Local(_) => None,
        ProjectLocation::Ssh { host, dir } => Some(format!("{host}:{dir}")),
    }
}

/// GTK's `should_notify`, minus the lookups: with the suppression off
/// everything notifies; with it on, only what the user is NOT looking at
/// — a focused window showing that very terminal is the one case dropped.
fn notification_allowed(suppress_when_focused: bool, window_focused: bool, visible: bool) -> bool {
    !(suppress_when_focused && window_focused && visible)
}

/// The status bar's changes chip, as `(label, color)` badges: `+N` and
/// `−M` when the tree has line changes, else the file count — untracked
/// files and binary or mode-only edits count no lines under `git diff`,
/// and the chip is the way into Git Changes, so it must not vanish while
/// there is something to commit. `None` on a clean tree hides the chip.
fn changes_chip_parts(
    stat: tuxflow_core::remote::git::DiffStat,
) -> Option<Vec<(String, iced::Color)>> {
    let mut parts = Vec::new();
    if stat.added > 0 {
        parts.push((
            format!("+{}", git_view::compact_count(stat.added)),
            pal().git_added,
        ));
    }
    if stat.removed > 0 {
        parts.push((
            format!("\u{2212}{}", git_view::compact_count(stat.removed)),
            pal().git_removed,
        ));
    }
    if parts.is_empty() {
        let files = stat.files + stat.untracked;
        if files == 0 {
            return None;
        }
        let noun = if files == 1 { "file" } else { "files" };
        parts.push((format!("{files} {noun}"), pal().text_secondary));
    }
    Some(parts)
}

/// The watcher stream for one local project: core's debounced recursive
/// watch (`watch::start`) reporting every batch as `FilesChanged`. The
/// pattern signature is part of the key only — matching happens in the
/// handler against the LIVE entries, so a rename lands without a rebuild.
/// The watcher lives inside the pending future: when iced drops the
/// subscription (project closed, patterns changed) the future is
/// cancelled and the watcher thread with it.
fn file_watch_subscription(
    project: u64,
    dir: PathBuf,
    signature: Vec<(String, Vec<String>)>,
) -> Subscription<Event> {
    Subscription::run_with((project, dir, signature), |(project, dir, _)| {
        let project = *project;
        let dir = dir.clone();
        iced::stream::channel(16, async move |tx| {
            let _watcher = watch::start(&dir, move |paths| {
                let mut tx = tx.clone();
                if tx.try_send(Event::FilesChanged { project, paths }).is_err() {
                    log::warn!("file watcher: change report dropped (channel full)");
                }
            });
            std::future::pending::<()>().await;
        })
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn copied_file_paths_lose_the_uri_lists_carriage_return() {
        use std::path::PathBuf;
        assert_eq!(
            without_cr(PathBuf::from("/tmp/a b.png\r")),
            PathBuf::from("/tmp/a b.png")
        );
        assert_eq!(
            without_cr(PathBuf::from("/tmp/plain")),
            PathBuf::from("/tmp/plain")
        );
    }

    #[test]
    fn file_uris_from_the_launcher_become_paths() {
        assert_eq!(
            super::percent_decode("/home/n/my%20app/%C3%A9"),
            "/home/n/my app/é"
        );
        // A stray % stays put; the launcher key still parses as a path.
        assert_eq!(super::percent_decode("/a%zz/b"), "/a%zz/b");
        assert_eq!(super::percent_decode("/trailing%2"), "/trailing%2");
        let key = super::normalize_key("file:///definitely/not/there");
        assert_eq!(key, "/definitely/not/there");
    }

    use super::*;

    const SPAN: f32 = 160.0;

    #[test]
    fn changes_chip_hides_clean_and_names_lineless_changes() {
        use tuxflow_core::remote::git::DiffStat;
        let labels = |stat: DiffStat| -> Vec<String> {
            changes_chip_parts(stat)
                .unwrap_or_default()
                .into_iter()
                .map(|(label, _)| label)
                .collect()
        };
        assert!(changes_chip_parts(DiffStat::default()).is_none());
        let both = DiffStat {
            files: 2,
            added: 1200,
            removed: 3,
            untracked: 1,
        };
        assert_eq!(labels(both), ["+1.2K", "\u{2212}3"]);
        let added_only = DiffStat {
            files: 1,
            added: 4,
            ..Default::default()
        };
        assert_eq!(labels(added_only), ["+4"]);
        // No lines to count, but something to commit: the way in stays.
        let untracked = DiffStat {
            untracked: 1,
            ..Default::default()
        };
        assert_eq!(labels(untracked), ["1 file"]);
        let binary_and_new = DiffStat {
            files: 2,
            untracked: 1,
            ..Default::default()
        };
        assert_eq!(labels(binary_and_new), ["3 files"]);
    }

    #[test]
    fn focus_gate_drops_only_the_watched_terminal() {
        // Suppression off: always.
        for focused in [false, true] {
            for visible in [false, true] {
                assert!(notification_allowed(false, focused, visible));
            }
        }
        // Suppression on: dropped only when focused AND visible.
        assert!(!notification_allowed(true, true, true));
        assert!(notification_allowed(true, true, false), "another pane");
        assert!(notification_allowed(true, false, true), "window unfocused");
        assert!(notification_allowed(true, false, false));
    }

    #[test]
    fn ramp_advances_then_settles() {
        let mut a = Anim::default();
        let g = a.start();
        assert_eq!(a.eased(), 0.0);
        // Ten 16ms frames cover a 160ms span exactly.
        for _ in 0..9 {
            assert!(a.tick(g, SPAN), "ramp stopped early");
        }
        assert!(!a.tick(g, SPAN), "ramp should have arrived");
        assert!(a.settled());
        assert_eq!(a.eased(), 1.0);
    }

    #[test]
    fn stale_ticks_are_dropped() {
        let mut a = Anim::default();
        let old = a.start();
        a.tick(old, SPAN);
        let new = a.start();
        assert_ne!(old, new);
        // The abandoned chain must not advance the restarted ramp — two
        // live chains would run it at double speed.
        assert!(!a.tick(old, SPAN));
        assert_eq!(a.eased(), 0.0);
    }

    #[test]
    fn reversal_is_continuous() {
        let mut a = Anim::default();
        let g = a.start();
        for _ in 0..3 {
            a.tick(g, SPAN);
        }
        // Reversing mid-glide: the widget's position is `1 - eased`, and
        // the new ramp has to start exactly there or it visibly jumps.
        let mirrored = 1.0 - a.eased();
        a.restart_at(mirrored);
        assert!(
            (a.eased() - mirrored).abs() < 1e-5,
            "{} != {mirrored}",
            a.eased()
        );
    }

    /// `(name, category)` → a running entry.
    fn up(name: &str, category: ProcessCategory) -> ProcessEntry {
        let mut e = ProcessEntry::new(ProcessConfig {
            name: name.into(),
            command: format!("echo {name}"),
            working_dir: None,
            start_with_project: false,
            auto_restart: false,
            open_in_browser: false,
            restart_when_changed: Vec::new(),
            env: Default::default(),
            category,
            auto_named: false,
            display_name: None,
        });
        e.status = Status::Running;
        e
    }

    fn down(name: &str, category: ProcessCategory) -> ProcessEntry {
        let mut e = up(name, category);
        e.status = Status::Stopped;
        e
    }

    #[test]
    fn slots_follow_drawn_order_not_entry_order() {
        // The reported card: four commands with an agent saved third. The
        // agent draws at the TOP of the card, so it must own Ctrl+1 — the
        // old code numbered by entry index and labelled it Ctrl+3, which is
        // what made the sidebar read 3,1,2,4,5 down the screen.
        use ProcessCategory::{Agent, Command};
        let entries = vec![
            up("dev", Command),
            up("build", Command),
            up("shopify app launch status", Agent),
            up("deploy", Command),
            up("deploy shopify config", Command),
        ];
        let targets = switch_targets_of([entries.as_slice()]);
        assert_eq!(targets, vec![(0, 2), (0, 0), (0, 1), (0, 3), (0, 4)]);
    }

    #[test]
    fn categories_draw_agents_commands_terminals_ssh() {
        // Must match GTK's `running_names_in_sidebar_order`; the iced port
        // had Terminal and SSH the other way round.
        use ProcessCategory::{Agent, Command, SSH, Terminal};
        let entries = vec![
            up("s", SSH),
            up("t", Terminal),
            up("c", Command),
            up("a", Agent),
        ];
        let order: Vec<usize> = sidebar_order(&entries).collect();
        assert_eq!(order, vec![3, 2, 1, 0]);
    }

    /// GTK's sort_project_rows contract: running projects on top in START
    /// order (ascending stamps — the newest start sits at the BOTTOM of
    /// the tier, so the already-running rows hold still), stopped ones
    /// below it most-recently-used first, never-used last in manual order.
    #[test]
    fn recent_first_orders_in_two_tiers() {
        let mut rows = [
            ("stopped-recent", recent_order_key(false, 200, 0)),
            ("running-old", recent_order_key(true, 50, 1)),
            ("never-used-b", recent_order_key(false, 0, 3)),
            ("running-new", recent_order_key(true, 90, 4)),
            ("stopped-older", recent_order_key(false, 100, 5)),
            ("never-used-a", recent_order_key(false, 0, 2)),
        ];
        rows.sort_by_key(|(_, k)| *k);
        let order: Vec<&str> = rows.iter().map(|(n, _)| *n).collect();
        assert_eq!(
            order,
            vec![
                "running-old",
                "running-new",
                "stopped-recent",
                "stopped-older",
                "never-used-a",
                "never-used-b",
            ]
        );
    }

    /// A drop in the running tier reuses the tier's stamps; they must come
    /// back strictly ascending or the sort breaks ties by manual order.
    #[test]
    fn restamped_tier_keeps_the_dropped_order() {
        assert_eq!(strictly_ascending(vec![90, 50, 70]), vec![50, 70, 90]);
        // Same-second starts are pulled apart downward, never past "now".
        assert_eq!(strictly_ascending(vec![70, 70, 70]), vec![68, 69, 70]);
        assert_eq!(strictly_ascending(vec![69, 70, 70]), vec![68, 69, 70]);
        assert!(strictly_ascending(vec![]).is_empty());

        let dropped = ["c", "a", "b"];
        let mut rows: Vec<_> = dropped
            .iter()
            .zip(strictly_ascending(vec![70, 70, 50]))
            .enumerate()
            // Manual order runs the other way, so a tie would show.
            .map(|(i, (name, stamp))| (*name, recent_order_key(true, stamp, 9 - i)))
            .collect();
        rows.sort_by_key(|(_, k)| *k);
        let order: Vec<&str> = rows.iter().map(|(n, _)| *n).collect();
        assert_eq!(order, dropped);
    }

    #[test]
    fn stopped_rows_take_no_slot() {
        // GTK only numbers running processes: the chord's whole job is to
        // focus a terminal, and a stopped row has none.
        use ProcessCategory::Command;
        let entries = vec![
            down("a", Command),
            up("b", Command),
            down("c", Command),
            up("d", Command),
        ];
        assert_eq!(
            switch_targets_of([entries.as_slice()]),
            vec![(0, 1), (0, 3)]
        );
    }

    #[test]
    fn numbering_runs_across_projects() {
        // Global, not per-card — Ctrl+N addresses the whole sidebar.
        use ProcessCategory::Command;
        let a = vec![up("a1", Command), up("a2", Command)];
        let b = vec![up("b1", Command)];
        let targets = switch_targets_of([a.as_slice(), b.as_slice()]);
        assert_eq!(targets, vec![(0, 0), (0, 1), (1, 0)]);
    }

    #[test]
    fn numbering_stops_at_nine() {
        use ProcessCategory::Command;
        let entries: Vec<ProcessEntry> = (0..12).map(|i| up(&i.to_string(), Command)).collect();
        assert_eq!(switch_targets_of([entries.as_slice()]).len(), SWITCH_SLOTS);
    }
}

#[cfg(test)]
mod auto_open_tests {
    use super::*;

    /// A port nothing listens on fails the probe; one with a listener
    /// passes, and a dead port anywhere in the list fails the whole set.
    #[tokio::test]
    async fn probe_answers_only_when_every_port_listens() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let live = listener.local_addr().unwrap().port();
        // Bind-then-drop yields a port that is free right now.
        let dead = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(ports_answer(vec![]).await);
        assert!(ports_answer(vec![live]).await);
        assert!(!ports_answer(vec![dead]).await);
        assert!(!ports_answer(vec![live, dead]).await);
        drop(listener);
    }
}
