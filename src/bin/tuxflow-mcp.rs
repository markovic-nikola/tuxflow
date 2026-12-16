//! `tuxflow-mcp`: MCP over stdio, relayed to the TuxFlow instance that
//! owns this project's socket. The relay survives the app restarting — an
//! update, a quit and relaunch — because the agent at the other end (Claude
//! Code) never starts a stdio server again once it has exited: in-flight
//! requests get an error, new ones are refused while the socket is down,
//! it reconnects every second, and the new server is handed the client's
//! own `initialize` + `notifications/initialized` first (its reply
//! swallowed — the client already has one). The host-side Python shim in
//! core's `mcp/remote.rs` does the same for remote projects.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tuxflow_core::mcp::server;

/// Between reconnect attempts while the socket is down.
const RETRY: Duration = Duration::from_secs(1);
/// How long a fresh server gets to answer the replayed `initialize`
/// (a forward whose far end is asleep accepts and then says nothing).
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

fn find_socket(project: Option<&str>) -> Result<PathBuf, String> {
    // A process TuxFlow spawned is told its own socket — no guessing from
    // the working directory, which two open projects with nested paths
    // (or a working_dir outside the project root) would get wrong. The
    // remote shim honours the same variable; see mcp/remote.rs in core.
    if let Some(path) = std::env::var_os(server::SOCKET_ENV).filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(path));
    }

    let base = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());

    // If a project name was given, use it directly
    if let Some(name) = project {
        return Ok(PathBuf::from(server::socket_path(name)));
    }

    // Auto-discover: scan for tuxflow-*.sock files
    let dir = match std::fs::read_dir(&base) {
        Ok(d) => d,
        Err(e) => return Err(format!("Cannot read {base}: {e}")),
    };

    let sockets: Vec<PathBuf> = dir
        .filter_map(|entry| entry.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("tuxflow-") && n.ends_with(".sock"))
                .unwrap_or(false)
        })
        .collect();

    match sockets.len() {
        0 => Err("No TuxFlow MCP sockets found. Make sure TuxFlow is running.".into()),
        1 => Ok(sockets.into_iter().next().unwrap()),
        _ => {
            // Try to match current working directory to a project
            let cwd = std::env::current_dir().ok();
            if let Some(ref cwd) = cwd {
                for sock in &sockets {
                    let dir_file = server::sidecar_path(&sock.display().to_string());
                    if let Ok(project_dir) = std::fs::read_to_string(&dir_file) {
                        let project_path = PathBuf::from(project_dir.trim());
                        if cwd.starts_with(&project_path) {
                            return Ok(sock.clone());
                        }
                    }
                }
            }

            // No CWD match — connect to first and warn
            let names: Vec<String> = sockets
                .iter()
                .filter_map(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.strip_prefix("tuxflow-").unwrap_or(n))
                        .map(|n| n.strip_suffix(".sock").unwrap_or(n))
                        .map(String::from)
                })
                .collect();
            eprintln!(
                "Multiple TuxFlow projects found: {}. Connecting to '{}'.\n\
                 Tip: run from within a project directory for auto-detection, \
                 or pass the project name: tuxflow-mcp <project-name>",
                names.join(", "),
                names[0]
            );
            Ok(sockets.into_iter().next().unwrap())
        }
    }
}

/// What the relay must remember about the conversation to carry it over a
/// reconnect. Pure, so the rules test without sockets.
#[derive(Default)]
struct Session {
    /// The client's `initialize` request, replayed on every new connection.
    init: Option<(String, Value)>,
    /// Whether the server has answered it (else a reconnect sends it as the
    /// client's own request and lets the reply through).
    init_answered: bool,
    /// The client's `notifications/initialized`, replayed after the reply.
    initialized: Option<String>,
    /// Requests the server has not answered, by their JSON-encoded id.
    pending: HashMap<String, Value>,
}

/// What to do with a line from the client.
#[derive(Debug, PartialEq)]
enum FromClient {
    /// Send it to the server.
    Forward,
    /// Answer the client with this line instead (the socket is down).
    Refuse(String),
    /// Nothing (a notification while the socket is down).
    Drop,
}

fn parse(line: &str) -> Option<serde_json::Map<String, Value>> {
    match serde_json::from_str(line) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn error_reply(id: &Value, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": message}}).to_string()
}

impl Session {
    fn client_line(&mut self, line: &str, connected: bool) -> FromClient {
        let msg = parse(line);
        let method = msg.as_ref().and_then(|m| m.get("method")?.as_str());
        let id = msg.as_ref().and_then(|m| m.get("id")).cloned();
        let mut request = method.is_some() && id.is_some();
        match method {
            Some("initialize") if request => {
                self.init = id.clone().map(|id| (line.to_string(), id));
                self.init_answered = false;
                request = false; // replayed on reconnect, never refused
            }
            Some("notifications/initialized") => self.initialized = Some(line.to_string()),
            _ => {}
        }
        match (connected, request, id) {
            (false, true, Some(id)) => FromClient::Refuse(error_reply(
                &id,
                "TuxFlow is not answering (it may be restarting). Try again in a moment.",
            )),
            (false, ..) => FromClient::Drop,
            (true, true, Some(id)) => {
                self.pending.insert(id.to_string(), id);
                FromClient::Forward
            }
            (true, ..) => FromClient::Forward,
        }
    }

    /// Note a line from the server (always passed on to the client).
    fn server_line(&mut self, line: &str) {
        let Some(msg) = parse(line) else { return };
        if msg.contains_key("method") {
            return;
        }
        let Some(id) = msg.get("id") else { return };
        if let Some((_, init_id)) = &self.init
            && !self.init_answered
            && init_id == id
        {
            self.init_answered = true;
        }
        self.pending.remove(&id.to_string());
    }

    /// The connection is gone: the errors that answer what was in flight.
    fn dropped(&mut self) -> Vec<String> {
        self.pending
            .drain()
            .map(|(_, id)| {
                error_reply(
                    &id,
                    "TuxFlow went away while answering (it may have restarted). \
                     Reconnecting; try again in a moment.",
                )
            })
            .collect()
    }
}

struct Conn {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

async fn send(writer: &mut OwnedWriteHalf, line: &str) -> std::io::Result<()> {
    writer.write_all(line.as_bytes()).await?;
    writer.write_all(b"\n").await?;
    writer.flush().await
}

fn conn(stream: UnixStream) -> Conn {
    let (reader, writer) = stream.into_split();
    Conn {
        lines: BufReader::new(reader).lines(),
        writer,
    }
}

/// Connect again and carry the session over; `None` to try later.
async fn reconnect(path: &Path, session: &Session) -> Option<Conn> {
    let mut c = conn(UnixStream::connect(path).await.ok()?);
    if let Some((init, init_id)) = &session.init {
        send(&mut c.writer, init).await.ok()?;
        if session.init_answered {
            let reply = async {
                while let Ok(Some(line)) = c.lines.next_line().await {
                    if let Some(msg) = parse(&line)
                        && !msg.contains_key("method")
                        && msg.get("id") == Some(init_id)
                    {
                        return true;
                    }
                }
                false
            };
            if !tokio::time::timeout(HANDSHAKE_TIMEOUT, reply)
                .await
                .unwrap_or(false)
            {
                return None;
            }
            if let Some(initialized) = &session.initialized {
                send(&mut c.writer, initialized).await.ok()?;
            }
        }
    }
    eprintln!("TuxFlow MCP: reconnected to {}", path.display());
    Some(c)
}

async fn emit(stdout: &mut tokio::io::Stdout, line: &str) {
    let written = async {
        stdout.write_all(line.as_bytes()).await?;
        stdout.write_all(b"\n").await?;
        stdout.flush().await
    };
    if written.await.is_err() {
        std::process::exit(0); // the client is gone
    }
}

#[tokio::main]
async fn main() {
    let project = std::env::args().nth(1);
    let path = match find_socket(project.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    // The first connect fails fast: an agent started with no TuxFlow
    // running should see "failed", not a server that never answers.
    let mut conn_opt = match UnixStream::connect(&path).await {
        Ok(s) => Some(conn(s)),
        Err(e) => {
            eprintln!(
                "Failed to connect to TuxFlow MCP socket at {}: {e}",
                path.display()
            );
            eprintln!("Make sure TuxFlow is running.");
            std::process::exit(1);
        }
    };

    let mut session = Session::default();
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    let mut stdin_open = true;
    let mut stdout = tokio::io::stdout();
    // A deadline, not a sleep per loop: a client asking more often than
    // RETRY would otherwise restart the wait forever and never reconnect.
    let mut next_try = tokio::time::Instant::now();

    loop {
        let Some(c) = conn_opt.as_mut() else {
            if !stdin_open {
                return;
            }
            tokio::select! {
                line = stdin.next_line() => match line {
                    Ok(Some(line)) => match session.client_line(&line, false) {
                        FromClient::Refuse(reply) => emit(&mut stdout, &reply).await,
                        FromClient::Forward | FromClient::Drop => {}
                    },
                    _ => stdin_open = false,
                },
                _ = tokio::time::sleep_until(next_try) => {
                    conn_opt = reconnect(&path, &session).await;
                    next_try = tokio::time::Instant::now() + RETRY;
                }
            }
            continue;
        };
        tokio::select! {
            line = c.lines.next_line() => match line {
                Ok(Some(line)) => {
                    session.server_line(&line);
                    emit(&mut stdout, &line).await;
                }
                _ => {
                    if !stdin_open {
                        return;
                    }
                    conn_opt = None;
                    next_try = tokio::time::Instant::now() + RETRY;
                    for reply in session.dropped() {
                        emit(&mut stdout, &reply).await;
                    }
                    eprintln!("TuxFlow MCP: lost {}, reconnecting", path.display());
                }
            },
            line = stdin.next_line(), if stdin_open => match line {
                Ok(Some(line)) => {
                    if session.client_line(&line, true) == FromClient::Forward
                        && send(&mut c.writer, &line).await.is_err()
                    {
                        conn_opt = None;
                        next_try = tokio::time::Instant::now() + RETRY;
                        for reply in session.dropped() {
                            emit(&mut stdout, &reply).await;
                        }
                    }
                }
                _ => {
                    stdin_open = false;
                    let _ = c.writer.shutdown().await;
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INIT: &str = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#;
    const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

    #[test]
    fn the_handshake_is_kept_for_replay() {
        let mut s = Session::default();
        assert_eq!(s.client_line(INIT, true), FromClient::Forward);
        assert!(!s.init_answered);
        s.server_line(r#"{"jsonrpc":"2.0","id":0,"result":{}}"#);
        assert!(s.init_answered);
        assert_eq!(s.client_line(INITIALIZED, true), FromClient::Forward);
        assert_eq!(s.init.as_ref().unwrap().0, INIT);
        assert_eq!(s.initialized.as_deref(), Some(INITIALIZED));
        assert!(s.pending.is_empty(), "initialize is not a pending request");
    }

    #[test]
    fn in_flight_requests_are_answered_when_the_link_drops() {
        let mut s = Session::default();
        s.client_line(INIT, true);
        s.server_line(r#"{"jsonrpc":"2.0","id":0,"result":{}}"#);
        s.client_line(r#"{"jsonrpc":"2.0","id":7,"method":"tools/call"}"#, true);
        s.client_line(r#"{"jsonrpc":"2.0","id":"x","method":"tools/list"}"#, true);
        s.server_line(r#"{"jsonrpc":"2.0","id":"x","result":{}}"#);
        let replies = s.dropped();
        assert_eq!(replies.len(), 1);
        let v: Value = serde_json::from_str(&replies[0]).unwrap();
        assert_eq!(v["id"], 7);
        assert_eq!(v["error"]["code"], -32000);
        assert!(s.dropped().is_empty());
    }

    #[test]
    fn requests_are_refused_and_notifications_dropped_while_down() {
        let mut s = Session::default();
        match s.client_line(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call"}"#, false) {
            FromClient::Refuse(reply) => {
                let v: Value = serde_json::from_str(&reply).unwrap();
                assert_eq!(v["id"], 3);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            s.client_line(
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#,
                false
            ),
            FromClient::Drop
        );
        // An initialize while down waits for the reconnect, which sends it.
        assert_eq!(s.client_line(INIT, false), FromClient::Drop);
        assert!(s.init.is_some() && !s.init_answered);
        assert!(s.pending.is_empty());
    }

    #[test]
    fn a_server_request_with_a_clashing_id_is_not_taken_for_a_reply() {
        let mut s = Session::default();
        s.client_line(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#, true);
        s.server_line(r#"{"jsonrpc":"2.0","id":1,"method":"roots/list"}"#);
        assert_eq!(s.pending.len(), 1);
    }
}
