//! Claude Code's own account of an agent's turn — finished, or waiting on
//! a permission — instead of the terminal bell, which says neither which
//! nor why (and rings only when the user has set Claude's notification
//! channel to `terminal_bell`).
//!
//! Nothing for the user to set up: TuxFlow ships a Claude Code PLUGIN that
//! carries the hooks and points its agents at it through the environment
//! (`CLAUDE_CODE_PLUGIN_DIRS`, Claude Code 2.1.280+). No settings file is
//! edited, no command line rewritten, and a Claude started anywhere else
//! never loads it. Older Claude versions ignore the variable and keep the
//! bell. The plugin lives at [`PLUGIN_DIR`] under `$HOME` on this machine
//! and on every host (written by the MCP provisioning there).
//!
//! A hook runs [`SCRIPT`], which sends ONE line — a JSON-RPC notification,
//! [`EVENT_METHOD`] — down the project's MCP socket (`TUXFLOW_MCP_SOCKET`,
//! already in every agent's environment, forwarded to the host for remote
//! projects) and hangs up. The server recognises it before the MCP
//! handshake ([`parse_event_line`]), so it needs no socket of its own.
//! `TUXFLOW_PROCESS` names the agent, since one project socket serves all
//! of its processes.

use std::path::PathBuf;

use crate::remote::{sh_quote, ssh_stream_stdin};
use tuxflow_model::agent_turn;
pub use tuxflow_model::agent_turn::AgentEvent;

/// The agent's process name, in its environment: which row a hook speaks for.
pub const PROCESS_ENV: &str = "TUXFLOW_PROCESS";
/// Claude Code's list of extra plugin directories (`:`-separated).
pub const PLUGIN_DIRS_ENV: &str = "CLAUDE_CODE_PLUGIN_DIRS";
/// The plugin's directory, relative to `$HOME`.
pub const PLUGIN_DIR: &str = ".cache/tuxflow/claude-plugin";
/// The one-line notification a hook sends.
pub const EVENT_METHOD: &str = "tuxflow/agent_event";

const PLUGIN_JSON: &str = r#"{"name":"tuxflow","version":"1.0.0","description":"Tells TuxFlow when this agent finishes its turn or needs you. Loaded only by agents TuxFlow starts."}"#;

/// What every hook runs. Silent and always successful: a host without
/// python3, a socket that is gone, a script that fails — Claude shows a
/// "hook error" line in the transcript for any of those, and the marker is
/// not worth that.
const HOOK_COMMAND: &str = "command -v python3 >/dev/null 2>&1 && python3 \"${CLAUDE_PLUGIN_ROOT}/hooks/tuxflow-event.py\" >/dev/null 2>&1; exit 0";

/// The hooks: `Stop` (turn finished — not fired on an Esc interrupt; its
/// last message decides finished vs [`agent_turn::closing_ask`], its background tasks
/// finished vs [`AgentEvent::Paused`]), `StopFailure` (the
/// turn ended on an API error INSTEAD of a `Stop` — without it such an
/// agent sat with no marker at all, its bell already ignored as hooked),
/// `PermissionRequest` (the permission dialog is about to show), the
/// `Notification`s that mean "waiting on you", and `UserPromptSubmit`
/// (the user answered, wherever from).
const HOOK_EVENTS: &[&str] = &[
    "Stop",
    "StopFailure",
    "PermissionRequest",
    "Notification",
    "UserPromptSubmit",
];

/// Forwards the hook's input, cut to the fields TuxFlow reads, and in a
/// tmux session of ours (an agent on a host) keeps it for the phone, which
/// has no desktop to ask (`tuxflow_model::agent_turn`).
const SCRIPT: &str = r##"#!/usr/bin/env python3
# TuxFlow agent hook (auto-installed; safe to delete)
import json, os, socket, subprocess, sys

TAIL = 2000  # enough for the closing paragraphs; the line stays small


def session_file():
    """Claude's own file about this session, by the pid of the Claude above us."""
    base = os.environ.get("CLAUDE_CONFIG_DIR") or os.path.expanduser("~/.claude")
    pid = os.getppid()
    for _ in range(4):
        path = os.path.join(base, "sessions", "%d.json" % pid)
        if os.path.exists(path):
            return path
        try:
            with open("/proc/%d/stat" % pid) as f:
                pid = int(f.read().rsplit(")", 1)[1].split()[1])
        except (OSError, ValueError, IndexError):
            break
    return None


def keep_for_the_phone(hook):
    tmux, pane = os.environ.get("TMUX"), os.environ.get("TMUX_PANE")
    event = hook.get("hook_event_name")
    if not tmux or not pane or not isinstance(event, str) or not event.isalpha():
        return
    try:
        name = subprocess.run(
            ["tmux", "-S", tmux.split(",")[0], "display-message", "-p", "-t", pane, "#{session_name}"],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=1,
        ).stdout.decode().strip()
        if not name.startswith("tf-") or "/" in name or "." in name:
            return
        folder = os.path.expanduser("~/.local/state/tuxflow/agents/turns")
        os.makedirs(folder, mode=0o700, exist_ok=True)
        path = os.path.join(folder, "%s.%s" % (name, event))
        partial = "%s.%d.tmp" % (path, os.getpid())
        with os.fdopen(os.open(partial, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
            json.dump(hook, f)
        os.replace(partial, path)
    except (OSError, ValueError, subprocess.SubprocessError):
        pass


path = os.environ.get("TUXFLOW_MCP_SOCKET")
process = os.environ.get("TUXFLOW_PROCESS")
if path and process:
    try:
        hook = json.load(sys.stdin)
    except ValueError:
        sys.exit(0)
    keep = {k: hook[k] for k in ("hook_event_name", "notification_type", "message", "tool_name", "error") if k in hook}
    last = hook.get("last_assistant_message")
    if isinstance(last, str):
        keep["last_assistant_message"] = last[-TAIL:]
    tasks = hook.get("background_tasks")
    if isinstance(tasks, list) and tasks:
        keep["background_tasks"] = [
            {**{k: t[k] for k in ("type", "status") if k in t}, "runs_command": bool(t.get("command"))}
            for t in tasks if isinstance(t, dict)
        ]
        keep["session_file"] = session_file()
    keep_for_the_phone(keep)
    line = json.dumps({"jsonrpc": "2.0", "method": "tuxflow/agent_event", "params": {"process": process, "hook": keep}})
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(2)
    try:
        s.connect(os.path.expanduser(path))
        s.sendall((line + "\n").encode())
    except OSError:
        pass
    finally:
        s.close()
"##;

fn hooks_json() -> String {
    let handler = serde_json::json!([{
        "hooks": [{"type": "command", "command": HOOK_COMMAND, "timeout": 5}]
    }]);
    let hooks: serde_json::Map<String, serde_json::Value> = HOOK_EVENTS
        .iter()
        .map(|e| (e.to_string(), handler.clone()))
        .collect();
    serde_json::json!({ "hooks": hooks }).to_string()
}

/// The plugin's files, relative to its directory.
fn files() -> [(&'static str, String); 3] {
    [
        (".claude-plugin/plugin.json", PLUGIN_JSON.to_string()),
        ("hooks/hooks.json", hooks_json()),
        ("hooks/tuxflow-event.py", SCRIPT.to_string()),
    ]
}

/// Write the plugin on this machine and return its directory — rewritten
/// on every launch, so a plugin left by an older TuxFlow never lingers.
/// `None` when it can't be written; agents then go without it.
pub fn install_local() -> Option<PathBuf> {
    let dir = dirs::home_dir()?.join(PLUGIN_DIR);
    for (rel, content) in files() {
        let path = dir.join(rel);
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| std::fs::write(&path, content));
        if let Err(e) = written {
            log::warn!("agent hooks: can't write {}: {e}", path.display());
            return None;
        }
    }
    Some(dir)
}

/// The same files as a shell command for a host, run alongside the MCP
/// shim's install (and, like it, rewritten every time).
pub fn remote_install_script() -> String {
    let mut parts = vec![format!(
        "mkdir -p ~/{PLUGIN_DIR}/.claude-plugin ~/{PLUGIN_DIR}/hooks"
    )];
    for (rel, content) in files() {
        parts.push(format!(
            "printf '%s' {} > ~/{PLUGIN_DIR}/{rel}",
            sh_quote(&content)
        ));
    }
    parts.join(" && ")
}

/// One hook's report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The agent it speaks for, as its row is named.
    pub process: String,
    /// `None` for an event that changes nothing; the report still tells the
    /// app that this agent's hooks are live.
    pub event: Option<AgentEvent>,
    /// Claude's file about its session, on the agent's machine, when the
    /// turn left something running: how to notice it stopped from `/tasks`
    /// ([`idle_sessions`]).
    pub session_file: Option<String>,
}

/// A hook's line, or `None` for every other one, which goes on to MCP.
pub fn parse_event_line(line: &str) -> Option<Report> {
    let msg: serde_json::Value = serde_json::from_str(line).ok()?;
    if msg.get("method")?.as_str()? != EVENT_METHOD {
        return None;
    }
    let params = msg.get("params")?;
    let hook = params.get("hook")?;
    hook.get("hook_event_name")?.as_str()?;
    Some(Report {
        process: params.get("process")?.as_str()?.to_string(),
        event: agent_turn::read(hook),
        session_file: hook
            .get("session_file")
            .and_then(|v| v.as_str())
            .map(String::from),
    })
}

/// Prints each file it is given on a line of its own, empty when it is gone.
const READ_FILES: &str = r#"for f in "$@"; do cat "$f" 2>/dev/null | tr -d '\n'; echo; done"#;

/// Which of these session files (all on `host`, or here) say their Claude
/// has nothing running any more ([`agent_turn::session_idle`]). None when
/// the machine can't be asked. **Blocking — worker thread only.**
pub fn idle_sessions(host: Option<&str>, files: &[String]) -> Vec<String> {
    let texts: Vec<String> = match host {
        None => files
            .iter()
            .map(|f| std::fs::read_to_string(f).unwrap_or_default())
            .collect(),
        Some(host) => {
            let args: Vec<String> = files.iter().map(|f| sh_quote(f)).collect();
            let script = format!("sh -c {} sh {}", sh_quote(READ_FILES), args.join(" "));
            match ssh_stream_stdin(host, &script, &[]) {
                Ok(out) => out.lines().map(String::from).collect(),
                Err(_) => return Vec::new(),
            }
        }
    };
    files
        .iter()
        .zip(texts)
        .filter(|(_, text)| agent_turn::session_idle(text))
        .map(|(file, _)| file.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(hook: serde_json::Value) -> String {
        serde_json::json!({
            "jsonrpc": "2.0",
            "method": EVENT_METHOD,
            "params": {"process": "claude", "hook": hook},
        })
        .to_string()
    }

    #[test]
    fn hook_lines_map_to_agent_events() {
        let parse = |hook| parse_event_line(&line(hook)).map(|r| r.event);
        assert_eq!(
            parse(serde_json::json!({"hook_event_name": "Stop"})),
            Some(Some(AgentEvent::Finished { running: None }))
        );
        assert_eq!(
            parse(serde_json::json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash"})),
            Some(Some(AgentEvent::NeedsInput {
                reason: Some("wants to use Bash".into())
            }))
        );
        assert_eq!(
            parse(serde_json::json!({
                "hook_event_name": "Notification",
                "notification_type": "permission_prompt",
                "message": "Claude needs your permission to use Bash",
            })),
            Some(Some(AgentEvent::NeedsInput {
                reason: Some("Claude needs your permission to use Bash".into())
            }))
        );
        // The idle reminder comes a minute after the Stop that already
        // marked the turn: a live hook, but no news.
        assert_eq!(
            parse(
                serde_json::json!({"hook_event_name": "Notification", "notification_type": "idle_prompt"})
            ),
            Some(None)
        );
        assert_eq!(
            parse(serde_json::json!({"hook_event_name": "UserPromptSubmit"})),
            Some(Some(AgentEvent::Resumed))
        );
    }

    /// The script cuts each task to what the rule reads: of a command, only
    /// that there is one.
    #[test]
    fn the_hook_script_forwards_background_tasks() {
        if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!("tuxflow-hook-fwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (script, sock) = (dir.join("hook.py"), dir.join("s"));
        std::fs::write(&script, SCRIPT).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        // This test is the hook's parent, as Claude is for real.
        let session = dir.join(format!("sessions/{}.json", std::process::id()));
        std::fs::create_dir_all(session.parent().unwrap()).unwrap();
        std::fs::write(&session, r#"{"status":"idle"}"#).unwrap();
        let mut child = std::process::Command::new("python3")
            .arg(&script)
            .env("CLAUDE_CONFIG_DIR", &dir)
            .env_remove("TMUX")
            .env("TUXFLOW_MCP_SOCKET", &sock)
            .env(PROCESS_ENV, "claude")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let input = serde_json::json!({
            "hook_event_name": "Stop",
            "last_assistant_message": "Launched.",
            "background_tasks": [
                {"id": "t1", "type": "monitor", "status": "running",
                 "description": "review", "command": "tail -f secret.log"},
                {"id": "t2", "type": "monitor", "status": "running",
                 "description": "live updates for artifact"}
            ],
        });
        std::io::Write::write_all(
            &mut child.stdin.take().unwrap(),
            input.to_string().as_bytes(),
        )
        .unwrap();
        let (mut conn, _) = listener.accept().unwrap();
        let mut sent = String::new();
        std::io::Read::read_to_string(&mut conn, &mut sent).unwrap();
        child.wait().unwrap();
        let session = session.to_string_lossy().into_owned();
        let files = [session.clone(), "/nowhere/1.json".into()];
        assert_eq!(idle_sessions(None, &files), files[..1]);
        // The same question as a host is asked it.
        let read = std::process::Command::new("sh")
            .args(["-c", READ_FILES, "sh", "/nowhere/1.json", &session])
            .output()
            .unwrap();
        assert_eq!(read.stdout, b"\n{\"status\":\"idle\"}\n");
        let _ = std::fs::remove_dir_all(&dir);
        for private in ["review", "secret", "artifact"] {
            assert!(!sent.contains(private), "{sent}");
        }
        assert_eq!(sent.matches("\"runs_command\": true").count(), 1, "{sent}");
        assert_eq!(sent.matches("\"runs_command\": false").count(), 1, "{sent}");
        assert_eq!(
            parse_event_line(sent.trim()),
            Some(Report {
                process: "claude".into(),
                event: Some(AgentEvent::Paused),
                session_file: Some(session),
            })
        );
    }

    /// Everything else on the socket is an MCP client's and must reach rmcp.
    #[test]
    fn mcp_traffic_is_not_a_hook_line() {
        let init = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#;
        assert_eq!(parse_event_line(init), None);
        assert_eq!(parse_event_line("not json"), None);
    }

    /// The hooks file is generated, so pin its shape: every event, each
    /// running the one silent command.
    #[test]
    fn hooks_file_registers_every_event() {
        let v: serde_json::Value = serde_json::from_str(&hooks_json()).unwrap();
        for event in HOOK_EVENTS {
            let cmd = &v["hooks"][event][0]["hooks"][0]["command"];
            assert_eq!(cmd.as_str(), Some(HOOK_COMMAND), "{event}");
        }
    }

    /// The host's copy comes from a shell command full of quotes, `$` and
    /// newlines: run it for real and compare the files byte for byte.
    #[test]
    fn remote_install_writes_the_same_files() {
        let home = std::env::temp_dir().join(format!("tuxflow-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(remote_install_script())
            .env("HOME", &home)
            .status()
            .unwrap();
        assert!(status.success());
        for (rel, content) in files() {
            let written = std::fs::read_to_string(home.join(PLUGIN_DIR).join(rel)).unwrap();
            assert_eq!(written, content, "{rel}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
