use crate::actions::Action;
use crate::backend;
use crate::bindings::{Binding, BindingAction, BindingsLayout, InputKind};
use crate::font::TermFont;
use crate::settings::{BackendSettings, FontSettings, Settings, ThemeSettings};
use crate::theme::{ColorPalette, Theme};
use crate::AlacrittyEvent;
use iced::futures::stream::BoxStream;
use iced::futures::{SinkExt, StreamExt};
use iced::widget::canvas::Cache;
use iced::Subscription;
use std::hash::{Hash, Hasher};
use std::io::Result;
use std::sync::Arc;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::sync::Mutex;

#[derive(Debug, Clone)]
pub enum Event {
    BackendCall(u64, backend::Command),
}

#[derive(Debug, Clone)]
pub enum Command {
    ChangeTheme(Box<ColorPalette>),
    ChangeFont(FontSettings),
    AddBindings(Vec<(Binding<InputKind>, BindingAction)>),
    ProxyToBackend(backend::Command),
    /// Hold reporting (patch 22): with it on, a bare Space auto-repeat
    /// surfaces as `Action::HoldRepeat` instead of being written, and a
    /// Space release as `Action::HoldRelease`. Off by default.
    SetHoldRelay(bool),
    /// Paste yield (patch 37): asked before Paste writes the clipboard's
    /// text; `true` leaves the chord uncaptured for the embedder instead.
    /// `None` (the default) always pastes the text.
    SetPasteYield(Option<PasteYield>),
}

/// The embedder's "is this clipboard mine to paste?" (patch 37). A file
/// copied in a file manager offers its local path as text too, and on a
/// terminal whose shell is on another machine that path names nothing:
/// the embedder uploads the file instead, which it can do only if the
/// widget lets the chord through. The widget reads text alone, so the
/// question is the embedder's.
#[derive(Clone)]
pub struct PasteYield(pub Arc<dyn Fn() -> bool + Send + Sync>);

impl std::fmt::Debug for PasteYield {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PasteYield")
    }
}

pub struct Terminal {
    pub id: u64,
    widget_id: iced::widget::Id,
    pub(crate) font: TermFont,
    pub(crate) theme: Theme,
    pub(crate) cache: Cache,
    pub(crate) bindings: BindingsLayout,
    pub(crate) hold_relay: bool,
    pub(crate) paste_yield: Option<PasteYield>,
    pub(crate) backend: backend::Backend,
    backend_event_rx: Arc<Mutex<UnboundedReceiver<(u64, AlacrittyEvent)>>>,
}

impl Terminal {
    pub fn new(id: u64, settings: Settings) -> Result<Self> {
        // Unbounded on purpose: Term emits events (MouseCursorDirty,
        // PtyWrite, ...) WHILE the PTY thread holds the terminal lock. A
        // bounded channel deadlocks under output floods: PTY thread blocks
        // sending (lock held) -> UI thread blocks on the lock in sync() ->
        // forwarding task blocks on the full iced channel because the UI
        // thread isn't draining messages. The drain-and-coalesce loop below
        // keeps this queue near-empty in practice.
        let (backend_event_tx, backend_event_rx) = mpsc::unbounded_channel();
        let theme = Theme::new(settings.theme);
        let font = TermFont::new(settings.font);

        let mut backend =
            backend::Backend::new(id, backend_event_tx, settings.backend)?;

        // Real cell metrics from birth. TerminalSize defaults to 1×1 px
        // cells, and any output synced before the widget's first resize
        // (a reattached tmux session replays instantly) would render the
        // whole grid mashed into an 80×50 PIXEL corner — normal-size
        // glyphs at collapsed positions. Seed an 80×24 grid with the
        // font's true advance/line-height instead.
        let measure = font.measure;
        log::info!(
            "terminal {id}: cell metrics {:.2}x{:.2}",
            measure.width,
            measure.height
        );
        backend.handle(backend::Command::Resize(
            Some(iced_core::Size::new(
                measure.width * 80.0,
                measure.height * 24.0,
            )),
            Some(measure),
        ));

        Ok(Self {
            id,
            widget_id: iced::widget::Id::unique(),
            font,
            theme,
            bindings: BindingsLayout::default(),
            hold_relay: false,
            paste_yield: None,
            cache: Cache::default(),
            backend,
            backend_event_rx: Arc::new(Mutex::new(backend_event_rx)),
        })
    }

    pub fn backend(&self) -> &backend::Backend {
        &self.backend
    }

    /// End the running child, keeping the grid readable
    /// (`backend::Backend::shutdown`). A terminal whose process was stopped
    /// still shows what that process printed.
    pub fn shutdown(&self) {
        self.backend.shutdown();
    }

    /// Run something else in this terminal, appending under `banner`
    /// instead of on a blank grid (`backend::Backend::respawn`). One
    /// terminal therefore spans every run of a process — its subscription
    /// and widget id survive, so neither the embedder's event routing nor
    /// keyboard focus has to be rebuilt per run.
    pub fn respawn(
        &mut self,
        settings: BackendSettings,
        banner: &[u8],
    ) -> Result<()> {
        let spawned = self.backend.respawn(&settings, banner);
        let _ = self.backend.sync();
        self.redraw();
        spawned
    }

    /// Empty the grid and its scrollback, leaving any running child alone
    /// (`backend::Backend::clear`). Safe at any time, unlike `feed`.
    pub fn clear(&mut self) {
        self.backend.clear();
        let _ = self.backend.sync();
        self.redraw();
    }

    /// Write the embedder's own bytes into the grid, between runs only
    /// (`backend::Backend::feed`).
    pub fn feed(&mut self, bytes: &[u8]) {
        self.backend.feed(bytes);
        let _ = self.backend.sync();
        self.redraw();
    }

    /// Recent output as text — see [`backend::Backend::recent_text`].
    pub fn recent_text(&self, max_lines: usize) -> String {
        self.backend.recent_text(max_lines)
    }

    pub fn try_recent_text(&self, max_lines: usize) -> Option<String> {
        self.backend.try_recent_text(max_lines)
    }

    pub fn widget_id(&self) -> &iced::widget::Id {
        &self.widget_id
    }

    pub fn subscription(&self) -> Subscription<Event> {
        let data = TerminalSubscriptionData {
            id: self.id,
            event_receiver: self.backend_event_rx.clone(),
        };

        Subscription::run_with(data, terminal_subscription_stream)
    }

    pub fn handle(&mut self, cmd: Command) -> Action {
        let mut action = Action::default();

        match cmd {
            Command::ChangeTheme(color_pallete) => {
                self.theme = Theme::new(ThemeSettings::new(color_pallete));
                self.redraw();
            },
            Command::ChangeFont(font_settings) => {
                self.font = TermFont::new(font_settings);
                self.sync_and_redraw();
            },
            Command::AddBindings(bindings) => {
                self.bindings.add_bindings(bindings);
            },
            Command::SetHoldRelay(on) => {
                self.hold_relay = on;
            },
            Command::SetPasteYield(ask) => {
                self.paste_yield = ask;
            },
            Command::ProxyToBackend(cmd) => {
                // Snapshotting the viewport and clearing the canvas cache on
                // every event is wasted work for commands that cannot change
                // what is displayed (mouse reports, hover) — classify first.
                // An OSC 4/10/11/12 colour QUERY is answered from the theme
                // (patch 29) and leaves as an ordinary PtyWrite — the
                // backend holds the PTY but not the colours.
                let cmd = match cmd {
                    backend::Command::ProcessAlacrittyEvent(
                        generation,
                        AlacrittyEvent::ColorRequest(index, format),
                    ) => match self.theme.color_at(index) {
                        Some(rgb) => backend::Command::ProcessAlacrittyEvent(
                            generation,
                            AlacrittyEvent::PtyWrite(format(rgb)),
                        ),
                        None => return action,
                    },
                    cmd => cmd,
                };
                let needs_sync = proxied_cmd_changes_content(&cmd);
                let link_redraw =
                    matches!(cmd, backend::Command::ProcessLink(..));
                action = self.backend.handle(cmd);
                // Don't clear the canvas cache for a snapshot that was
                // skipped on lock contention — the next Wakeup retries.
                let synced = needs_sync && self.backend.sync();
                if synced || link_redraw {
                    self.redraw();
                }
            },
        };

        action
    }

    fn sync_and_redraw(&mut self) {
        self.sync_font();
        let _ = self.backend.sync();
        self.redraw();
    }

    fn sync_font(&mut self) {
        self.font.sync();
        self.backend
            .handle(backend::Command::Resize(None, Some(self.font.measure)));
    }

    fn redraw(&mut self) {
        self.cache.clear();
    }
}

fn proxied_cmd_changes_content(cmd: &backend::Command) -> bool {
    match cmd {
        backend::Command::Write(_)
        | backend::Command::Scroll(_)
        | backend::Command::Resize(..)
        | backend::Command::SelectStart(..)
        | backend::Command::SelectUpdate(_)
        // Search scrolls to the match and moves the highlight.
        | backend::Command::SearchNext(..)
        | backend::Command::SearchClear => true,
        backend::Command::ProcessAlacrittyEvent(_, event) => {
            matches!(event, AlacrittyEvent::Wakeup | AlacrittyEvent::Exit)
        },
        // SelectRelease reads the finished selection; it changes nothing
        // on screen. ReportedSelectionGesture is pure notification.
        backend::Command::SelectRelease
        | backend::Command::ReportedSelectionGesture
        | backend::Command::HoldRepeat
        | backend::Command::HoldRelease
        | backend::Command::ProcessLink(..)
        | backend::Command::MouseReport(..) => false,
    }
}

#[derive(Clone)]
struct TerminalSubscriptionData {
    id: u64,
    event_receiver: Arc<Mutex<UnboundedReceiver<(u64, AlacrittyEvent)>>>,
}

impl Hash for TerminalSubscriptionData {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

fn terminal_subscription_stream(
    data: &TerminalSubscriptionData,
) -> BoxStream<'static, Event> {
    let id = data.id;
    let event_receiver = data.event_receiver.clone();
    iced::stream::channel(1000, async move |mut output| {
        loop {
            let mut event_receiver = event_receiver.lock().await;
            match event_receiver.recv().await {
                Some(event) => {
                    // A flooding PTY (`yes`) emits Wakeups far faster than
                    // the app can sync + redraw; forwarding each one starves
                    // the UI thread until the desktop's not-responding
                    // watchdog fires. Drain the burst: forward non-Wakeup
                    // events in order, collapse every Wakeup into a single
                    // trailing one — content syncs at the app's own pace.
                    let mut wakeup = false;
                    let mut mouse_dirty = false;
                    let mut blink_changed = false;
                    // The run stamp for the coalesced repaint events: the
                    // NEWEST drained one. Repaints are idempotent, so a
                    // burst spanning a respawn labels its single Wakeup
                    // with the run that will actually be repainted.
                    let mut latest_run = event.0;
                    let mut events = Vec::new();
                    let mut next = Some(event);
                    loop {
                        let (run, ev) = match next.take() {
                            Some(ev) => ev,
                            None => match event_receiver.try_recv() {
                                Ok(ev) => ev,
                                Err(_) => break,
                            },
                        };
                        latest_run = run;
                        if matches!(ev, AlacrittyEvent::Wakeup) {
                            wakeup = true;
                        } else if matches!(ev, AlacrittyEvent::MouseCursorDirty)
                        {
                            // Emitted per scroll during floods — collapse
                            // like Wakeup or it spams the message queue.
                            mouse_dirty = true;
                        } else if matches!(
                            ev,
                            AlacrittyEvent::CursorBlinkingChange
                        ) {
                            blink_changed = true;
                        } else {
                            events.push((run, ev));
                        }
                        if events.len() >= 512 {
                            break;
                        }
                    }
                    if mouse_dirty {
                        events.push((
                            latest_run,
                            AlacrittyEvent::MouseCursorDirty,
                        ));
                    }
                    if blink_changed {
                        events.push((
                            latest_run,
                            AlacrittyEvent::CursorBlinkingChange,
                        ));
                    }
                    if wakeup {
                        events.push((latest_run, AlacrittyEvent::Wakeup));
                    }

                    for (run, ev) in events {
                        let sent = output
                            .send(Event::BackendCall(
                                id,
                                backend::Command::ProcessAlacrittyEvent(
                                    run, ev,
                                ),
                            ))
                            .await;
                        if sent.is_err() {
                            // Subscription dropped mid-burst (terminal
                            // closed) — teardown, not an error.
                            return;
                        }
                    }
                },
                None => {
                    // The channel closes on child exit (after Exit was
                    // forwarded) or when the embedder DROPS a running
                    // terminal (stop button, closed pane) — the drop sends
                    // the PTY loop Msg::Shutdown, which never emits Exit.
                    // Both are legitimate teardowns; upstream looped forever
                    // here (hot spin), and panicking on the dropped case
                    // would take down the app for stopping a process. End
                    // the stream.
                    let _ = id;
                    return;
                },
            }
        }
    })
    .boxed()
}
