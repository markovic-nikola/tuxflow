<p align="center">
  <img src="data/icons/com.tuxflow.TuxFlow.svg" alt="TuxFlow" width="128">
</p>

<h1 align="center">TuxFlow</h1>

Run dev servers, AI coding agents, and terminals from one Linux desktop window, on this machine or on a server over SSH. Remote work lives in tmux on the host, so a dropped connection or a closed app just detaches it: open TuxFlow again and everything is still running, with its ports tunnelled to localhost.

Built in Rust on [iced](https://iced.rs) with its own terminal widget (an [alacritty](https://github.com/alacritty/alacritty)-backed fork of iced_term), so it needs no desktop toolkit installed: one binary, X11 or Wayland.

> **Note:** TuxFlow is pre-1.0 and used daily by its author. Config may still change between releases, and [bug reports](https://github.com/markovic-nikola/tuxflow/issues) are welcome.

![TuxFlow running dev servers and AI agents across local and remote projects](docs/shots/hero.webp)

## Features

- **Process management** — Start, stop, restart dev servers and background tasks from one place
- **AI agent support** — Run Claude Code, Codex, Gemini CLI, OpenCode, and other AI agents side-by-side, and resume an agent's earlier conversation from its menu (Resume Session, Session History)
- **Agent usage limits** — A ring in the header shows how close you are to the tightest Claude Code or Codex subscription limit, and its card lists every account's 5-hour and weekly windows. It reads what the CLIs already leave on disk; nothing asks a provider
- **Agent idle notifications** — Get notified when an agent finishes its turn (terminal BEL + optional silence fallback), with per-agent sound overrides
- **Message composer** — Write to an agent in a local box under the terminal (Enter sends, Shift+Enter adds a line) instead of typing into the PTY — no per-keystroke round trip when the agent runs on a remote host. Pasted images attach as chips and are delivered to the agent on send
- **Voice input for remote agents** — Optional microphone bridge so an agent running on a server records through this machine's mic over the same SSH connection (Settings → Tools → Agents). Off by default: turning it on puts a stand-in `arecord` in the host's `~/.local/bin`, which is what the agent ends up recording from
- **Multi-project workspace** — Open multiple projects in one window with expandable sidebar sections, optional recently-used-first sorting, and a filter that narrows both projects and processes
- **Remote projects (SSH)** — Open a project that lives on another machine: processes run on the host inside persistent tmux sessions, so dropped connections and app restarts just detach and reattach — dev servers keep running. Detected ports auto-tunnel to localhost, clipboard and image paste bridge both ways, files dropped on a terminal or pasted from a file manager upload to the host, and git, stack detection, and project icons all work over the same shared connection. On an x86_64 host the project's own settings (name, icon, commands, process order) and its tasks are kept on the host itself, so the desktop and the phone always see the same project
- **Agents on your phone** — Remote projects get a small terminal picker on the host, `tuxflow-agents`: ssh in from any phone client to see your agents, attach with one keypress, start or resume a stopped one, and hear any agent's bell. The desktop picks up what you started there. An Android app, attached to every release, speaks to the same picker and adds alerts, quick replies, image upload and the project's tasks
- **Schedule** — Keep dated tasks per project (a release on Monday, a certificate to renew next week) and see every project's on one agenda, grouped by day. A task can carry a few lines of notes. Each sidebar card shows its project's next due task, and a task with a time raises a desktop reminder. Hand a task to one of the project's agents from its card and the agent gets it as a prompt, ready to tick it off when done. Agents can also read and add their project's tasks over MCP. A local project's tasks sync between machines with the rest of the config; a remote project's are kept on its host, where the Android app reads and changes them too
- **SSH connections** — Connect to remote hosts from `~/.ssh/config`, managed like any other process
- **Embedded terminals** — Alacritty-grade terminals with true color, mouse support, scrollback search and clickable URLs
- **Auto-restart** — Crashed processes restart automatically with exponential backoff
- **File watching** — Restart processes when source files change (glob patterns)
- **Git integration** — Status, diff, commit, push, and pull from a built-in dialog; status bar shows the branch with one-click sync (fetch + pull + push) and live working-tree `+/−` line counts
- **Stack detection** — Auto-detects your tech stack (Node.js, Rust, Go, Python, PHP/Laravel, Docker) and suggests commands
- **Editor & terminal handoff** — Open a project in your editor (sidebar right-click), or in a terminal or file manager (Edit Project); remote projects open over SSH (`code --remote`) for code-family editors
- **Port/URL detection** — Detects ports and URLs in terminal output, Ctrl+click to open in browser, optional per-process auto-open on start
- **MCP server** — Exposes tools over Unix socket so AI agents can observe and control processes
- **Command palette** — Ctrl+Shift+P fuzzy search for quick actions
- **Terminal search** — Ctrl+Shift+F to search terminal output
- **Drag-and-drop** — Reorder processes in the sidebar
- **Keyboard-driven** — Fully configurable keyboard shortcuts
- **Desktop notifications** — Per-project title/icon, focus-aware suppression, bundled notification sounds with picker and preview
- **Session restore** — Window position, open projects, and process order persist across sessions
- **In-app updates** — The status bar surfaces new releases with their notes and installs them without leaving the app, then prompts to restart. It also notices when the system's software manager upgraded TuxFlow underneath a running window
- **TOML config** — Simple, human-readable project configuration
- **Theming** — Dark/light/system theme, accent colors (local and remote projects get their own sidebar accent) and terminal color schemes

## Requirements

- Linux (Ubuntu 24.04+, Fedora 39+, Arch, openSUSE Tumbleweed), X11 or Wayland
- No toolkit runtime: the binary links libc alone and uses the desktop's own X11/Wayland and OpenGL libraries
- Optional: `tmux` on remote hosts (persistent remote sessions), `paplay` for notification sounds

## Installation

### Debian/Ubuntu (apt repository — recommended)

Puts TuxFlow in your normal `apt upgrade`, so updates arrive with the rest of
the system:

```bash
curl -fsSL https://markovic-nikola.github.io/tuxflow/KEY.gpg \
  | sudo gpg --dearmor -o /usr/share/keyrings/tuxflow.gpg
echo "deb [arch=amd64 signed-by=/usr/share/keyrings/tuxflow.gpg] https://markovic-nikola.github.io/tuxflow stable main" \
  | sudo tee /etc/apt/sources.list.d/tuxflow.list
sudo apt update && sudo apt install tuxflow
```

### Debian/Ubuntu (single .deb)

Download the latest `.deb` from [GitHub Releases](https://github.com/markovic-nikola/tuxflow/releases):

```bash
sudo apt install ./tuxflow_*_amd64.deb  # resolves dependencies; dpkg -i does not
```

### Arch Linux

Until `tuxflow-bin` is on the AUR, build the same package from its PKGBUILD
(needs `base-devel`):

```bash
mkdir tuxflow-bin && cd tuxflow-bin
curl -fsSLO https://raw.githubusercontent.com/markovic-nikola/tuxflow/main/packaging/aur/PKGBUILD
makepkg -si
```

Run the same steps again to update after a release.

### Binary tarball

Download the latest `.tar.gz` from [GitHub Releases](https://github.com/markovic-nikola/tuxflow/releases):

```bash
tar xzf tuxflow-*-x86_64-linux.tar.gz
cd tuxflow-*-x86_64-linux
./install.sh              # installs to /usr/local (requires sudo)
./install.sh --user       # installs to ~/.local (no sudo)
./install.sh --uninstall  # remove installed files
```

### Build from source

```bash
# A Rust toolchain and a C compiler are all it takes (no toolkit dev packages):
#   Ubuntu/Debian: sudo apt install build-essential
#   Fedora:        sudo dnf install gcc
#   Arch:          sudo pacman -S base-devel

# Clone and build
git clone https://github.com/markovic-nikola/tuxflow.git
cd tuxflow
cargo build --release -p tuxflow

# Run
./target/release/tuxflow
```

Remote projects need the static `tuxflow-host` helper to keep their data on the host. Build it once with `rustup target add x86_64-unknown-linux-musl && make host`; it is staged beside the app in `target/release`, where TuxFlow finds it. Without it, remote projects keep their settings and tasks on the desktop.

## Quick Start

```bash
tuxflow                   # opens in current directory
tuxflow /path/to/project  # or specify a project path
```

TuxFlow auto-detects your tech stack and suggests commands. Add processes, agents, and terminals through the GUI with `Ctrl+P`.

## Configuration

Processes added through the GUI are saved to `~/.config/tuxflow/projects.toml`. Global settings are managed through the Settings window (`Ctrl+,`) and stored at `~/.config/tuxflow/settings.toml`. Scheduled tasks live beside them in `~/.config/tuxflow/schedule.toml`.

A remote project on an x86_64 host keeps its settings and tasks on that host instead: TuxFlow installs a small helper, `tuxflow-host`, into the host's `~/.local/bin` and keeps the data in `~/.local/share/tuxflow/host.toml` there. The first connection moves this machine's copy over, and from then on every desktop and the phone read and change the one on the host. Your own sidebar (which projects are open and expanded) stays in `projects.toml`. Before a change, at most once a day, the host copies the file into `backups/` beside it and keeps the last seven; to put one back, run `~/.local/bin/tuxflow-host restore <file>` on the host (not `cp`, which open apps would ignore). Hosts of another architecture keep their data on the desktop as before.

Optionally, you can create a `tuxflow.toml` in your project root for version-controlled config:

```toml
[project]
name = "my-app"

[[process]]
name = "dev"
command = "npm run dev"
start_with_project = true
auto_restart = true
```

### Agent notifications

The "waiting for input" notification is triggered by the agent's **terminal bell**, so the agent has to be configured to ring one. For Claude Code:

1. Set its notification channel to **Terminal Bell** — run `/config` inside Claude Code and change *Notifications*, or add to `settings.json`:

   ```json
   { "preferredNotifChannel": "terminal_bell" }
   ```

   The default `auto` only recognises iTerm2, kitty, ghostty and Apple Terminal and stays silent everywhere else. If you run agents with different `CLAUDE_CONFIG_DIR`s, each config needs the setting.

2. Claude Code rings once, a minute after a turn ends (and only if you haven't typed since). To notify sooner, set the threshold in `.claude.json` (in `~` or in your `CLAUDE_CONFIG_DIR`), in milliseconds:

   ```json
   { "messageIdleNotifThresholdMs": 5000 }
   ```

Agents that never ring can use **Silence-based Fallback** in Settings → Notifications instead, which notifies after N seconds of no output. **Suppress When Focused** skips notifications for the terminal you are currently looking at.

### Agents on your phone

For every remote project, TuxFlow installs `tuxflow-agents` into the host's `~/.local/bin`. Run it over ssh from any phone client (Termius, JuiceSSH, Termux, Blink…) to steer your agents without the desktop:

```bash
ssh your-host -t '~/.local/bin/tuxflow-agents'
```

- **One keypress** attaches to an agent's session; detach (`Ctrl+b d`) to come back to the list
- **`n`** starts a stopped agent, in the same session the desktop's ▶ would use — the desktop shows it running within a few seconds. For agents that can resume (Claude Code, Codex, OpenCode) it asks first whether to start fresh or continue the last conversation; Claude Code and Codex can also pick an earlier one
- **Bells from every agent** reach the phone, not only the one you're attached to, so you hear when any of them finishes (set up the bell as in [Agent notifications](#agent-notifications))
- **Only agents** are listed — dev servers and terminals stay on the desktop

The list is built from what the desktop knows, so open each project in TuxFlow once before using it from the phone.

To land in the picker on every login from the phone, give the phone its own SSH key and put a forced command in front of it in the host's `~/.ssh/authorized_keys`. Commands the client runs itself (`scp`, `mosh-server`) still pass through, and quitting the picker drops to a shell:

```
command="if [ -n \"$SSH_ORIGINAL_COMMAND\" ]; then exec /bin/bash -lc \"$SSH_ORIGINAL_COMMAND\"; fi; ~/.local/bin/tuxflow-agents; exec /bin/bash -l" ssh-ed25519 AAAA... phone
```

### The Android app

`android/` holds a phone app built on the same picker, for one host at a time. It lists that host's agents in the desktop sidebar's order, running projects first, with each project's icon, and shows which are working and which rang:

- **Terminal** — Opens an agent's tmux session in a full terminal, with the phone's own keyboard (voice typing included) and a row of extra keys: `/`, Esc, Ctrl, a microphone (talk, and what you said is typed for you to check and send), Alt, Enter and a cursor pad (hold, drag toward an arrow, lift). The row is configurable in Settings
- **Status pill** — On Android 16 and later, a Live Update says how many agents are working or waiting for you while the app is not on screen (needs Alerts on). Xiaomi shows it in its HyperIsland
- **Alerts** — While the app is in your recent apps but not on screen, an agent whose bell goes unanswered raises a notification showing the end of its screen. Reply from the notification, or tap one of the two choices when the agent is asking a numbered question
- **Images** — Attach a photo from the key row, the keyboard or Android's Share menu. It is shrunk and stripped of its location data, uploaded to the host and its path handed to the agent, as a file dropped on the desktop would be
- **Tasks** — The host's tasks on one agenda, grouped by day, with the next one under each project and a calendar badge in the header for overdue and today. Add a task, tick it off, delete it, hand it to a running agent of its project, or start a stopped one on it; either opens that agent's terminal
- **Login** — The app makes its own key in the Android Keystore, where it never leaves the phone, and trusts the host key on first connection. It shows the `authorized_keys` line to add on the host, which limits the key to the picker: no shell, no forwarding

```
command="~/.local/bin/tuxflow-agents --serve",no-port-forwarding,no-agent-forwarding,no-X11-forwarding ecdsa-sha2-nistp256 AAAA... tuxflow-phone
```

Every [release](https://github.com/markovic-nikola/tuxflow/releases/latest) carries the app as `tuxflow-<version>-android.apk` (Android 8 or newer); its version is the last release that changed the app, so it can be older than the desktop's. Download it on the phone and open it to install; Android asks once to allow installs from your browser or file manager. After that the app updates itself: when a release brings a newer APK, a banner on the agent list offers it (or tap the version line at the bottom of Settings to check now), and Update downloads it, checks it against the release's checksum and hands it to Android's installer. The update keeps the app's login key and settings. To build it yourself instead, with JDK 21 and the Android SDK installed:

```bash
cd android
./gradlew installDebug
```

A debug build installs beside the release app as "TuxFlow dev", with a key of its own.

The picker is installed on the host by the desktop app, so a new phone feature that needs one reaches a host with the TuxFlow release that ships it. The app checks what the host's picker offers and only shows what it supports.

## Keyboard Shortcuts

| Key | Action |
|-----|--------|
| `Ctrl+Shift+P` | Command palette |
| `Ctrl+N` | Add project or process |
| `Ctrl+T` | New terminal |
| `Ctrl+,` | Settings |
| `Ctrl+Shift+D` | Schedule |
| `Ctrl+F` | Filter projects & processes |
| `Ctrl+Shift+F` | Terminal search |
| `Ctrl+Up/Down` | Previous/Next process |
| `Ctrl+Shift+Up/Down` | Previous/Next project |
| `Ctrl+1`…`9` | Jump to Nth process |
| `Alt+1`…`9` | Jump to Nth project |
| `Ctrl+G` | Quick jump |
| `Ctrl+Shift+W` | Close agent/terminal |
| `Ctrl+Left/Right` | Focus sidebar/terminal |
| `Ctrl+\` | Toggle sidebar |
| `Ctrl+Alt+S` | Start/Stop process |
| `Ctrl+Alt+R` | Restart process |
| `Ctrl+Alt+C` | Clear output |
| `Ctrl+=/-` | Increase/Decrease font size |
| `Ctrl+Shift+C/V` | Copy/Paste |
| `Ctrl+Enter` | Commit (in the git dialog) |

Configurable via Settings > Hotkeys, except `Ctrl+1-9` and `Alt+1-9`, which are fixed.

## MCP Server

TuxFlow exposes an MCP server per open project over a Unix socket at `$XDG_RUNTIME_DIR/tuxflow-<project>.sock`, so an AI coding agent can see what is already running before it starts its own copy. Agents can:

- List the project's processes with status and the URL each one serves (`list_processes`)
- Read a process's recent terminal output (`get_process_logs`)
- Start, stop, and restart the project's defined processes
- Read the project's scheduled tasks, add one when you ask to be reminded of something, and tick one off (`list_tasks`, `add_task`, `complete_task`)
- Put text on your clipboard and hand you a file (`copy_to_clipboard`, `send_file`). Both act on the machine you sit at, even when the agent runs on a server: a remote file is copied into `~/Downloads` without overwriting anything there

Every process TuxFlow spawns carries `TUXFLOW_MCP_SOCKET` in its environment, so an agent started from a TuxFlow terminal resolves its own project with no arguments. To connect from Claude Code, add to your MCP config:

```json
{
  "mcpServers": {
    "tuxflow": {
      "command": "tuxflow-mcp"
    }
  }
}
```

Outside a TuxFlow terminal, `tuxflow-mcp` auto-discovers the socket when run from within the project directory, or takes the project name (as shown in TuxFlow) as its argument.

**Remote projects** get the same thing on the host: TuxFlow installs a `tuxflow-mcp` shim into the host's `~/.local/bin` and reverse-forwards the project's socket to `~/.cache/tuxflow/mcp/<project>.sock` there, so an agent running on the host uses the identical config. The forward lives only while TuxFlow runs; nothing on the host serves anything on its own.

## License

[MIT](LICENSE-MIT)
