//! Both MCP relays — the `tuxflow-mcp` binary for local projects and the
//! Python shim installed on hosts — outlive a TuxFlow restart: the agent
//! that started them (Claude Code) never starts a stdio server again once
//! it exits, so the relay itself must carry the session over to the new
//! server. One scenario, run against each.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tuxflow_core::mcp::bridge::{McpBridge, ProcessSnapshot};
use tuxflow_core::mcp::server::{self, McpServerHandle, SOCKET_ENV, start_mcp_server};

/// A server on `name`'s socket with one process listed as `status`.
fn serve(name: &str, status: &str) -> McpServerHandle {
    let (bridge, rx) = McpBridge::isolated();
    // Nothing here answers UI commands; the receiver only has to live.
    std::mem::forget(rx);
    bridge.replace_snapshots(vec![ProcessSnapshot {
        name: "dev".into(),
        status: status.into(),
        command: "npm run dev".into(),
        category: "Command".into(),
        working_dir: None,
        url: None,
        pid: None,
        restart_count: 0,
        started_unix: None,
    }]);
    let handle = start_mcp_server(name, "/srv/app", bridge);
    for _ in 0..200 {
        if UnixStream::connect(handle.socket_path()).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    handle
}

struct Client {
    child: Child,
    w: ChildStdin,
    r: BufReader<ChildStdout>,
    next_id: u64,
}

impl Client {
    fn spawn(mut cmd: Command, socket: &str) -> Self {
        let mut child = cmd
            .env(SOCKET_ENV, socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let w = child.stdin.take().unwrap();
        let r = BufReader::new(child.stdout.take().unwrap());
        Client {
            child,
            w,
            r,
            next_id: 1,
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.w, "{req}").unwrap();
        self.w.flush().unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            assert!(
                self.r.read_line(&mut line).unwrap() > 0,
                "relay closed on {method}"
            );
            let v: Value = serde_json::from_str(&line).unwrap();
            if v.get("id") == Some(&json!(id)) {
                return v;
            }
        }
    }

    fn handshake(&mut self) {
        let init = self.call(
            "initialize",
            json!({"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
        );
        assert_eq!(init["result"]["serverInfo"]["name"], "tuxflow");
        writeln!(
            self.w,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        self.w.flush().unwrap();
    }

    fn status(&mut self) -> Value {
        self.call(
            "tools/call",
            json!({"name": "list_processes", "arguments": {}}),
        )
    }
}

fn survives_a_restart(cmd: Command, tag: &str) {
    let name = format!("mcp-reconnect-{tag}-{}", std::process::id());
    let socket = server::socket_path(&name);
    let first = serve(&name, "Running");
    let mut client = Client::spawn(cmd, &socket);
    client.handshake();
    let v = client.status();
    assert_eq!(
        v["result"]["structuredContent"]["processes"][0]["status"],
        "Running"
    );

    // The app goes away: a request now is answered with an error, never
    // left hanging and never the end of the relay.
    first.stop();
    std::thread::sleep(Duration::from_millis(200));
    let v = client.status();
    assert_eq!(v["error"]["code"], -32000, "while down: {v}");

    // The app is back on the same socket, a fresh server that never saw
    // this client's handshake: the relay replays it, so the same client
    // goes on without one of its own.
    let second = serve(&name, "Stopped");
    let deadline = Instant::now() + Duration::from_secs(10);
    let v = loop {
        let v = client.status();
        if v.get("result").is_some() || Instant::now() > deadline {
            break v;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(
        v["result"]["structuredContent"]["processes"][0]["status"], "Stopped",
        "after restart: {v}"
    );

    drop(client.w);
    let status = client.child.wait().unwrap();
    assert!(status.success(), "relay exit: {status}");
    second.stop();
}

#[test]
fn the_local_binary_survives_a_restart() {
    survives_a_restart(Command::new(env!("CARGO_BIN_EXE_tuxflow-mcp")), "bin");
}

#[test]
fn the_host_shim_survives_a_restart() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 not available, skipping shim test");
        return;
    }
    let shim = std::env::temp_dir().join(format!("tuxflow-mcp-shim-{}", std::process::id()));
    std::fs::write(&shim, tuxflow_core::mcp::remote::shim_script()).unwrap();
    let mut cmd = Command::new("python3");
    cmd.arg(&shim);
    survives_a_restart(cmd, "shim");
    let _ = std::fs::remove_file(&shim);
}
