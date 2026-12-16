# TuxFlow — test drive guide

The iced shell, now the app. Its `~/.config/tuxflow/{projects,settings}.toml`
are the files the GTK-era releases wrote, so an upgrade keeps the workspace,
custom commands and keybindings.

## Run it

```bash
cd ~/Projects/tuxflow
git pull
make run                                   # release build + run (debug misrepresents latency)
./target/release/tuxflow ssh://host/dir   # add a project from the CLI
```

`make dev` is the live-reload equivalent for hacking on the app.

The .deb ships it as `/usr/bin/tuxflow`, the **TuxFlow** entry in the app
grid.

## Shortcuts

Your settings.toml strings apply; defaults shown.

| Chord | Action |
|---|---|
| Ctrl+Shift+F | search scrollback (Enter next, Shift+Enter previous, Esc close) |
| Ctrl+Shift+P | command palette — GTK's tiers: New agent/command/terminal/project rows, Stop/Restart all, Switch to (processes), GO TO (projects) |
| Ctrl+N | palette prefilled with "New " (the add rows) |
| Ctrl+G | palette prefilled with "Switch " (the process rows) |
| Ctrl+F | filter the sidebar (projects & processes; Esc unfocuses, Esc again closes) |
| Ctrl+\ | hide / show the sidebar |
| Ctrl+Shift+D | open / close the schedule |
| Ctrl+Left | show the sidebar (GTK's Focus Sidebar) |
| Ctrl+Right, Ctrl+Return | focus the selected terminal (closes the palette if open; in the composer, leaves the draft and moves focus) |
| Ctrl+Up / Ctrl+Down | previous / next process |
| Ctrl+Shift+Up / Ctrl+Shift+Down | previous / next project |
| Ctrl+T | new terminal in the active project |
| Ctrl+Shift+W | close the selected terminal / stop the process |
| Ctrl+Alt+S / Ctrl+Alt+R / Ctrl+Alt+C | start-or-stop / restart / clear the selected process |
| Ctrl+= / Ctrl+- | font size (applies to every terminal) |
| Alt+Shift+Up / Alt+Shift+Down | move the selected process up / down (persists order) |
| Ctrl+Shift+C / Ctrl+Shift+V | copy / paste (remote: tmux buffer bridge / image upload) — rebindable like the rest; the widget's own copy/paste move with the chord |
| Ctrl+V | remote agent terminals: paste text / bridge an image (GTK parity — a raw ^V would read the host's clipboard); elsewhere literal ^V |
| Alt+Enter | ESC+CR to the terminal — newline in Claude Code |

## What to exercise (the parity walkthrough)

Everything on this list is implemented and was verified headlessly against
an sshd sandbox — the point of your pass is *feel*: latency, focus, muscle
memory, rendering under your real workload.

- **Remote projects**: probe on open, tmux reattach of live sessions,
  start/stop/restart, detach on quit (sessions survive), pulled-cable
  reconnect ("connection lost", endless retry, no crash).
- **Ports**: auto-tunnel every detected port (remap on collision),
  Ctrl+click a printed URL opens through the rewritten forward, open-in-
  browser button in the status bar (icon-only, URL on hover; per-row it
  lives in the right-click menu), one-shot auto-open if enabled. No port
  chip on the sidebar row — the status-bar button is the one badge. Agent and SSH terminals never badge —
  their output is prose, and a URL the model mentions is not an address
  the process serves.
- **Clipboard**: drag-select publishes to PRIMARY, middle-click pastes,
  Ctrl+Shift+C fetches the newest tmux buffer (incl. agent OSC 52),
  image paste uploads and types the remote path.
- **Composer** under agent terminals: type locally, Enter/send delivers.
- **Voice input on remote agents** (Settings → Tools → Remote
  Microphone): with it on, opening a remote project brings up a reverse
  forward — `ps` shows `ssh -N … -R …/.cache/tuxflow/mic.sock` under the
  app and `$XDG_RUNTIME_DIR/tuxflow/mic.sock` exists locally. Hold-to-talk
  in Claude Code on that host then records through THIS machine's mic.
  Off tears every forward down at once; on brings them back for projects
  already open and reports a host that refuses in a notification. Quit
  tears them down too (remote sessions outlive the app; the mic must not),
  and a forward lost to an outage comes back with the next run of any
  process on that host. An agent that already gave up ("voice input …
  paused" from before the bridge was up) needs its voice re-enabled or a
  restart — the host-side shim never changed, only what answers behind it.
- **Hold-to-talk itself, over ssh**: hold Space in a remote agent for a
  few seconds. "keep holding…" then "listening…" should appear in the
  footer and stay for the whole hold, and one hold must yield ONE
  transcript. Under the hood the held key is no longer forwarded as
  repeated spaces (over ssh + tmux they arrive unevenly enough that
  Claude Code's 200 ms release timer ended recordings mid-hold — the
  "double recordings" symptom); a relay on the host generates them inside
  the tmux session. `RUST_LOG=info` shows `hold relay started: …` on the
  first repeat and `tuxflow hold relay: N spaces` on release; tapping
  Space still types a space, and hosts without tmux fall back to plain
  forwarding.
- **Lifecycle**: crash → auto-restart backoff (1s→32s, gives up at 5,
  60 s of stability resets), notifications per your settings flags.
- **Notifications** (GTK's full set): crash / auto-restart / connection
  lost (once per outage) / finished, and an agent's "waiting for input" on
  its terminal bell (Claude Code rings one when its turn ends; through
  tmux on a remote host too) — each carrying the project icon, the sound,
  and the per-agent sound where one is picked. Silence-based Fallback
  fires once per quiet spell of N seconds and re-arms on output. Suppress
  When Focused drops what you are looking at: the window has focus AND the
  process is the selected one of the active project with no full-pane
  view over it — switch to another row and the same bell notifies. Watch
  the gates with `RUST_LOG=tuxflow=debug` (`bell from X`, `agent
  idle: X — notifying / suppressed, focused`). Headless: a fake
  `org.freedesktop.Notifications` on `dbus-run-session` records every
  Notify; mind that local commands run through your LOGIN shell, so a
  fixture `codex` on PATH loses to the real one nvm prepends — use
  absolute paths. What the AGENT does (measured, Claude Code 2.1.25x):
  the bell is Claude Code's `idle_prompt` notification, which fires ONCE,
  `messageIdleNotifThresholdMs` (default 60 000) after a turn ends and
  only if you have not typed since — so expect it a minute late, not at
  turn end. It fires only when `preferredNotifChannel` is
  `terminal_bell` (settings.json or `.claude.json`; `/config` →
  Notifications); the default `auto` recognises only Apple Terminal,
  iTerm2, kitty and ghostty and is SILENT on everything else — a
  `CLAUDE_CONFIG_DIR` whose config lacks the key never rings. The 0x07 at
  the end of every OSC title update is a terminator, not a bell — count
  bare bells only when probing a PTY. Sound-but-no-banner on the REAL
  desktop: run `dbus-monitor --session "interface=org.freedesktop.Notifications"`
  and watch for a `NotificationClosed` (reason 2) within milliseconds of
  each `Notify` — that is Cinnamon/GNOME destroying the source because the
  sender's bus name vanished. The app sends over one lifelong connection
  for exactly this reason; a shell probe (`notify-send`) never shows the
  bug because it has no window. Nothing here is desktop-specific: plain
  `org.freedesktop.Notifications.Notify` plus the `desktop-entry` hint.
- **Output survives the run** (GTK's one-VTE-per-process): a command that
  finishes, crashes or is stopped leaves everything it printed on screen —
  the status is the sidebar dot and the exit banner. A bad exit gets the same
  `[tuxflow] …` line GTK feeds (exit 127 names the host and the command),
  and starting it again appends under a dim rule rather than on a blank
  pane, so a crash loop reads as a stack of runs. Worth pushing on: a TUI
  that dies without cleaning up (the respawn leaves the alt screen for
  you), and scrollback/search/copy on a process that is no longer running.
- **Workspace**: recently-used project order, add/edit/delete process
  (working directory field included), add project, SSH section rows,
  git chip in the status bar (branch ↑ahead ↓behind ±changed, 20 s
  refresh, over ssh for remote projects).
- **Drag-and-drop reorder**, GTK's rules exactly: drag a process row onto
  another row of the SAME project and category section (a command never
  lands among agents), a project header onto ANOTHER project's header —
  above or below by which half of the target you release on. The lifted
  row fades in its seat while a ghost of it follows the pointer; the
  target opens a 4 px gap with a 2 px accent rule marking the slot, and
  nothing is drawn over a drop that would be refused. A press that moves
  less than 8 px is still a click. Holding a drag near the list's top or
  bottom edge scrolls it (the wheel works mid-drag too). The order
  persists to projects.toml (`process_order` / `directories`) like GTK's,
  and Alt+Shift+Up/Down still works. With recent-first on, a project drop
  changes the SAVED order but the visible order stays recency-driven —
  GTK does the same — so it shows once the setting is off.
- **Header cluster** at the top of the sidebar: sidebar toggle, sidebar
  filter, settings, add project — same Adwaita symbolic icons as GTK,
  tooltips with your chords, toggled buttons keep their wash. Hiding the
  sidebar collapses it to a slim icon rail (everything stays clickable);
  filtering from the rail reopens the sidebar.
- **Sidebar lifecycle controls** (GTK's hover buttons, design round F —
  bare glyphs that slide in): hover a process row for play
  (stopped/crashed), restart + stop (running), or cancel
  (restarting/reconnecting); hover a project header for start-all-marked
  / restart-all-running / stop-all — the ⌃N hint and the counter pill
  step aside while the glyphs are in. A row with a detected URL opens it
  through the tunnel map via its right-click menu's Open in Browser —
  any row, not just the selected one.
- **Bare terminal pane**: no strip above the terminal. The window title
  bar names what you are looking at — `TuxFlow - {project}: {process}`,
  where the process half is its OSC title while a program sets one (an
  agent's current task) and its configured name otherwise.
- **Right-click menus** (the GTK popovers): a project header offers
  Start / Stop / Restart All, New Terminal (the card's old "+ terminal"
  pill lives here now), New Command / New Agent (the pane toolbar's old
  pills), Open in Editor, Copy Path, and Remove
  Project behind the confirmation card; a process row offers
  Start / Stop, Restart, Resume Session (agents), Open in Browser (when
  a URL is live), Edit / Copy Command, and Delete Command (also
  confirmed). The header's ✕ is gone — project removal lives here now,
  like GTK. Esc or a click elsewhere closes. Edit Command is the add
  form pre-filled, name included: a rename keeps the row's slot and its
  badge, restarts the process if it was live (GTK's contract — a remote
  session is named after the process), and the old name goes to
  deleted_processes so detection can't bring it back beside the renamed
  copy; a flag-only edit leaves a running process alone.
- **Settings** (gear in the header bar, or Ctrl+,): full GTK-parity
  port — all seven pages, every change saves to the shared settings.toml
  immediately. Live-applies here: terminal theme + font family / size /
  weight / line height (running terminals restyle in place), sidebar
  accents, keybindings (click a chip, press the combo — conflicts
  refused), notification flags + sounds, composer toggle, single-expand,
  recent-first, keybind hints (Ctrl+1-9 / Alt+1-9 switchers now work
  here too). Rows whose consumer only exists in the GTK shell say so in
  their subtitle. Window geometry (size/position/maximized) persists —
  debounced, so even a cargo-watch kill keeps the last position.
- **The bottom bar** (ported to GTK's layout): on the left, the remote
  glyph for ssh projects (hover for `host:dir`), this project's
  `running/total`, and `Total r/t` across every open project — hover that
  one to see which processes are alive where. On the right, two git chips
  and the action buttons.
  - The **sync chip** shows `⎇ branch` with `↓N` amber (to pull) and
    `↑N` green (to push). One click fetches, fast-forward pulls, then
    pushes; the counters hide while it runs. A diverged history can't
    fast-forward, so it fails on purpose — you should get a card with
    git's own explanation, not a silent no-op.
  - The **changes chip** is text only and appears only while the tree is
    dirty: `+N −M` against HEAD (hover for the exact numbers and the
    untracked count, which line counts can't include), or `N files` when
    the only changes count no lines — a new untracked file, a binary
    edit. A clean tree shows no chip. Click it for the **Git Changes**
    view.
  - **Focus** hides the sidebar (same as Ctrl+\). **Clear** empties the
    selected terminal — scrollback included — WITHOUT touching the
    process, so try it on something mid-output and confirm the program
    keeps printing. **Stop** only appears while the selection is running;
    **Restart** is always there.
- **Git Changes** (the changes chip): file list with `M`/`A`/`D`/`R`/`U`
  badges, syntax-highlighted diff per file, a commit box (Commit stages
  everything, like GTK), and Push / Pull. It refreshes itself every 2 s
  and re-fetches every ~30 s, so edits in your editor show up without a
  click. Esc closes it — twice if the commit box has focus, since the
  first Esc unfocuses the field. Worth poking at: an untracked file
  (diffed against /dev/null, so it reads as all additions), a big diff
  (capped at 5000 lines / 256 KB), and switching project while it's open
  (it should close rather than show the wrong repo).

- **Modal layers really are modal** (review batch 2026-09-01): click into
  a running agent so the terminal has focus, then right-click a sidebar
  row. Esc must close the MENU — not reach the agent as an interrupt —
  and typing while a "Delete …?" card is up must go nowhere (before, it
  went to the shell under the card, Enter included). Reorder chords
  (Alt+Shift+arrows) are dead while a menu/card is open. Dismissing any
  of them hands focus back to the terminal.
- **Restart under fire**: restart a process that is mid-crash or crashes
  instantly (a bad command). The fresh run must come up Running with no
  crash banner bleeding into it — exits are stamped per run now, so a
  dead run's exit can't be pinned on its replacement.
- **Duplicate names**: add a command named like an existing one. The form
  stays up with the reason on it (it used to vanish with everything
  typed).
- **Cleared icon cache**: `rm -rf ~/.cache/tuxflow/icons`, relaunch — a
  remote project's avatar re-fetches instead of staying an initials
  square forever.
- **Recent-first order** (Settings → Sidebar): with it on, the sidebar
  is two tiers, live — starting a project moves it to the BOTTOM of the
  running tier at the top (already-running cards don't shuffle),
  stopping it slots it in at the top of the stopped tier, and projects
  you've never started stay at the bottom in manual order. Toggling the
  setting off goes back to the manual order immediately. Before, the
  order was computed once at launch and never moved again.
- **Fast prose typing**: type a few capitalized sentences into an agent
  ("I am. Fix This. Then That.") at full speed — every space must land.
  Space is a named key and used to be swallowed whenever Shift was
  still held from the capital before it (vendor patch 20). Shift+Space,
  Ctrl+Space (NUL — check with `showkey -a` or emacs) and Alt+Space
  (ESC-prefixed) all do the xterm thing now.

## Not there yet (deliberate, GTK still covers these)

- Local-only trio: file watcher restarts, MCP socket, update chip — the
  update chip is why the bottom bar still has no "Update available".
- Menu stragglers: Edit Project (dialog not ported), Redraw Terminal (a
  VTE workaround with nothing to port).

## Reporting

Anything that feels off — a paste that didn't land, a badge on the wrong
port, a stutter — note the project, the process, and what the terminal
showed. `RUST_LOG=info ./target/release/tuxflow 2>tuxflow.log`
captures the app's own account.

## MCP server (agents see what is running)

Settings → Integrations → Enable MCP Server (on by default). Each open
project gets a socket at `$XDG_RUNTIME_DIR/tuxflow-<project>.sock`, and
every process started from TuxFlow carries `TUXFLOW_MCP_SOCKET`.

1. Start a dev server in a project, wait for its port badge.
2. In an agent terminal of the SAME project (local or remote), ask the
   agent to list TuxFlow's processes — it needs `tuxflow-mcp` in its MCP
   config (Settings → Integrations has the snippets). The list should
   show the dev server `Running` with its `url`.
3. Ask the agent to start the dev server anyway: it should refuse or use
   the running one (the tool descriptions say so). Ask it to restart the
   server: the sidebar row restarts and the pane shows the "restarted"
   rule.
4. Remote project: on the host, `~/.local/bin/tuxflow-mcp` exists and
   `~/.cache/tuxflow/mcp/<project>.sock` is live while TuxFlow runs;
   quitting TuxFlow leaves the tmux sessions alone but the shim reports
   "No TuxFlow MCP socket".
5. Toggle the setting off: the sockets disappear at once; on: they come
   back (remote forwards too), no restart needed.

## Schedule (dated tasks per project)

The calendar button before Add Project, or Ctrl+Shift+D. Tasks live in
`~/.config/tuxflow/schedule.toml`. `TUXFLOW_UI=schedule` opens the agenda
at launch, `TUXFLOW_UI=task` with the New task card up.

1. New task: the card opens on the project you are in (or the filtered
   one) with the cursor in the title. Type a date as `18.12`, `18 dec`,
   `fri`, `tomorrow`, `+3d` or `2026-12-18`; the line beside the quick
   buttons says back the day it understood. Add with nothing typed: the
   card stays and says what is missing. Notes are optional and take
   several lines: Enter is a new line there, Ctrl+Enter saves. Their
   first line shows dim under the title on the agenda; emptying the
   field removes them.
2. The task appears under its day group (Overdue, Today, Tomorrow, This
   week, Next week, Later). Tick its circle: struck through for the rest
   of the day, gone from the list tomorrow, untick to bring it back.
   Click the row to edit or delete it.
3. Filter pills narrow the agenda to one project: each is the project's
   avatar and its open count, named on hover and while selected, and ten
   of them fit where four names did. A task whose project
   is not open on this machine is still listed, named by its directory.
4. Sidebar: a card gains a line under its name once its next task is
   overdue (red), due today (yellow, as the calendar dot) or within a week
   (dim). On the open project, clicking it opens the schedule on that
   project; on any other card it does what a click on the name does.
   Drag that card:
   the ghost's two lines sit exactly over the card's. The status bar
   repeats the line for the open project while it is overdue or due today.
   The calendar button's dot is yellow while something is due today and
   red only once something is overdue.
5. Reminder: add a task for today with a time two minutes ahead. Within
   30 s of that time a desktop notification names the project and the
   task, focused window or not. Settings → Notifications → Task Due turns
   it off. A task without a time never notifies.
6. Sync: with the app running, add a `[tasks.x]` table to schedule.toml
   by hand (project, title, date). It shows up within 30 s, and saving a
   change in the app afterwards keeps it.
7. Agents: ask an agent in a project's terminal to remind you of
   something tomorrow at ten. A corner toast says a task was scheduled
   and it is on the agenda under that project. Ask what is scheduled for
   the project: it lists that project's tasks only. Ask for a date last
   year: it is told today's date instead.

## Color scheme, auto-hide, bold weight, letter spacing, default terminal

1. Settings → Appearance → Color Scheme: Light repaints the whole shell at
   once (sidebar, cards, status bar, settings) while the terminal keeps its
   own scheme; System follows the desktop — flip the desktop's dark mode
   and the shell should follow without a restart.
2. Settings → Sidebar → Auto-Hide Sidebar on: click into a terminal and
   the sidebar collapses to the rail; Ctrl+\ or the rail's toggle brings
   it back. Clicks while the palette or search bar is open do not hide it.
3. Bold Font Weight and Letter Spacing apply to every open terminal as
   you step them (run `ls --color` or print a bold line to see the weight).
4. Edit Project → Open Terminal Here opens Settings → Tools → Default
   Terminal in the project directory; for a remote project the terminal
   opens an ssh shell on the host in that directory.

