//! Remote-project scenarios against a user-mode sshd on loopback (see
//! `tuxflow_e2e::sshd`). Run through `scripts/e2e.sh`; skipped with a note
//! where sshd or tmux are missing, unless TUXFLOW_E2E_REQUIRE_REMOTE is set.

use std::io::{Read, Write};
use std::time::Duration;

use tuxflow_e2e::sshd::{HOST, Host};
use tuxflow_e2e::{E2e, Mcp, wait_for, wait_until};

const T: Duration = Duration::from_secs(30);

fn wait_status(mcp: &mut Mcp, process: &str, want: &str) -> tuxflow_e2e::Status {
    wait_for(&format!("{process} to be {want}"), T, || {
        mcp.status(process).filter(|s| s.status == want)
    })
}

fn alive(pid: &str) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())).unwrap_or_default();
    let state = stat
        .rsplit_once(") ")
        .and_then(|(_, rest)| rest.chars().next());
    matches!(state, Some(c) if c != 'Z' && c != 'X')
}

/// A project directory on the "host" and the key the app opens it by.
fn remote_project(e: &E2e, name: &str, toml: &str) -> String {
    let dir = e.root.join("remote").join(name);
    tuxflow_e2e::write(&dir.join("tuxflow.toml"), toml);
    format!("ssh://{HOST}{}", dir.display())
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_remote_process_outlives_connection_loss_and_the_app() {
    let e = E2e::new("remote-session");
    let Some(host) = Host::start(&e) else { return };
    let r = e.root.display();
    let srv = e.script(
        "srv.sh",
        &format!(
            "n=$(( $(cat {r}/srv.count 2>/dev/null || echo 0) + 1 ))\n\
             echo $$ > {r}/srv.pid\n\
             echo $n > {r}/srv.count\n\
             echo \"srv run $n\"\n\
             exec sleep 100000"
        ),
    );
    let url = remote_project(
        &e,
        "rp",
        &format!(
            "[project]\nname = \"rp\"\n\n[[process]]\nname = \"srv\"\n\
             command = \"{}\"\nstart_with_project = true\n",
            srv.display()
        ),
    );

    let mut app = e.launch(&[&url]);
    let mut mcp = app.mcp("rp");
    wait_status(&mut mcp, "srv", "Running");
    wait_until("the first run", T, || e.read("srv.count").trim() == "1");
    let pid = e.read("srv.pid");
    // It runs inside the app's tmux server on the host.
    let sessions = host
        .tmux(&["ls", "-F", "#{session_name}"])
        .unwrap_or_default();
    assert!(
        sessions.lines().any(|s| s.starts_with("tf-srv-")),
        "no tf-srv-* session on the host: {sessions:?}"
    );
    app.shot("running");

    // The link dies: every ssh connection to the host at once. The app
    // says so and reconnects; the process itself never stops.
    assert!(host.drop_connections() > 0, "no connections to drop");
    wait_until("the reconnect banner", T, || {
        mcp.logs("srv").contains("connection lost")
    });
    wait_status(&mut mcp, "srv", "Running");
    app.shot("reconnected");
    assert!(alive(&pid), "the process died with the connection");
    assert_eq!(e.read("srv.count").trim(), "1", "reconnecting restarted it");

    // Quitting only detaches; the next launch reattaches the same run.
    assert!(app.close().success());
    drop(app);
    assert!(alive(&pid), "quitting the app killed the remote process");
    let app = e.launch(&[]);
    let mut mcp = app.mcp("rp");
    wait_status(&mut mcp, "srv", "Running");
    wait_until("the reattached pane", T, || {
        mcp.logs("srv").contains("srv run 1")
    });
    assert_eq!(e.read("srv.count").trim(), "1", "relaunch restarted it");
    assert!(alive(&pid));
    app.shot("reattached");
}

/// The local end of the app's `ssh -L <local>:localhost:<port>` forward,
/// read from the process table (sandbox processes only).
fn forward_for(e: &E2e, port: u16) -> Option<u16> {
    let marker = format!("TUXFLOW_E2E_SANDBOX={}\0", e.root.display());
    let suffix = format!(":localhost:{port}");
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(env) = std::fs::read(entry.path().join("environ")) else {
            continue;
        };
        if !env.windows(marker.len()).any(|w| w == marker.as_bytes()) {
            continue;
        }
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        for arg in cmdline.split(|&b| b == 0) {
            let arg = String::from_utf8_lossy(arg);
            if let Some(local) = arg.strip_suffix(&suffix)
                && let Ok(local) = local.parse()
            {
                return Some(local);
            }
        }
    }
    None
}

fn http_get(port: u16, path: &str) -> Option<String> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(s, "GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").ok()?;
    let mut body = String::new();
    s.read_to_string(&mut body).ok()?;
    Some(body)
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_remote_port_is_tunnelled_and_mcp_reaches_the_host() {
    let e = E2e::new("remote-ports");
    let Some(_host) = Host::start(&e) else { return };
    let r = e.root.display();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    tuxflow_e2e::write(&e.path("www/marker.txt"), "served from the host\n");
    // Bound BEFORE it announces itself: the host is this machine, so the
    // port must already be taken locally when the app sees it, or the
    // app's 1:1 forward and the server race for it.
    let web = e.script(
        "web.sh",
        &format!(
            "exec python3 -c 'import http.server as h, os, sys\n\
             os.chdir(sys.argv[1])\n\
             s = h.ThreadingHTTPServer((\"127.0.0.1\", int(sys.argv[2])), h.SimpleHTTPRequestHandler)\n\
             print(\"  Local:   http://localhost:%s/\" % sys.argv[2], flush=True)\n\
             s.serve_forever()' {r}/www {port}"
        ),
    );
    // What an agent on the host does: the shim TuxFlow installed there,
    // over the reverse-forwarded socket named in its environment.
    let ask = e.script(
        "ask-mcp.sh",
        &format!(
            "init='{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":\
             {{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{{}},\
             \"clientInfo\":{{\"name\":\"e2e\",\"version\":\"0\"}}}}}}'\n\
             done_='{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}'\n\
             list='{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":\
             {{\"name\":\"list_processes\",\"arguments\":{{}}}}}}'\n\
             echo \"socket: $TUXFLOW_MCP_SOCKET\"\n\
             for i in $(seq 60); do\n\
               (printf '%s\\n' \"$init\" \"$done_\" \"$list\"; sleep 3) \
                 | timeout 10 \"$HOME/.local/bin/tuxflow-mcp\" > {r}/mcp.reply 2> {r}/mcp.err\n\
               grep -q '\"processes\"' {r}/mcp.reply && break\n\
               sleep 1\n\
             done\n\
             echo asked\n\
             exec sleep 100000"
        ),
    );
    let url = remote_project(
        &e,
        "rw",
        &format!(
            "[project]\nname = \"rw\"\n\n\
             [[process]]\nname = \"web\"\ncommand = \"{}\"\nstart_with_project = true\n\n\
             [[process]]\nname = \"ask\"\ncommand = \"{}\"\nstart_with_project = true\n",
            web.display(),
            ask.display()
        ),
    );

    let app = e.launch(&[&url]);
    let mut mcp = app.mcp("rw");
    wait_status(&mut mcp, "web", "Running");

    // The announced port is forwarded. The host IS this machine, so the
    // port is taken locally by the server itself and the forward is
    // remapped (the 1:1 path cannot be told apart from the server here) —
    // the badge and the browser get the local end.
    let local = wait_for("a forward of the web port", T, || forward_for(&e, port));
    assert_ne!(local, port);
    let body = wait_for("the page through the tunnel", T, || {
        http_get(local, "/marker.txt").filter(|b| b.contains("served from the host"))
    });
    assert!(body.starts_with("HTTP/1.0 200"), "{body}");

    // The process on the host asked the app over the forwarded socket.
    let reply = wait_for("the host-side MCP reply", T, || {
        let reply = e.read("mcp.reply");
        reply.contains("\"processes\"").then_some(reply)
    });
    assert!(
        reply.contains("\"web\"") && reply.contains("\"ask\""),
        "{reply}"
    );
    assert!(
        mcp.logs("ask").contains(".cache/tuxflow/mcp/rw.sock"),
        "TUXFLOW_MCP_SOCKET is not the host-side socket"
    );
    app.shot("tunnelled");
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_file_copied_in_a_file_manager_is_uploaded_when_pasted_into_a_remote_terminal() {
    let e = E2e::new("remote-paste");
    let Some(_host) = Host::start(&e) else { return };
    // Bytes no text route could carry intact, in a file named for this
    // sandbox so its cleanup finds the upload.
    let name = format!("{}-paste.bin", e.tag());
    let local = e.path(&format!("files/{name}"));
    let bytes = b"line one\n\x00\x01\xfe binary tail\n".to_vec();
    std::fs::create_dir_all(local.parent().unwrap()).unwrap();
    std::fs::write(&local, &bytes).unwrap();
    let local_str = local.to_str().unwrap().to_string();

    let cat = e.script("cat.sh", "echo 'cat ready'\nexec cat");
    let toml = |name: &str| {
        format!(
            "[project]\nname = \"{name}\"\n\n[[process]]\nname = \"cat\"\n\
             command = \"{}\"\nstart_with_project = true\n",
            cat.display()
        )
    };
    let url = remote_project(&e, "rpaste", &toml("rpaste"));
    let ldir = e.project("lpaste", &toml("lpaste"));

    let app = e.launch(&[&url, ldir.to_str().unwrap()]);
    let mut remote = app.mcp("rpaste");
    let mut local_mcp = app.mcp("lpaste");
    for mcp in [&mut remote, &mut local_mcp] {
        wait_status(mcp, "cat", "Running");
        wait_until("cat's banner", T, || mcp.logs("cat").contains("cat ready"));
    }

    // Ctrl+C on a file in Nemo/Nautilus: the file list, and the local
    // path as plain text too — the text is what a terminal used to paste.
    // The list is CRLF-terminated as RFC 2483 says and GTK writes it
    // (`gtk_selection_data_set_uris`, GTK 4's uri-list serializer);
    // arboard 3.6 splits on LF alone, so a reader that does not trim the
    // CR asks for a file whose name ends in one.
    let uri = format!("file://{local_str}");
    let _clipboard = e.x.own_clipboard(vec![
        ("text/uri-list", format!("{uri}\r\n").into_bytes()),
        (
            "x-special/gnome-copied-files",
            format!("copy\n{uri}").into_bytes(),
        ),
        ("UTF8_STRING", local_str.clone().into_bytes()),
        ("text/plain;charset=utf-8", local_str.clone().into_bytes()),
        ("STRING", local_str.clone().into_bytes()),
    ]);

    // Remote: the file goes to the host, and its HOST path is typed.
    app.open_project("rpaste");
    app.click(750, 400);
    app.chord("Ctrl+Shift+V");
    let uploaded = wait_for("the upload on the host", T, || {
        std::fs::read_dir("/tmp")
            .ok()?
            .flatten()
            .filter(|d| {
                d.file_name()
                    .to_string_lossy()
                    .starts_with(".tuxflow-drop-")
            })
            .map(|d| d.path().join(&name))
            .find(|p| p.is_file())
    });
    assert_eq!(
        std::fs::read(&uploaded).unwrap(),
        bytes,
        "not byte-identical"
    );
    let host_path = uploaded.to_str().unwrap().to_string();
    let shown = wait_for("the host path in the terminal", T, || {
        let logs = remote.logs("cat");
        logs.contains(&host_path).then_some(logs)
    });
    assert!(
        !shown.contains(&local_str),
        "the local path was typed into the remote terminal:\n{shown}"
    );
    app.shot("remote-pasted");

    // Local: the path is right where it is, so it is typed as is.
    app.open_project("lpaste");
    app.click(750, 400);
    app.chord("Ctrl+Shift+V");
    wait_until("the local path in the local terminal", T, || {
        local_mcp.logs("cat").contains(&local_str)
    });
    app.shot("local-pasted");
}
