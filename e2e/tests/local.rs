//! Local-project scenarios: what a user does with the keyboard, checked
//! against what the app reports over MCP and what the fixtures wrote.
//! Run through `scripts/e2e.sh` (every test here is #[ignore]).

use std::time::Duration;

use tuxflow_e2e::{E2e, Mcp, wait_for, wait_until};

const T: Duration = Duration::from_secs(20);

fn status(mcp: &mut Mcp, process: &str) -> String {
    mcp.status(process).map(|s| s.status).unwrap_or_default()
}

fn wait_status(mcp: &mut Mcp, process: &str, want: &str) -> tuxflow_e2e::Status {
    wait_for(&format!("{process} to be {want}"), T, || {
        mcp.status(process).filter(|s| s.status == want)
    })
}

/// Whether `pid` is a live process. A zombie is not: it has exited, and
/// `/proc/<pid>` stays until its parent reaps it.
fn alive(pid: &str) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())).unwrap_or_default();
    let state = stat
        .rsplit_once(") ")
        .and_then(|(_, rest)| rest.chars().next());
    matches!(state, Some(c) if c != 'Z' && c != 'X')
}

/// A command that counts its runs, records its pid and stays up; one
/// that crashes on its first run only; one that always crashes.
fn lifecycle_project(e: &E2e) -> std::path::PathBuf {
    let r = e.root.display();
    let ticker = e.script(
        "ticker.sh",
        &format!(
            "n=$(( $(cat {r}/ticker.count 2>/dev/null || echo 0) + 1 ))\n\
             echo $$ > {r}/ticker.pid\n\
             echo $n > {r}/ticker.count\n\
             echo \"ticker run $n\"\n\
             exec sleep 100000"
        ),
    );
    let flaky = e.script(
        "flaky.sh",
        &format!(
            "n=$(( $(cat {r}/flaky.count 2>/dev/null || echo 0) + 1 ))\n\
             echo $n > {r}/flaky.count\n\
             echo \"flaky run $n\"\n\
             [ $n -eq 1 ] && exit 3\n\
             exec sleep 100000"
        ),
    );
    let dier = e.script("dier.sh", "echo 'dier says bye'\nexit 7");
    e.project(
        "life",
        &format!(
            r#"[project]
name = "life"

[[process]]
name = "ticker"
command = "{}"

[[process]]
name = "flaky"
command = "{}"
start_with_project = true
auto_restart = true

[[process]]
name = "dier"
command = "{}"
start_with_project = true
"#,
            ticker.display(),
            flaky.display(),
            dier.display()
        ),
    )
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn lifecycle_start_stop_restart_crash() {
    let e = E2e::new("lifecycle");
    let dir = lifecycle_project(&e);
    let mut app = e.launch(&[dir.to_str().unwrap()]);
    let mut mcp = app.mcp("life");

    // Auto-start: one crash is restarted, the other is left crashed.
    let flaky = wait_for("flaky restarted once and running", T, || {
        mcp.status("flaky")
            .filter(|s| s.status == "Running" && s.restart_count >= 1)
    });
    assert_eq!(flaky.restart_count, 1);
    assert_eq!(e.read("flaky.count").trim(), "2");
    wait_status(&mut mcp, "dier", "Crashed");
    assert_eq!(status(&mut mcp, "ticker"), "Stopped");
    wait_until("both flaky runs in its terminal", T, || {
        let logs = mcp.logs("flaky");
        logs.contains("flaky run 1") && logs.contains("flaky run 2")
    });
    app.shot("auto-started");

    // Auto-start left the selection elsewhere: walk to ticker and start
    // it with the chord.
    app.select("ticker");
    app.chord("Ctrl+Alt+S");
    wait_status(&mut mcp, "ticker", "Running");
    // The pid is written before the count, so a count read back names
    // its run's pid.
    wait_until("first run", T, || e.read("ticker.count").trim() == "1");
    let first_pid = e.read("ticker.pid");
    assert!(alive(&first_pid), "ticker's pid {first_pid} is not alive");

    app.chord("Ctrl+Alt+S");
    wait_status(&mut mcp, "ticker", "Stopped");
    wait_until("the first run's process to exit", T, || !alive(&first_pid));

    app.chord("Ctrl+Alt+S");
    wait_status(&mut mcp, "ticker", "Running");
    wait_until("second run", T, || e.read("ticker.count").trim() == "2");

    // Restart: a new process, the old one gone, nothing counted as a crash.
    let second_pid = e.read("ticker.pid");
    app.chord("Ctrl+Alt+R");
    wait_until("third run", T, || e.read("ticker.count").trim() == "3");
    wait_status(&mut mcp, "ticker", "Running");
    wait_until("the second run's process to exit", T, || {
        !alive(&second_pid)
    });

    // The terminal outlives its runs: every run's output is still there.
    wait_until("all three runs in one terminal", T, || {
        let logs = mcp.logs("ticker");
        (1..=3).all(|n| logs.contains(&format!("ticker run {n}")))
    });
    app.shot("three-runs");

    let status = app.close();
    assert!(status.success(), "app exited with {status}");
    // Quitting stops what the app started.
    wait_until("ticker's last run to exit with the app", T, || {
        !alive(&e.read("ticker.pid"))
    });
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn composer_delivers_a_bracketed_paste_then_enter() {
    let e = E2e::new("composer");
    e.settings("[tools]\nagent_composer = true\n");
    let r = e.root.display();
    // A raw-mode reader: what the composer writes arrives byte for byte
    // (in cooked mode the tty would eat 0x16 and edit the line).
    let agent = e.script(
        "fake-agent.sh",
        &format!("stty raw -echo\necho 'agent ready'\nexec cat > {r}/agent.bytes"),
    );
    let dir = e.project(
        "comp",
        &format!(
            "[project]\nname = \"comp\"\n\n[[process]]\nname = \"helper\"\n\
             command = \"{}\"\ncategory = \"agent\"\nstart_with_project = true\n",
            agent.display()
        ),
    );
    let app = e.launch(&[dir.to_str().unwrap()]);
    let mut mcp = app.mcp("comp");
    wait_status(&mut mcp, "helper", "Running");
    wait_until("the agent's banner", T, || {
        mcp.logs("helper").contains("agent ready")
    });

    // The composer sits along the bottom of the pane: click into it, type,
    // Enter sends.
    app.shot("composer");
    app.click(700, 746);
    app.type_text("hello composer");
    app.chord("Return");

    let bytes = wait_for("the composed message at the agent", T, || {
        let b = std::fs::read(e.path("agent.bytes")).unwrap_or_default();
        b.ends_with(b"\r").then_some(b)
    });
    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(
        text, "\x1b[200~hello composer\x1b[201~\r",
        "one bracketed paste, then Enter"
    );
    app.shot("sent");
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_second_launch_hands_its_project_to_the_running_window() {
    let e = E2e::new("single-instance");
    let one = e.project(
        "one",
        "[project]\nname = \"one\"\n\n[[process]]\nname = \"a\"\ncommand = \"true\"\n",
    );
    let two = e.project(
        "two",
        "[project]\nname = \"two\"\n\n[[process]]\nname = \"b\"\ncommand = \"true\"\n",
    );
    let app = e.launch(&[one.to_str().unwrap()]);
    app.mcp("one");
    assert!(!e.socket("two").exists());

    let (status, took, out) = e.run_cli(&[two.to_str().unwrap()], T);
    assert!(status.success(), "second launch failed: {out}");
    assert!(
        took < Duration::from_secs(10),
        "second launch took {took:?}"
    );

    // The running window opened it, and no second window appeared.
    let mut mcp = app.mcp("two");
    assert_eq!(mcp.names(), vec!["b".to_string()]);
    assert_eq!(e.x.app_windows(), 1);
    let saved = std::fs::read_to_string(e.config.join("tuxflow/projects.toml")).unwrap();
    assert!(saved.contains(two.to_str().unwrap()), "{saved}");
    app.shot("two-projects");
}
