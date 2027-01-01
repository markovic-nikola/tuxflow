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

/// What the phone's restricted key runs: `--serve` with the command the app
/// sends as `$SSH_ORIGINAL_COMMAND` (Remote.kt quotes every argument).
fn phone_command(args: &[&str]) -> String {
    let quoted: Vec<String> = args.iter().map(|a| format!("'{a}'")).collect();
    let original = format!("~/.local/bin/tuxflow-agents {}", quoted.join(" "));
    format!(
        "SSH_ORIGINAL_COMMAND={} \"$HOME/.local/bin/tuxflow-agents\" --serve",
        sh_quote(&original)
    )
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn phone(host: &Host, e: &E2e, args: &[&str]) -> String {
    host.ssh(e, &phone_command(args))
}

/// `--json`'s agents, once it parses.
fn agents(host: &Host, e: &E2e) -> Vec<serde_json::Value> {
    let out = phone(host, e, &["--json"]);
    let v: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|err| panic!("--json: {err}\n{out}"));
    v["agents"].as_array().cloned().unwrap_or_default()
}

fn agent<'a>(list: &'a [serde_json::Value], title: &str) -> Option<&'a serde_json::Value> {
    list.iter().find(|a| a["title"] == title)
}

/// Starts an agent as the phone does, and hangs up once its session (named
/// `session…`) is up on the host.
fn phone_start(host: &Host, e: &E2e, start: &[&str], session: &str) {
    let mut start = std::process::Command::new(e.root.join("bin/ssh"))
        .args(["-tt", "-o", "BatchMode=yes", HOST])
        .arg(phone_command(&[&["--start"], start].concat()))
        .env("TUXFLOW_E2E_SANDBOX", &e.root)
        // The terminal type the phone's ssh asks for; tmux will not attach
        // to one without it.
        .env("TERM", "xterm-256color")
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create(e.artifacts.join("phone-start.log")).unwrap())
        .stderr(std::fs::File::create(e.artifacts.join("phone-start.err")).unwrap())
        .spawn()
        .unwrap();
    wait_until("the phone's session on the host", T, || {
        host.tmux(&["ls", "-F", "#{session_name}"])
            .is_some_and(|s| s.lines().any(|l| l.starts_with(session)))
    });
    let _ = start.kill();
    let _ = start.wait();
}

/// A project's card as projects.toml has it (where its key is written).
fn card_open(e: &E2e, key: &str, open: bool) -> bool {
    std::fs::read_to_string(e.config.join("tuxflow/projects.toml"))
        .is_ok_and(|s| s.contains(&format!("\"{key}\" = {open}")))
}

/// A 16x16 PNG of one colour: a project icon for the desktop to render.
fn png_square(path: &std::path::Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut enc = png::Encoder::new(std::fs::File::create(path).unwrap(), 16, 16);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().unwrap();
    w.write_image_data(&[200, 80, 40].repeat(16 * 16)).unwrap();
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn the_phone_picker_lists_starts_and_answers_the_desktops_agents() {
    let e = E2e::new("phone-picker");
    let Some(host) = Host::start(&e) else { return };
    // An agent that answers each line it is sent, keeps a session file as
    // Claude does, and hands a `hook:` line to the installed hook.
    let agent_sh = e.script(
        "agent.sh",
        "mkdir -p ~/.claude/sessions\nme=~/.claude/sessions/$$.json\necho 'agent ready'\n\
         while IFS= read -r line; do\ncase $line in\n\
         hook:*) echo '{\"status\":\"shell\"}' > \"$me\"\n\
         printf '%s' \"${line#hook:}\" | \
         python3 ~/.cache/tuxflow/claude-plugin/hooks/tuxflow-event.py ;;\n\
         stopped) echo '{\"status\":\"idle\"}' > \"$me\" ;;\nesac\n\
         echo \"got: $line\"; done",
    );
    let idle = e.script("idle.sh", "exec sleep 100000");
    let first = remote_project(
        &e,
        "pa",
        &format!(
            "[project]\nname = \"pa\"\n\n\
             [[process]]\nname = \"helper\"\ncommand = \"{}\"\ncategory = \"agent\"\n\n\
             [[process]]\nname = \"srv\"\ncommand = \"{}\"\n",
            agent_sh.display(),
            idle.display()
        ),
    );
    let second = remote_project(
        &e,
        "pb",
        &format!(
            "[project]\nname = \"pb\"\n\n\
             [[process]]\nname = \"bot\"\ncommand = \"{}\"\ncategory = \"agent\"\n",
            agent_sh.display()
        ),
    );
    // The sidebar's order, and an icon picked on the host for the first.
    let logo = e.root.join("remote/pa/logo.png");
    png_square(&logo);
    tuxflow_e2e::write(
        &e.config.join("tuxflow/projects.toml"),
        &format!(
            "directories = [\"{first}\", \"{second}\"]\n\n[icons]\n\"{first}\" = \"ssh://{HOST}{}\"\n\n\
             [expanded]\n\"{first}\" = false\n\"{second}\" = true\n",
            logo.display()
        ),
    );
    e.settings("[sidebar]\nsingle_project_expand = false\n");

    let bin = tuxflow_e2e::workspace().join("target/release/tuxflow-host");
    let app = e.launch_with(&[], &[("TUXFLOW_HOST_BIN", bin.to_str().unwrap())]);
    let mut mcp = app.mcp("pa");
    let _ = app.mcp("pb");

    // Every agent the desktop knows, and nothing else, in sidebar order,
    // the first with the icon the desktop rendered.
    let list = wait_for("both agents, ranked, with the icon", T, || {
        let list = agents(&host, &e);
        let ready = list.len() == 2
            && list.iter().all(|a| a["rank"].is_number())
            && agent(&list, "helper").is_some_and(|a| a["icon"].is_string());
        ready.then_some(list)
    });
    assert!(
        agent(&list, "srv").is_none(),
        "a command was listed: {list:?}"
    );
    let helper = agent(&list, "helper").unwrap().clone();
    let bot = agent(&list, "bot").unwrap();
    assert_eq!(helper["project"], "pa");
    assert_eq!(helper["running"], false);
    assert_eq!(helper["rank"], 0, "{list:?}");
    assert_eq!(bot["rank"], 1, "{list:?}");
    assert!(bot.get("icon").is_none(), "pb has no icon: {bot}");

    // The icon's bytes are a PNG, asked for by the project's directory
    // among the launch lists, as the phone does (`"icon"` is its hash, to
    // tell when to ask again).
    let file = helper["file"].as_str().unwrap().to_string();
    let launch_dir = file.split('/').next().unwrap();
    let magic = host.ssh(
        &e,
        &format!(
            "{} | head -c 4 | tail -c 3",
            phone_command(&["--icon", launch_dir])
        ),
    );
    assert_eq!(magic, "PNG");

    // Started from the phone: the session ▶ would use, adopted by the
    // desktop without a click.
    phone_start(&host, &e, &[&file, "new"], "tf-helper-");
    wait_status(&mut mcp, "helper", "Running");
    // Its project's closed card opened, and the other one stayed open.
    wait_until("the started project's card open", T, || {
        card_open(&e, &first, true) && card_open(&e, &second, true)
    });
    let id = wait_for("the agent running in --json", T, || {
        let list = agents(&host, &e);
        let a = agent(&list, "helper")?;
        (a["running"] == true).then(|| a["id"].as_str().unwrap().to_string())
    });

    // A quick reply reaches the agent, and the desktop's terminal shows it.
    host.ssh(
        &e,
        &format!(
            "printf 'hello from the phone' | {}",
            phone_command(&["--send", &id, "text"])
        ),
    );
    wait_until("the reply in the desktop's terminal", T, || {
        mcp.logs("helper").contains("got: hello from the phone")
    });
    let peek = phone(&host, &e, &["--peek", &id, "5"]);
    assert!(peek.contains("got: hello from the phone"), "{peek}");
    app.shot("adopted");

    // How its turn ended, by its own hook: on the phone, kept on the host,
    // and on the desktop, a ring around the row's dot.
    const SIDEBAR: (u32, u32, u32, u32) = (0, 0, 290, 700);
    let settled = |what: &str| {
        wait_for(what, T, || {
            let before = app.capture();
            std::thread::sleep(Duration::from_millis(1500));
            let now = app.capture();
            (!now.differs(&before, SIDEBAR)).then_some(now)
        })
    };
    let say = |text: &str| {
        host.ssh(
            &e,
            &format!(
                "printf %s {} | {}",
                sh_quote(text),
                phone_command(&["--send", &id, "text"])
            ),
        )
    };
    let turn = || agent(&agents(&host, &e), "helper").map(|a| a["turn"].clone());
    let rest = settled("a quiet sidebar");
    say(
        r#"hook:{"hook_event_name":"Stop","background_tasks":[{"type":"shell","status":"running","command":"make"}]}"#,
    );
    let running = serde_json::json!({"state": "finished", "running": "1 shell still running"});
    wait_until("the turn on the phone", T, || {
        turn() == Some(running.clone())
    });
    wait_until("the ring on the desktop", T, || {
        settled("a quiet sidebar again").differs(&rest, SIDEBAR)
    });
    app.shot("background-ring");
    // Stopped from Claude's /tasks: no hook, only its session file says so.
    say("stopped");
    let finished = serde_json::json!({"state": "finished"});
    wait_until("nothing left running on the phone", T, || {
        turn() == Some(finished.clone())
    });
    wait_until("the plain dot again", Duration::from_secs(60), || {
        !app.capture().differs(&rest, SIDEBAR)
    });
    app.shot("ring-gone");
}

/// A task on the phone, its project's agent stopped: started from the task's
/// sheet, the agent gets the host's text for it as its first message, and
/// the desktop adopts it. While it runs a second start is refused.
#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_task_on_the_phone_starts_its_projects_stopped_agent() {
    let e = E2e::new("phone-task");
    let Some(host) = Host::start(&e) else { return };
    let r = e.root.display();
    // Named claude: which agents take a first message goes by the program.
    let agent_sh = e.script(
        "claude",
        &format!("printf '%s\\0' \"$@\" > {r}/claude.args\necho 'agent ready'\nexec sleep 600"),
    );
    let url = remote_project(
        &e,
        "pt",
        &format!(
            "[project]\nname = \"pt\"\n\n\
             [[process]]\nname = \"helper\"\ncommand = \"{} --model opus\"\ncategory = \"agent\"\n",
            agent_sh.display()
        ),
    );
    tuxflow_e2e::write(
        &e.config.join("tuxflow/schedule.toml"),
        &format!(
            "[tasks.seeded]\nproject = \"{url}\"\ntitle = \"Fix the 'login' bug; $(touch {r}/pwned)\"\n\
             notes = \"first `line`\\nsecond \\\"line\\\"\"\ndate = \"2030-01-15\"\n"
        ),
    );
    let bin = tuxflow_e2e::workspace().join("target/release/tuxflow-host");
    let app = e.launch_with(&[&url], &[("TUXFLOW_HOST_BIN", bin.to_str().unwrap())]);
    let mut mcp = app.mcp("pt");

    let prompt = wait_for("the task on the phone", T, || {
        let state = host.ssh(
            &e,
            &format!("{} 2>/dev/null || true", phone_command(&["--state"])),
        );
        let state: serde_json::Value = serde_json::from_str(&state).ok()?;
        state["prompts"]["seeded"].as_str().map(String::from)
    });
    let file = wait_for("an agent the phone can start on it", T, || {
        let list = agents(&host, &e);
        let a = agent(&list, "helper")?;
        (a["task"] == true && a["running"] == false).then(|| a["file"].as_str().unwrap().into())
    });
    let file: String = file;

    phone_start(&host, &e, &[&file, "task", "seeded"], "tf-helper-");
    wait_until("the task as the agent's first argument", T, || {
        let args = e.read("claude.args");
        let args: Vec<&str> = args.split('\0').collect();
        args.len() > 3 && args[0] == prompt && args[1..3] == ["--model", "opus"]
    });
    assert!(!e.path("pwned").exists(), "the task's text was run");
    wait_status(&mut mcp, "helper", "Running");
    app.shot("adopted");

    let again = host.ssh(
        &e,
        &format!(
            "{} 2>&1 || true",
            phone_command(&["--start", &file, "task", "seeded"])
        ),
    );
    assert!(again.contains("running already"), "{again}");
}

/// The desktop is closed, the phone starts an agent, the desktop opens: the
/// project's closed card opens. One whose agent was already running when the
/// desktop closed stays as the user left it.
#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn an_agent_started_from_the_phone_opens_its_project_at_the_next_launch() {
    let e = E2e::new("phone-launch");
    let Some(host) = Host::start(&e) else { return };
    let agent_sh = e.script("agent.sh", "echo ready; exec sleep 100000");
    let project = |name: &str, agent: &str| {
        remote_project(
            &e,
            name,
            &format!(
                "[project]\nname = \"{name}\"\n\n\
                 [[process]]\nname = \"{agent}\"\ncommand = \"{}\"\ncategory = \"agent\"\n",
                agent_sh.display()
            ),
        )
    };
    let (first, second) = (project("pa", "helper"), project("pb", "bot"));
    tuxflow_e2e::write(
        &e.config.join("tuxflow/projects.toml"),
        &format!(
            "directories = [\"{first}\", \"{second}\"]\n\n\
             [expanded]\n\"{first}\" = false\n\"{second}\" = false\n"
        ),
    );
    e.settings("[sidebar]\nsingle_project_expand = false\n");

    let mut app = e.launch(&[]);
    let mut mcp = app.mcp("pb");
    mcp.tool("start_process", serde_json::json!({"process_name": "bot"}))
        .unwrap();
    wait_status(&mut mcp, "bot", "Running");
    let file = wait_for("the agent in the launch list", T, || {
        let list = agents(&host, &e);
        Some(agent(&list, "helper")?["file"].as_str()?.to_string())
    });
    // Sessions are dated in whole seconds: keep each start clear of the
    // moment the app closes.
    std::thread::sleep(Duration::from_secs(3));
    assert!(app.close().success());
    drop(app);
    std::thread::sleep(Duration::from_secs(3));
    phone_start(&host, &e, &[&file, "new"], "tf-helper-");
    assert!(card_open(&e, &first, false), "opened with no app running");

    let app = e.launch(&[]);
    wait_status(&mut app.mcp("pa"), "helper", "Running");
    wait_status(&mut app.mcp("pb"), "bot", "Running");
    wait_until("the started project's card open", T, || {
        card_open(&e, &first, true)
    });
    app.shot("relaunched");
    assert!(
        card_open(&e, &second, false),
        "a card the user closed was opened"
    );
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn files_dropped_on_a_terminal_are_uploaded_to_the_host_or_typed_locally() {
    let e = E2e::new("file-drop");
    let Some(_host) = Host::start(&e) else { return };
    let name = format!("{}-drop.txt", e.tag());
    let local = e.path(&format!("files/{name}"));
    tuxflow_e2e::write(&local, "dropped bytes\n");
    let local_str = local.to_str().unwrap().to_string();
    let cat = e.script("cat.sh", "echo 'cat ready'\nexec cat");
    let toml = |name: &str| {
        format!(
            "[project]\nname = \"{name}\"\n\n[[process]]\nname = \"cat\"\n\
             command = \"{}\"\nstart_with_project = true\n",
            cat.display()
        )
    };
    let url = remote_project(&e, "rdrop", &toml("rdrop"));
    let ldir = e.project("ldrop", &toml("ldrop"));

    let app = e.launch(&[&url, ldir.to_str().unwrap()]);
    let mut remote = app.mcp("rdrop");
    let mut local_mcp = app.mcp("ldrop");
    for mcp in [&mut remote, &mut local_mcp] {
        wait_status(mcp, "cat", "Running");
        wait_until("cat's banner", T, || mcp.logs("cat").contains("cat ready"));
    }

    // Remote: uploaded under its own name, and the HOST path typed.
    app.open_project("rdrop");
    app.drop_files(750, 400, &[&local]);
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
            // The name is there before the bytes are.
            .find(|p| std::fs::read_to_string(p).is_ok_and(|s| s == "dropped bytes\n"))
    });
    let host_path = uploaded.to_str().unwrap().to_string();
    wait_until("the host path in the remote terminal", T, || {
        remote.logs("cat").contains(&host_path)
    });
    assert!(!remote.logs("cat").contains(&local_str));
    app.shot("remote-dropped");

    // Local: the path as it is.
    app.open_project("ldrop");
    app.drop_files(750, 400, &[&local]);
    wait_until("the local path in the local terminal", T, || {
        local_mcp.logs("cat").contains(&local_str)
    });
    app.shot("local-dropped");
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn the_mic_bridge_streams_this_machines_recorder_to_the_host_while_the_app_runs() {
    let e = E2e::new("mic-bridge");
    let Some(host) = Host::start(&e) else { return };
    e.settings("[tools]\nremote_microphone = true\n");
    let r = e.root.display();
    // This machine's "microphone": what the app's listener spawns per
    // connection, found first on its PATH.
    e.script(
        "arecord",
        &format!(
            "echo \"$*\" > {r}/arecord.args\nwhile :; do printf TFMIC || exit; sleep 0.05; done"
        ),
    );
    // What Claude Code does on the host: the arecord it finds there, which
    // is the app's shim (the host's PATH does not reach this machine's).
    let rec = e.script(
        "rec.sh",
        &format!(
            "for i in $(seq 40); do\n\
               \"$HOME/.local/bin/arecord\" -f S16_LE -r 16000 -c 1 -t raw -q - 2>{r}/rec.err \
                 | head -c 20 > {r}/mic.got\n\
               [ -s {r}/mic.got ] && break\n\
               sleep 0.5\n\
             done\n\
             echo recorded\n\
             exec sleep 100000"
        ),
    );
    let url = remote_project(
        &e,
        "rmic",
        &format!(
            "[project]\nname = \"rmic\"\n\n[[process]]\nname = \"rec\"\n\
             command = \"{}\"\nstart_with_project = true\n",
            rec.display()
        ),
    );

    let mut app = e.launch(&[&url]);
    let mut mcp = app.mcp("rmic");
    wait_status(&mut mcp, "rec", "Running");
    wait_until("the recording", T, || mcp.logs("rec").contains("recorded"));
    assert_eq!(
        e.read("mic.got"),
        "TFMIC".repeat(4),
        "the host did not hear this machine's recorder: {}",
        e.read("rec.err")
    );
    assert_eq!(
        e.read("arecord.args").trim(),
        "-f S16_LE -r 16000 -c 1 -t raw -q -"
    );
    let shim = std::fs::read_to_string(host.home.join(".local/bin/arecord")).unwrap();
    assert!(shim.contains("TuxFlow microphone shim"), "{shim}");

    // Quitting takes the microphone away: the host's process outlives the
    // app, the bridge must not.
    assert!(app.close().success());
    drop(app);
    let heard = host.ssh(
        &e,
        "\"$HOME/.local/bin/arecord\" -q - 2>/dev/null | head -c 5 | wc -c",
    );
    assert_eq!(heard, "0", "the host still records after the app quit");
}

/// A remote project's tasks live on its host (design/host-owned-state.md):
/// the app installs `tuxflow-host` there and starts the host's file from
/// the tasks this desktop had, sends its own changes there instead of to
/// `schedule.toml`, shows them to the phone's restricted key, picks up the
/// phone's change, and after a relaunch reads the host, not its own old
/// copy.
#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_remote_projects_tasks_live_on_its_host() {
    let e = E2e::new("host-tasks");
    let Some(host) = Host::start(&e) else { return };
    let url = remote_project(&e, "ht", "[project]\nname = \"ht\"\n");
    let dir = url
        .strip_prefix(&format!("ssh://{HOST}"))
        .unwrap()
        .to_string();
    let schedule = e.config.join("tuxflow/schedule.toml");
    tuxflow_e2e::write(
        &schedule,
        &format!(
            "[tasks.seeded]\nproject = \"{url}\"\ntitle = \"Renew the cert\"\n\
             date = \"2030-01-15\"\n"
        ),
    );
    let bin = tuxflow_e2e::workspace().join("target/release/tuxflow-host");
    let env = [("TUXFLOW_HOST_BIN", bin.to_str().unwrap())];
    let state = e.root.join("rh/.local/share/tuxflow/host.toml");
    let host_file = || std::fs::read_to_string(&state).unwrap_or_default();

    let mut app = e.launch_with(&[&url], &env);
    // Installed, and the host's file started from this desktop's task,
    // filed by directory.
    wait_until("the host's own file", T, || {
        host_file().contains("Renew the cert")
    });
    assert!(
        host_file().contains(&format!("project = \"{dir}\"")),
        "{}",
        host_file()
    );
    assert_eq!(
        host.ssh(
            &e,
            "test -x \"$HOME/.local/bin/tuxflow-host\" && echo installed"
        ),
        "installed"
    );

    // A change made here goes to the host, not to schedule.toml.
    let mut mcp = app.mcp("ht");
    mcp.tool(
        "add_task",
        serde_json::json!({"title": "Rotate the keys", "date": "2030-01-20"}),
    )
    .expect("add_task");
    wait_until("the new task on the host", T, || {
        host_file().contains("Rotate the keys")
    });
    assert!(
        !std::fs::read_to_string(&schedule)
            .unwrap_or_default()
            .contains("Rotate the keys")
    );

    // The phone, through its restricted key: the picker offers tasks and
    // reads them with the prompt handing one to an agent would type…
    wait_until("the picker on the host", T, || {
        host.ssh(
            &e,
            "test -x \"$HOME/.local/bin/tuxflow-agents\" && echo yes",
        ) == "yes"
    });
    let list: serde_json::Value = serde_json::from_str(&phone(&host, &e, &["--json"])).unwrap();
    assert!(
        list["can"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("tasks")),
        "{list}"
    );
    let state: serde_json::Value = serde_json::from_str(&phone(&host, &e, &["--state"])).unwrap();
    assert_eq!(state["state"]["tasks"]["seeded"]["title"], "Renew the cert");
    assert!(
        state["prompts"]["seeded"]
            .as_str()
            .is_some_and(|p| p.contains("complete_task")),
        "{state}"
    );
    // …and ticks the seeded task off; the app sees it at its next look
    // (the schedule tick, 30 s).
    host.ssh(
        &e,
        &format!(
            "printf '{{\"ops\":[{{\"op\":\"set_done\",\"id\":\"seeded\",\"done\":\"%s\"}}]}}' \
             \"$(date +%F)\" | {}",
            phone_command(&["--apply"])
        ),
    );
    let done = |mcp: &mut Mcp| {
        let list = mcp
            .tool("list_tasks", serde_json::json!({"include_done": true}))
            .unwrap_or_default();
        list["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|t| t["id"] == "seeded" && t["done"] == true)
    };
    wait_until(
        "the host's change in the app",
        Duration::from_secs(75),
        || done(&mut mcp),
    );
    // The desktop's own copy is gone, the file as it was kept aside.
    let kept = |path: &std::path::Path| std::fs::read_to_string(path).unwrap_or_default();
    assert!(!kept(&schedule).contains("seeded"), "{}", kept(&schedule));
    let aside = e
        .state
        .join(format!("tuxflow/before-host-move/{HOST}/schedule.toml"));
    assert!(kept(&aside).contains("Renew the cert"), "{}", kept(&aside));

    // After a relaunch the tasks are the host's.
    assert!(app.close().success());
    drop(app);
    let app = e.launch_with(&[], &env);
    let mut mcp = app.mcp("ht");
    wait_until("the host's tasks after a relaunch", T, || done(&mut mcp));
    let list = mcp
        .tool("list_tasks", serde_json::json!({}))
        .expect("list_tasks");
    assert!(list.to_string().contains("Rotate the keys"), "{list}");
}

/// Phase 4 of design/host-owned-state.md: a remote project's definition is
/// the host's. This desktop's existing definitions are imported, a change
/// made on the host is what the next load uses, and which projects a host
/// has is the host's to say — added or removed there, the sidebar follows.
#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_remote_projects_definition_lives_on_its_host() {
    let e = E2e::new("host-projects");
    let Some(host) = Host::start(&e) else { return };
    let url = remote_project(&e, "hp", "[project]\nname = \"hp\"\n");
    let dir = url
        .strip_prefix(&format!("ssh://{HOST}"))
        .unwrap()
        .to_string();
    let projects = e.config.join("tuxflow/projects.toml");
    tuxflow_e2e::write(
        &projects,
        &format!(
            "directories = [\"{url}\"]\n\n[[custom_commands.\"{url}\"]]\n\
             name = \"seeded\"\ncommand = \"sleep 600\"\n"
        ),
    );
    let bin = tuxflow_e2e::workspace().join("target/release/tuxflow-host");
    let env = [("TUXFLOW_HOST_BIN", bin.to_str().unwrap())];
    let state = e.root.join("rh/.local/share/tuxflow/host.toml");
    let host_file = || std::fs::read_to_string(&state).unwrap_or_default();
    let directories =
        || tuxflow_model::config::projects::SavedProjects::load_from(&projects).directories;
    let host_apply = |ops: &str| {
        host.ssh(
            &e,
            &format!(
                "printf '%s' {} | \"$HOME/.local/bin/tuxflow-host\" apply >/dev/null && echo ok",
                sh_quote(&format!("{{\"ops\":[{ops}]}}"))
            ),
        )
    };

    let mut app = e.launch_with(&[], &env);
    // The command this desktop defined is the host's now, filed by directory.
    wait_until("the definition on the host", T, || {
        host_file().contains("projects_imported = true") && host_file().contains("seeded")
    });
    assert!(
        host_file().contains(&format!("projects.\"{dir}\"")),
        "{}",
        host_file()
    );

    // Another client adds a command there; the next load has it.
    assert_eq!(
        host_apply(&format!(
            "{{\"op\":\"put_command\",\"dir\":\"{dir}\",\
             \"command\":{{\"name\":\"extra\",\"command\":\"sleep 601\"}}}}"
        )),
        "ok"
    );
    // A project added on the host joins the sidebar at the next look (the
    // schedule tick, 30 s) …
    let other = remote_project(&e, "hq", "[project]\nname = \"hq\"\n");
    let other_dir = other
        .strip_prefix(&format!("ssh://{HOST}"))
        .unwrap()
        .to_string();
    assert_eq!(
        host_apply(&format!(
            "{{\"op\":\"add_project\",\"dir\":\"{other_dir}\"}}"
        )),
        "ok"
    );
    wait_until(
        "the host's new project here",
        Duration::from_secs(75),
        || directories().contains(&other),
    );
    let _ = app.mcp("hq");
    // … and one removed there leaves it.
    assert_eq!(
        host_apply(&format!(
            "{{\"op\":\"remove_project\",\"dir\":\"{other_dir}\"}}"
        )),
        "ok"
    );
    wait_until(
        "the removed project gone here",
        Duration::from_secs(75),
        || !directories().contains(&other),
    );
    assert!(directories().contains(&url));

    // This file's own copy of the definition left it once the host had it.
    let saved = || std::fs::read_to_string(&projects).unwrap_or_default();
    assert!(!saved().contains("seeded"), "{}", saved());

    // After a relaunch the project loads with the host's definition — also
    // on a desktop with no cached copy of it, whose synced file no longer
    // has one to load by.
    assert!(app.close().success());
    std::fs::remove_dir_all(e.state.join("tuxflow/hosts")).unwrap();
    drop(app);
    let app = e.launch_with(&[], &env);
    let mut mcp = app.mcp("hp");
    wait_until("the host's command in the app", T, || {
        mcp.status("extra").is_some()
    });
    assert!(mcp.status("seeded").is_some());
    assert!(!saved().contains("extra"), "{}", saved());
}
