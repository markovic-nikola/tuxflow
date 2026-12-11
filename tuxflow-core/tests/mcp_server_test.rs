//! The MCP server over its real socket: a client speaking newline-delimited
//! JSON-RPC (what `tuxflow-mcp` relays) sees the snapshot table, and a tool
//! call that needs the UI comes out of the bridge's command channel and
//! its reply goes back to the caller. The same traffic is then driven
//! through the Python shim the remote half installs on hosts, both by the
//! env var and by cwd discovery.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use tuxflow_core::mcp::bridge::{CommandResult, McpBridge, McpCommand, ProcessSnapshot};
use tuxflow_core::mcp::server::{SOCKET_ENV, start_mcp_server};
use tuxflow_core::mcp::{remote, server};

fn snapshot(name: &str, status: &str, url: Option<&str>) -> ProcessSnapshot {
    ProcessSnapshot {
        name: name.into(),
        status: status.into(),
        command: format!("npm run {name}"),
        category: "Command".into(),
        working_dir: Some("/srv/app".into()),
        url: url.map(String::from),
        pid: None,
        restart_count: 0,
        started_unix: None,
    }
}

/// A server on a unique socket, its snapshot table filled, plus the
/// receiving end of its command channel.
fn server(
    tag: &str,
) -> (
    server::McpServerHandle,
    tokio::sync::mpsc::UnboundedReceiver<McpCommand>,
) {
    let (bridge, rx) = McpBridge::isolated();
    bridge.replace_snapshots(vec![
        snapshot("dev", "Running", Some("http://localhost:5173")),
        snapshot("test", "Stopped", None),
    ]);
    let name = format!("mcp-test-{tag}-{}", std::process::id());
    let handle = start_mcp_server(&name, "/srv/app", bridge);
    // The listener binds on its own thread.
    for _ in 0..100 {
        if UnixStream::connect(handle.socket_path()).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    (handle, rx)
}

/// One JSON-RPC exchange over a line-oriented stream.
fn call<W: Write, R: BufRead>(w: &mut W, r: &mut R, id: u64, method: &str, params: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    writeln!(w, "{req}").unwrap();
    w.flush().unwrap();
    let mut line = String::new();
    loop {
        line.clear();
        assert!(
            r.read_line(&mut line).unwrap() > 0,
            "server closed on {method}"
        );
        let v: Value = serde_json::from_str(&line).unwrap();
        if v.get("id") == Some(&json!(id)) {
            return v;
        }
    }
}

fn handshake<W: Write, R: BufRead>(w: &mut W, r: &mut R) {
    let init = call(
        w,
        r,
        1,
        "initialize",
        json!({"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    let instructions = init["result"]["instructions"].as_str().unwrap_or_default();
    assert!(
        instructions.contains("Before you start a dev server"),
        "instructions steer the agent: {instructions}"
    );
    // A client asks only for what is advertised: without `tools` here
    // Claude Code never sends `tools/list`, however well it answers.
    let capabilities = &init["result"]["capabilities"];
    assert!(
        capabilities["tools"].is_object() && capabilities["resources"].is_object(),
        "tools and resources are advertised: {capabilities}"
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "tuxflow");
    writeln!(
        w,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    w.flush().unwrap();
}

fn tool_result(v: &Value) -> Value {
    // rmcp puts the typed output under structuredContent and a JSON text
    // copy under content; either is fine for an agent, the typed one is
    // what we assert on.
    v["result"]["structuredContent"].clone()
}

#[test]
fn socket_client_sees_snapshots_and_tool_calls_reach_the_bridge() {
    let (handle, mut rx) = server("direct");
    let stream = UnixStream::connect(handle.socket_path()).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    handshake(&mut writer, &mut reader);

    let tools = call(&mut writer, &mut reader, 2, "tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in [
        "list_processes",
        "get_process_logs",
        "start_process",
        "stop_process",
    ] {
        assert!(names.contains(&expected), "{names:?}");
    }

    let list = call(
        &mut writer,
        &mut reader,
        3,
        "tools/call",
        json!({"name": "list_processes", "arguments": {}}),
    );
    let procs = tool_result(&list)["processes"].clone();
    assert_eq!(procs[0]["name"], "dev");
    assert_eq!(procs[0]["status"], "Running");
    assert_eq!(procs[0]["url"], "http://localhost:5173");
    assert_eq!(procs[0]["working_dir"], "/srv/app");
    assert_eq!(procs[1]["name"], "test");
    assert_eq!(procs[1]["url"], Value::Null);

    // A lifecycle call parks on the bridge until the UI answers it.
    let ui = std::thread::spawn(move || match rx.blocking_recv() {
        Some(McpCommand::StartProcess { name, reply }) => {
            let _ = reply.send(CommandResult::Ok(format!("Process '{name}' started")));
            name
        }
        other => panic!("unexpected command: {}", other.is_some()),
    });
    let start = call(
        &mut writer,
        &mut reader,
        4,
        "tools/call",
        json!({"name": "start_process", "arguments": {"process_name": "test"}}),
    );
    assert_eq!(ui.join().unwrap(), "test");
    let result = tool_result(&start);
    assert_eq!(result["success"], true);
    assert_eq!(result["message"], "Process 'test' started");

    handle.stop();
    assert!(
        !std::path::Path::new(handle.socket_path()).exists(),
        "stop removes the socket"
    );
}

/// The two tools that reach the user's machine: the text and the path
/// arrive at the UI as given, and its answer is what the agent reads.
#[test]
fn clipboard_and_file_calls_reach_the_ui_with_their_payload() {
    let (handle, mut rx) = server("deliver");
    let stream = UnixStream::connect(handle.socket_path()).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    handshake(&mut writer, &mut reader);

    let ui = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..2 {
            match rx.blocking_recv() {
                Some(McpCommand::CopyText { text, reply }) => {
                    let _ = reply.send(CommandResult::Ok("copied".into()));
                    seen.push(format!("copy:{text}"));
                }
                Some(McpCommand::SendFile { path, reply }) => {
                    let _ = reply.send(CommandResult::Error("not a file: out/x.pdf".into()));
                    seen.push(format!("file:{path}"));
                }
                other => panic!("unexpected command: {}", other.is_some()),
            }
        }
        seen
    });

    let text = "line one\n  indented 'quoted' \u{1f600}";
    let copied = call(
        &mut writer,
        &mut reader,
        2,
        "tools/call",
        json!({"name": "copy_to_clipboard", "arguments": {"text": text}}),
    );
    assert_eq!(tool_result(&copied)["success"], true);
    let sent = call(
        &mut writer,
        &mut reader,
        3,
        "tools/call",
        json!({"name": "send_file", "arguments": {"path": "out/x.pdf"}}),
    );
    let result = tool_result(&sent);
    assert_eq!(result["success"], false);
    assert_eq!(result["message"], "not a file: out/x.pdf");
    assert_eq!(
        ui.join().unwrap(),
        [format!("copy:{text}"), "file:out/x.pdf".to_string()]
    );

    // Empty text never reaches the UI: it would only blank the clipboard.
    let empty = call(
        &mut writer,
        &mut reader,
        4,
        "tools/call",
        json!({"name": "copy_to_clipboard", "arguments": {"text": ""}}),
    );
    assert_eq!(empty["result"]["isError"], true, "{empty}");
    handle.stop();
}

/// The schedule tools: arguments reach the UI as the agent wrote them (the
/// date is read there, on the user's clock), the list comes back as
/// structured content, and the UI's refusal is what the agent reads.
#[test]
fn schedule_calls_reach_the_ui_and_its_answers_come_back() {
    use tuxflow_core::mcp::tasks::{TaskInfo, TaskList};

    let (handle, mut rx) = server("tasks");
    let stream = UnixStream::connect(handle.socket_path()).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    handshake(&mut writer, &mut reader);

    let ui = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..3 {
            match rx.blocking_recv() {
                Some(McpCommand::ListTasks {
                    include_done,
                    reply,
                }) => {
                    let _ = reply.send(TaskList {
                        today: "2026-12-10".into(),
                        tasks: vec![TaskInfo {
                            id: "a1".into(),
                            title: "Release 2.6".into(),
                            notes: Some("Tag it first.".into()),
                            date: "2026-12-14".into(),
                            time: Some("09:00".into()),
                            done: false,
                            overdue: false,
                        }],
                    });
                    seen.push(format!("list:{include_done}"));
                }
                Some(McpCommand::AddTask {
                    title,
                    date,
                    time,
                    notes,
                    reply,
                }) => {
                    let _ = reply.send(CommandResult::Ok("Added for Fri 11 Dec".into()));
                    seen.push(format!("add:{title}|{date}|{time:?}|{notes:?}"));
                }
                Some(McpCommand::CompleteTask { id, reply }) => {
                    let _ = reply.send(CommandResult::Error("No task with that id".into()));
                    seen.push(format!("done:{id}"));
                }
                other => panic!("unexpected command: {}", other.is_some()),
            }
        }
        seen
    });

    let listed = call(
        &mut writer,
        &mut reader,
        2,
        "tools/call",
        json!({"name": "list_tasks", "arguments": {}}),
    );
    let list = tool_result(&listed);
    assert_eq!(list["today"], "2026-12-10", "{listed}");
    assert_eq!(list["tasks"][0]["title"], "Release 2.6");
    assert_eq!(list["tasks"][0]["time"], "09:00");
    assert_eq!(list["tasks"][0]["notes"], "Tag it first.");

    let added = call(
        &mut writer,
        &mut reader,
        3,
        "tools/call",
        json!({"name": "add_task", "arguments": {"title": "Ship", "date": "tomorrow", "notes": "After QA."}}),
    );
    assert_eq!(tool_result(&added)["message"], "Added for Fri 11 Dec");

    let done = call(
        &mut writer,
        &mut reader,
        4,
        "tools/call",
        json!({"name": "complete_task", "arguments": {"id": "zz"}}),
    );
    assert_eq!(tool_result(&done)["success"], false);
    assert_eq!(
        ui.join().unwrap(),
        [
            "list:false",
            "add:Ship|tomorrow|None|Some(\"After QA.\")",
            "done:zz"
        ]
    );
    handle.stop();
}

/// Newer clients open with `server/discover` and fall back to `initialize`
/// on "method not found". rmcp closes the connection on it instead, so the
/// server answers the probe itself and the SAME connection still serves.
#[test]
fn a_probe_ahead_of_initialize_is_refused_and_the_connection_kept() {
    let (handle, _rx) = server("preinit");
    let stream = UnixStream::connect(handle.socket_path()).unwrap();
    let mut w = stream.try_clone().unwrap();
    let mut r = BufReader::new(stream);

    writeln!(
        w,
        r#"{{"jsonrpc":"2.0","id":"server-discover-probe-1","method":"server/discover","params":{{}}}}"#
    )
    .unwrap();
    let mut line = String::new();
    assert!(r.read_line(&mut line).unwrap() > 0, "closed on the probe");
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["id"], json!("server-discover-probe-1"));
    assert_eq!(v["error"]["code"], json!(-32601));

    handshake(&mut w, &mut r);
    let list = call(&mut w, &mut r, 2, "tools/list", json!({}));
    assert!(
        list["result"]["tools"]
            .as_array()
            .is_some_and(|t| !t.is_empty())
    );
    handle.stop();
}

fn python3() -> Option<&'static str> {
    Command::new("python3")
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|_| "python3")
}

fn run_shim(
    shim: &std::path::Path,
    env: &[(&str, &str)],
    cwd: &std::path::Path,
    arg: Option<&str>,
) -> Value {
    let mut cmd = Command::new(python3().unwrap());
    cmd.arg(shim)
        .args(arg)
        .current_dir(cwd)
        .env_remove(SOCKET_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    let mut writer = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    handshake(&mut writer, &mut reader);
    let list = call(
        &mut writer,
        &mut reader,
        2,
        "tools/call",
        json!({"name": "list_processes", "arguments": {}}),
    );
    drop(writer);
    let status = child.wait().unwrap();
    assert!(status.success(), "shim exit: {status}");
    tool_result(&list)
}

#[test]
fn python_shim_relays_by_env_var_and_by_cwd_discovery() {
    if python3().is_none() {
        eprintln!("python3 not available, skipping shim test");
        return;
    }
    let (handle, _rx) = server("shim");
    let tmp = tempfile::tempdir().unwrap();
    let shim = tmp.path().join("tuxflow-mcp");
    std::fs::write(&shim, remote::shim_script()).unwrap();

    // 1. The env var — what a TuxFlow-spawned process carries.
    let result = run_shim(
        &shim,
        &[(SOCKET_ENV, handle.socket_path())],
        tmp.path(),
        None,
    );
    assert_eq!(result["processes"][0]["url"], "http://localhost:5173");

    // 2. cwd discovery through ~/.cache/tuxflow/mcp: a live socket whose
    //    .dir sidecar contains the cwd wins over a dead one listed first.
    let home = tmp.path().join("home");
    let sock_dir = home.join(".cache/tuxflow/mcp");
    std::fs::create_dir_all(&sock_dir).unwrap();
    let project_dir = tmp.path().join("proj");
    std::fs::create_dir_all(project_dir.join("src")).unwrap();
    // A stale socket from a project whose forward is gone.
    let dead = sock_dir.join("aaa-dead.sock");
    drop(std::os::unix::net::UnixListener::bind(&dead).unwrap());
    std::fs::write(
        sock_dir.join("aaa-dead.sock.dir"),
        project_dir.to_str().unwrap(),
    )
    .unwrap();
    std::os::unix::fs::symlink(handle.socket_path(), sock_dir.join("proj.sock")).unwrap();
    std::fs::write(
        sock_dir.join("proj.sock.dir"),
        project_dir.to_str().unwrap(),
    )
    .unwrap();
    let result = run_shim(
        &shim,
        &[("HOME", home.to_str().unwrap())],
        &project_dir.join("src"),
        None,
    );
    assert_eq!(result["processes"][0]["name"], "dev");

    // 3. A project name argument.
    let result = run_shim(
        &shim,
        &[("HOME", home.to_str().unwrap())],
        tmp.path(),
        Some("proj"),
    );
    assert_eq!(result["processes"][1]["name"], "test");

    handle.stop();
}

#[test]
fn health_probe_names_only_the_sockets_nothing_answers_on() {
    let Some(python) = python3() else {
        eprintln!("python3 not available, skipping probe test");
        return;
    };
    let (handle, _rx) = server("probe");
    let tmp = tempfile::tempdir().unwrap();
    let sock_dir = tmp.path().join(".cache/tuxflow/mcp");
    std::fs::create_dir_all(&sock_dir).unwrap();
    std::os::unix::fs::symlink(handle.socket_path(), sock_dir.join("live.sock")).unwrap();
    // A file whose listener is gone: connect is refused.
    drop(std::os::unix::net::UnixListener::bind(sock_dir.join("refused.sock")).unwrap());
    // A forward whose far end went quiet: sshd still accepts, nothing ever
    // answers. Only a request can tell this one from a live socket.
    let _mute = std::os::unix::net::UnixListener::bind(sock_dir.join("mute.sock")).unwrap();

    let mut child = Command::new(python)
        .args(["-", "live", "refused", "mute", "missing"])
        .env("HOME", tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(remote::probe_script().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let mut dead: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap().lines().collect();
    dead.sort_unstable();
    assert_eq!(dead, ["missing", "mute", "refused"]);
}
