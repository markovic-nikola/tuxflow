//! Local-project scenarios: what a user does with the keyboard, checked
//! against what the app reports over MCP and what the fixtures wrote.
//! Run through `scripts/e2e.sh` (every test here is #[ignore]).

use std::time::Duration;

use serde_json::json;
use tuxflow_e2e::{App, E2e, Mcp, wait_for, wait_until};

const T: Duration = Duration::from_secs(20);

/// The status bar's band, right of the sidebar (window 1200x800 at 0,0).
const STATUS_BAR: (u32, u32, u32, u32) = (300, 772, 900, 26);
/// `pal().git_added` in the dark scheme: the changes chip's `+N`, the
/// sync chip's `↑N`.
const GIT_ADDED: [u8; 3] = [115, 201, 145];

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
    wait_until("flaky's second run", T, || {
        e.read("flaky.count").trim() == "2"
    });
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
    // It prints after counting itself: ended in between, a run would leave
    // nothing in the terminal.
    wait_until("the first run's line", T, || {
        mcp.logs("ticker").contains("ticker run 1")
    });
    let first_pid = e.read("ticker.pid");
    assert!(alive(&first_pid), "ticker's pid {first_pid} is not alive");

    app.chord("Ctrl+Alt+S");
    wait_status(&mut mcp, "ticker", "Stopped");
    wait_until("the first run's process to exit", T, || !alive(&first_pid));

    app.chord("Ctrl+Alt+S");
    wait_status(&mut mcp, "ticker", "Running");
    wait_until("second run", T, || e.read("ticker.count").trim() == "2");
    wait_until("the second run's line", T, || {
        mcp.logs("ticker").contains("ticker run 2")
    });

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

/// A process named `shown` in the scenarios about the view staying put:
/// it writes down every line typed into it.
fn shown_script(e: &E2e) -> std::path::PathBuf {
    let r = e.root.display();
    e.script(
        "shown.sh",
        &format!("while read -r line; do echo \"$line\" >> {r}/typed; done"),
    )
}

/// `shown` is still selected, and typing `text` reaches it: the keyboard
/// focus stayed too.
fn assert_still_shown(e: &E2e, app: &App, text: &str) {
    app.settle();
    assert!(app.title().ends_with(": shown"), "now on {}", app.title());
    app.type_text(&format!("{text}\n"));
    wait_until(&format!("{text} typed into shown"), T, || {
        e.read("typed").lines().any(|l| l == text)
    });
}

/// An agent's start or restart, and the auto-restart that may follow it,
/// leave the user on the process they are looking at.
#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_process_started_over_mcp_does_not_take_the_view() {
    let e = E2e::new("mcp-start");
    let r = e.root.display();
    let shown = shown_script(&e);
    // Crashes on its second run only: started, restarted, auto-restarted.
    let deploy = e.script(
        "deploy.sh",
        &format!(
            "n=$(( $(cat {r}/deploy.count 2>/dev/null || echo 0) + 1 ))\n\
             echo $n > {r}/deploy.count\n\
             echo \"deploy run $n\"\n\
             [ $n -eq 2 ] && exit 3\n\
             exec sleep 100000"
        ),
    );
    let dir = e.project(
        "view",
        &format!(
            "[project]\nname = \"view\"\n\n\
             [[process]]\nname = \"shown\"\ncommand = \"{}\"\n\n\
             [[process]]\nname = \"deploy\"\ncommand = \"{}\"\nauto_restart = true\n",
            shown.display(),
            deploy.display()
        ),
    );
    let app = e.launch(&[dir.to_str().unwrap()]);
    let mut mcp = app.mcp("view");
    app.select("shown");
    app.chord("Ctrl+Alt+S");
    wait_status(&mut mcp, "shown", "Running");

    assert_still_shown(&e, &app, "before");

    mcp.tool("start_process", json!({"process_name": "deploy"}))
        .unwrap();
    wait_until("deploy's first run", T, || {
        e.read("deploy.count").trim() == "1"
    });
    wait_status(&mut mcp, "deploy", "Running");
    assert_still_shown(&e, &app, "started");

    mcp.tool("restart_process", json!({"process_name": "deploy"}))
        .unwrap();
    wait_until("deploy's auto-restart", T, || {
        e.read("deploy.count").trim() == "3"
    });
    wait_status(&mut mcp, "deploy", "Running");
    assert_still_shown(&e, &app, "restarted");
    app.shot("still-on-shown");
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

/// A task started from the schedule opens its project's card: the agent it
/// went to is what the user looks for next, and a closed card hides it.
#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_task_handed_to_an_agent_opens_its_project() {
    const PANE: (u32, u32, u32, u32) = (300, 0, 900, 770);
    // The agenda's one row, and "Start with task" on its card.
    const TASK: (i16, i16) = (740, 146);
    const START: (i16, i16) = (896, 600);
    const SECOND: (i16, i16) = (740, 180);
    const ADD_AGENT: (i16, i16) = (896, 600);
    let e = E2e::new("task-opens-project");
    let r = e.root.display();
    // Named claude, so the task goes on its command line.
    let agent = e.script(
        "claude",
        &format!("printf '%s\\n' \"$@\" > {r}/claude.args\necho 'agent ready'\nexec sleep 600"),
    );
    let front = e.project(
        "front",
        "[project]\nname = \"front\"\n\n[[process]]\nname = \"p\"\ncommand = \"sleep 600\"\n",
    );
    let back = e.project(
        "back",
        &format!(
            "[project]\nname = \"back\"\n\n[[process]]\nname = \"helper\"\n\
             command = \"{}\"\ncategory = \"agent\"\n",
            agent.display()
        ),
    );
    let (front, back) = (front.display(), back.display());
    let projects = e.config.join("tuxflow/projects.toml");
    tuxflow_e2e::write(
        &projects,
        &format!(
            "directories = [\"{front}\", \"{back}\"]\n\n\
             [expanded]\n\"{front}\" = false\n\"{back}\" = false\n"
        ),
    );
    tuxflow_e2e::write(
        &e.config.join("tuxflow/schedule.toml"),
        &format!(
            "[tasks.seeded]\nproject = \"{back}\"\ntitle = \"Renew the cert\"\n\
             date = \"2030-01-15\"\n\n\
             [tasks.second]\nproject = \"{front}\"\ntitle = \"Order paper\"\n\
             date = \"2030-02-15\"\n"
        ),
    );
    let app = e.launch(&[]);
    let mut mcp = app.mcp("back");
    app.open_project("front");
    app.until_changed(PANE, "the schedule", || app.chord("Ctrl+Shift+D"));
    app.shot("schedule");
    app.until_changed(PANE, "the task's card", || app.click(TASK.0, TASK.1));
    app.shot("task-card");
    app.click(START.0, START.1);
    wait_status(&mut mcp, "helper", "Running");
    wait_until("the task on the agent's command line", T, || {
        e.read("claude.args").contains("Renew the cert")
    });
    app.shot("started");
    assert!(app.title().starts_with("TuxFlow - back"), "{}", app.title());
    let saved = std::fs::read_to_string(&projects).unwrap();
    assert!(saved.contains(&format!("\"{back}\" = true")), "{saved}");
    assert!(saved.contains(&format!("\"{front}\" = false")), "{saved}");

    // A project without an agent: the form adds one and starts it on the
    // task, and its card opens the same way.
    let mut mcp = app.mcp("front");
    app.until_changed(PANE, "the schedule", || app.chord("Ctrl+Shift+D"));
    app.shot("schedule-again");
    app.until_changed(PANE, "the second task's card", || {
        app.click(SECOND.0, SECOND.1)
    });
    app.shot("no-agent-card");
    app.until_changed(PANE, "the agent form", || {
        app.click(ADD_AGENT.0, ADD_AGENT.1)
    });
    // The Claude Code preset, then Add & Start.
    app.until_changed(PANE, "the preset filled in", || app.click(590, 203));
    app.shot("agent-form");
    app.click(590, 626);
    wait_status(&mut mcp, "claude", "Running");
    wait_until("the second task on its command line", T, || {
        e.read("claude.args").contains("Order paper")
    });
    app.shot("added");
    let saved = std::fs::read_to_string(&projects).unwrap();
    assert!(saved.contains(&format!("\"{front}\" = true")), "{saved}");
}

/// Claude's `Stop` hook with a background task still running turns the
/// agent's dot into the "waiting" ring; the turn that task starts when it
/// ends (`UserPromptSubmit`) brings the plain dot back.
#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn an_agent_waiting_on_background_work_wears_the_ring() {
    background_ring("background-ring", &[]);
}

// The sidebar's lights are canvas shapes, which stock iced loses on both of
// its fallbacks from Vulkan (vendor/VENDOR.md).
#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn the_background_work_ring_draws_on_opengl() {
    background_ring("background-ring-gl", &[("WGPU_BACKEND", "gl")]);
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn the_background_work_ring_draws_on_tiny_skia() {
    background_ring(
        "background-ring-tiny-skia",
        &[("ICED_BACKEND", "tiny-skia")],
    );
}

fn background_ring(artifacts: &str, renderer: &[(&str, &str)]) {
    // The sidebar, clear of the status bar under it.
    const SIDEBAR: (u32, u32, u32, u32) = (0, 0, 290, 700);
    // The one row's dot, and the accent it wears.
    const DOT: (u32, u32, u32, u32) = (24, 122, 16, 18);
    const LOCAL_ACCENT: [u8; 3] = [115, 201, 145];
    let e = E2e::new(artifacts);
    let agent = e.script("fake-agent.sh", "echo 'agent ready'\nexec sleep 600");
    let dir = e.project(
        "ring",
        &format!(
            "[project]\nname = \"ring\"\n\n[[process]]\nname = \"helper\"\n\
             command = \"{}\"\ncategory = \"agent\"\nstart_with_project = true\n",
            agent.display()
        ),
    );
    let app = e.launch_with(&[dir.to_str().unwrap()], renderer);
    let mut mcp = app.mcp("ring");
    wait_status(&mut mcp, "helper", "Running");
    wait_until("the agent's banner", T, || {
        mcp.logs("helper").contains("agent ready")
    });
    let hook = |hook: &str| {
        let mut s = std::os::unix::net::UnixStream::connect(e.socket("ring")).unwrap();
        let line = format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"tuxflow/agent_event\",\
             \"params\":{{\"process\":\"helper\",\"hook\":{hook}}}}}\n"
        );
        std::io::Write::write_all(&mut s, line.as_bytes()).unwrap();
    };

    let rest = app.shot("rest");
    assert!(
        rest.find(DOT, LOCAL_ACCENT, 40, 8).is_some(),
        "no plain dot on the agent's row"
    );
    for (task, name) in [("monitor", "monitor-ring"), ("shell", "shell-ring")] {
        hook(&format!(
            "{{\"hook_event_name\":\"Stop\",\"background_tasks\":\
             [{{\"type\":\"{task}\",\"status\":\"running\",\"runs_command\":true}}]}}"
        ));
        wait_until(&format!("the ring for a {task}"), T, || {
            app.capture().differs(&rest, SIDEBAR)
        });
        app.shot(name);
        // The task is over; a comment watch on an artifact, which Claude
        // lists as a running monitor for hours, does not keep the ring.
        hook(
            "{\"hook_event_name\":\"Stop\",\"background_tasks\":\
             [{\"type\":\"monitor\",\"status\":\"running\",\"runs_command\":false}]}",
        );
        wait_until("the plain dot again", T, || {
            !app.capture().differs(&rest, SIDEBAR)
        });
    }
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

/// A bare origin and a clone of it holding one pushed commit (a README
/// and the project's tuxflow.toml).
fn git_project(e: &E2e) -> (std::path::PathBuf, std::path::PathBuf) {
    let origin = e.path("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    e.git(&origin, &["init", "-q", "--bare"]);
    let work = e.project(
        "gitproj",
        "[project]\nname = \"gitproj\"\n\n[[process]]\nname = \"a\"\ncommand = \"true\"\n",
    );
    std::fs::write(work.join("README"), "one\ntwo\nthree\n").unwrap();
    e.git(&work, &["init", "-q"]);
    e.git(&work, &["add", "."]);
    e.git(&work, &["commit", "-qm", "first"]);
    e.git(
        &work,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    e.git(&work, &["push", "-qu", "origin", "main"]);
    (origin, work)
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_watched_file_restarts_its_process() {
    let e = E2e::new("watcher");
    let r = e.root.display();
    let watched = e.script(
        "watched.sh",
        &format!(
            "n=$(( $(cat {r}/watched.count 2>/dev/null || echo 0) + 1 ))\n\
             echo $n > {r}/watched.count\n\
             echo \"watched run $n\"\n\
             exec sleep 100000"
        ),
    );
    let dir = e.project(
        "watch",
        &format!(
            "[project]\nname = \"watch\"\n\n[[process]]\nname = \"watched\"\n\
             command = \"{}\"\nstart_with_project = true\n\
             restart_when_changed = [\"src/*.txt\"]\n\n\
             [[process]]\nname = \"shown\"\ncommand = \"{}\"\n",
            watched.display(),
            shown_script(&e).display()
        ),
    );
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let app = e.launch(&[dir.to_str().unwrap()]);
    let mut mcp = app.mcp("watch");
    wait_status(&mut mcp, "watched", "Running");
    wait_until("first run", T, || e.read("watched.count").trim() == "1");
    app.select("shown");
    app.chord("Ctrl+Alt+S");
    wait_status(&mut mcp, "shown", "Running");
    assert_still_shown(&e, &app, "before");

    // Files the patterns do not name change nothing. A negative needs a
    // window: three debounce periods.
    std::fs::write(dir.join("notes.txt"), "x").unwrap();
    std::fs::write(dir.join("src/notes.log"), "x").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        e.read("watched.count").trim(),
        "1",
        "restarted for a file it does not watch"
    );

    std::fs::write(dir.join("src/notes.txt"), "x").unwrap();
    wait_until("a restart for src/notes.txt", T, || {
        e.read("watched.count").trim() == "2"
    });
    wait_status(&mut mcp, "watched", "Running");
    wait_until("both runs in one terminal", T, || {
        let logs = mcp.logs("watched");
        logs.contains("watched run 1") && logs.contains("watched run 2")
    });
    // The restart did not take the view from the process on screen.
    assert_still_shown(&e, &app, "after");
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_settings_change_applies_live_and_persists() {
    let e = E2e::new("settings");
    let dir = e.project(
        "set",
        "[project]\nname = \"set\"\n\n[[process]]\nname = \"a\"\ncommand = \"true\"\n",
    );
    let sidebar_luma = |img: &tuxflow_e2e::Image| img.luma(20, 400, 260, 300);
    let mut app = e.launch(&[dir.to_str().unwrap()]);
    app.mcp("set");
    let dark = sidebar_luma(&app.shot("dark"));
    assert!(dark < 60.0, "sidebar should start dark, luma {dark}");

    // Settings → Appearance → Color Scheme → Light.
    app.chord("Ctrl+,");
    app.shot("settings");
    app.click(983, 113);
    app.shot("scheme-list");
    app.click(980, 185);
    wait_until("the sidebar to turn light", T, || {
        sidebar_luma(&app.e.x.capture()) > 180.0
    });
    app.shot("light");

    // Saved at once, merged into what the file already held.
    let settings = std::fs::read_to_string(e.config.join("tuxflow/settings.toml")).unwrap();
    assert!(settings.contains("theme = \"light\""), "{settings}");
    assert!(settings.contains("sound_enabled = false"), "{settings}");

    // And the next launch starts from it.
    assert!(app.close().success());
    drop(app);
    let app = e.launch(&[]);
    wait_until("a light sidebar after relaunch", T, || {
        sidebar_luma(&app.e.x.capture()) > 180.0
    });
}

/// `pal().git_behind` in the dark scheme: the sync chip's `↓N`.
const GIT_BEHIND: [u8; 3] = [210, 153, 34];

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn git_changes_commit_and_the_sync_chip_pull_and_push() {
    let e = E2e::new("git");
    let (origin, work) = git_project(&e);
    // A teammate pushes a file of their own; here, a local edit waits.
    let mate = e.path("mate");
    e.git(
        &e.root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            mate.to_str().unwrap(),
        ],
    );
    std::fs::write(mate.join("TEAM"), "theirs\n").unwrap();
    e.git(&mate, &["add", "TEAM"]);
    e.git(&mate, &["commit", "-qm", "teammate"]);
    e.git(&mate, &["push", "-q"]);
    std::fs::write(work.join("README"), "one\ntwo changed\nthree\n").unwrap();

    let app = e.launch(&[work.to_str().unwrap()]);
    app.mcp("gitproj");

    // The launch fetch finds the teammate's commit: the chip shows ↓1.
    // Clicking it pulls (fast-forward, the local edit untouched).
    let behind = wait_for("the sync chip's ↓1", T, || {
        app.e.x.capture().find(STATUS_BAR, GIT_BEHIND, 30, 4)
    });
    app.shot("behind");
    app.click(behind.0 - 6, behind.1);
    let theirs = e.git(&origin, &["rev-parse", "main"]);
    wait_until("the pull", T, || {
        e.git(&work, &["rev-parse", "HEAD"]) == theirs
    });
    assert!(work.join("TEAM").exists());
    assert_eq!(
        e.git(&work, &["status", "--porcelain"]),
        "M README",
        "the local edit survives the pull"
    );

    // The changes chip opens Git Changes; Ctrl+Enter in the message
    // commits.
    let changes = wait_for("the changes chip", T, || {
        app.e.x.capture().find(STATUS_BAR, GIT_ADDED, 30, 4)
    });
    app.click(changes.0, changes.1);
    app.shot("git-view");
    app.click(750, 677);
    app.type_text("e2e commit");
    app.chord("Ctrl+Return");
    wait_until("the commit", T, || {
        e.git(&work, &["log", "-1", "--format=%s"]) == "e2e commit"
    });
    assert_eq!(e.git(&work, &["status", "--porcelain"]), "");

    // Now the chip shows ↑1 (the only green left in the bar); clicking
    // it pushes.
    let ahead = wait_for("the sync chip's ↑1", T, || {
        app.e.x.capture().find(STATUS_BAR, GIT_ADDED, 30, 4)
    });
    app.shot("ahead");
    app.click(ahead.0 - 6, ahead.1);
    let ours = e.git(&work, &["rev-parse", "HEAD"]);
    wait_until("the push", T, || {
        e.git(&origin, &["rev-parse", "main"]) == ours
    });
    app.shot("synced");
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_project_dragged_in_the_sidebar_keeps_its_new_place() {
    let e = E2e::new("sidebar-drag");
    let toml = |name: &str| {
        format!("[project]\nname = \"{name}\"\n\n[[process]]\nname = \"p\"\ncommand = \"true\"\n")
    };
    let one = e.project("one", &toml("one"));
    let two = e.project("two", &toml("two"));
    let (one, two) = (one.to_str().unwrap(), two.to_str().unwrap());
    let saved = e.config.join("tuxflow/projects.toml");
    tuxflow_e2e::write(&saved, &format!("directories = [\"{one}\", \"{two}\"]\n"));
    let order = || {
        let text = std::fs::read_to_string(&saved).unwrap_or_default();
        let (a, b) = (text.find(one), text.find(two));
        a.zip(b).map(|(a, b)| a < b)
    };

    let mut app = e.launch(&[]);
    app.mcp("one");
    app.mcp("two");
    app.shot("before");
    // Two expanded cards, headers at y 72 and 185 (as in the
    // single-instance screenshot): "two" by its header onto the top half
    // of "one".
    app.drag((150, 185), (150, 62));
    wait_until("two saved above one", T, || order() == Some(false));
    app.shot("after");

    // It stays there: a relaunch reads it back and keeps it.
    assert!(app.close().success());
    drop(app);
    let app = e.launch(&[]);
    app.mcp("two");
    app.shot("relaunched");
    assert_eq!(order(), Some(false));
}

/// The two top cards' titles with the sidebar's list at its top.
const FIRST_TITLE: (u32, u32, u32, u32) = (50, 60, 130, 24);
const SECOND_TITLE: (u32, u32, u32, u32) = (50, 173, 130, 24);
/// The two lowest cards' titles with the last card at the list's bottom edge.
const LAST_TITLE: (u32, u32, u32, u32) = (50, 665, 130, 24);
const ABOVE_LAST_TITLE: (u32, u32, u32, u32) = (50, 552, 130, 24);
/// A running local project's title (core `config/palette.rs`).
const LOCAL_GREEN: [u8; 3] = [0x73, 0xc9, 0x91];

#[test]
#[ignore = "drives the app under Xvfb; run by scripts/e2e.sh"]
fn a_started_project_comes_into_view_with_the_running_ones() {
    let e = E2e::new("sidebar-reveal");
    e.settings("[sidebar]\nrecent_first = true\n");
    let dirs: Vec<String> = (1..=14)
        .map(|n| {
            let toml = format!(
                "[project]\nname = \"proj{n:02}\"\n\n[[process]]\nname = \"p\"\ncommand = \"sleep 600\"\n"
            );
            let dir = e.project(&format!("proj{n:02}"), &toml);
            format!("\"{}\"", dir.display())
        })
        .collect();
    tuxflow_e2e::write(
        &e.config.join("tuxflow/projects.toml"),
        &format!("directories = [{}]\n", dirs.join(", ")),
    );
    let app = e.launch(&[]);
    let green = |at| app.e.x.capture().find(at, LOCAL_GREEN, 40, 4).is_some();
    // Starts a project with the list scrolled to its end.
    let start = |n: usize| {
        let name = format!("proj{n:02}");
        let mut mcp = app.mcp(&name);
        app.open_project(&name);
        app.wheel_down(150, 500, 30);
        app.settle();
        app.chord("Ctrl+Alt+S");
        wait_status(&mut mcp, "p", "Running");
        app.settle();
    };

    // The second one lands below the first: both show, the list at its top.
    start(12);
    start(11);
    app.shot("two-running");
    wait_until("both running projects in view", T, || {
        green(FIRST_TITLE) && green(SECOND_TITLE)
    });

    // More than fit: the started one, the last of the running ones, is
    // brought in at the bottom edge, with running ones filling the rest.
    // (As many stopped ones stay below, or it would show already.)
    for n in [10, 9, 8, 7, 6] {
        start(n);
    }
    app.shot("seven-running");
    wait_until("the started project at the bottom of the list", T, || {
        green(LAST_TITLE) && green(ABOVE_LAST_TITLE)
    });
}
