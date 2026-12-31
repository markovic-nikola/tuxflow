//! The forms a user fills in: adding a project, adding and editing a
//! command, editing a project, adding agents and an SSH connection. Reached the way a user reaches them (the
//! Ctrl+N palette, a row's or a card's right-click menu), filled with
//! clicks and typing, and checked against what the app then runs (MCP)
//! and what it saved (projects.toml), across a relaunch.
//!
//! Click targets are the forms' fixed layout in the seeded 1200x800
//! window; menu items are found on screen (`menu_above_red`).

use std::time::Duration;

use tuxflow_e2e::sshd::Host;
use tuxflow_e2e::{App, E2e, Image, Mcp, wait_for, wait_until};

const T: Duration = Duration::from_secs(20);

fn names(mcp: &mut Mcp) -> Vec<String> {
    let mut n = mcp.names();
    n.sort();
    n
}

fn wait_names(mcp: &mut Mcp, want: &[&str]) {
    let want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
    wait_for(&format!("processes {want:?}"), T, || {
        let n = names(mcp);
        (n == want).then_some(())
    })
}

fn saved(e: &E2e) -> String {
    std::fs::read_to_string(e.config.join("tuxflow/projects.toml")).unwrap_or_default()
}

/// A Node project whose package.json offers dev, test and lint — the
/// first two pass the conservative filter, lint is held back.
fn webapp(e: &E2e) -> std::path::PathBuf {
    let dir = e.root.join("p/webapp");
    tuxflow_e2e::write(
        &dir.join("package.json"),
        r#"{"name":"webapp","scripts":{"dev":"echo dev","test":"echo test","lint":"echo lint"}}"#,
    );
    dir
}

/// Runs a "New …" row of the Ctrl+N palette (which opens on "New ").
fn palette_new(app: &App, query: &str) {
    app.until_changed(WINDOW, "the palette", || app.chord("Ctrl+N"));
    app.type_text(query);
    app.settle();
    app.until_changed(PANE, "the form", || app.chord("Return"));
}

const WINDOW: (u32, u32, u32, u32) = (0, 0, 1200, 800);

/// The pane right of the sidebar, where forms open.
const PANE: (u32, u32, u32, u32) = (310, 0, 880, 760);

/// Right-clicks (x, y) and picks the item `above` lines above the
/// menu's red destructive item, its last ("Delete Command", "Remove
/// Project"), waiting for the menu and then the form to be drawn. Lines
/// are found on screen: CI's fonts space the items differently, and a
/// fixed offset there landed on a neighbouring item. The menu must show
/// exactly `items` lines before anything is clicked: a capture that
/// counted one short (a menu still drawing, Edit Project not offered yet)
/// once sent the click to New Command three items up.
fn menu_above_red(app: &App, x: i16, y: i16, items: usize, above: usize) {
    // The menu's text column: left of it sits the sidebar row under the
    // menu's corner. The red is looked for BELOW the clicked row, whose
    // own red stop button (and a card's header buttons) would otherwise
    // pass for the menu — with CI's fonts the button sits within reach.
    let column = (x as u32 + 6, y as u32, 120, 440);
    let below = (column.0, y as u32 + 16, column.2, 424);
    let red = |shot: &Image| shot.find(below, [241, 76, 76], 40, 10);
    // Wait for the menu ITSELF, right-clicking again if it never comes:
    // on a slow runner the first click can land before the app takes it,
    // and the card's hover buttons appearing is no sign of a menu.
    let opened = (0..3).any(|_| {
        app.right_click(x, y);
        wait_for_quietly(Duration::from_secs(3), || red(&app.capture()).is_some())
    });
    assert!(opened, "no context menu at ({x}, {y})");
    app.settle();
    let mut seen = Vec::new();
    let (rx, ry, lines) = wait_for("the whole menu", Duration::from_secs(10), || {
        let shot = app.capture();
        let (rx, ry) = red(&shot)?;
        let ry = ry as u32;
        // Text, not the menu's 1-2 px top edge (or a row's under it).
        let lines: Vec<(u32, u32)> = shot
            .text_lines((column.0, column.1, column.2, ry + 12 - column.1), 120)
            .into_iter()
            .filter(|(top, bottom)| bottom - top >= 4)
            .collect();
        if lines.len() == items {
            return Some((rx, ry, lines));
        }
        if seen != lines {
            eprintln!(
                "menu at ({x}, {y}): {} lines, not {items}: {lines:?}",
                lines.len()
            );
            seen = lines;
        }
        std::thread::sleep(Duration::from_millis(100));
        None
    });
    let red_line = lines
        .iter()
        .position(|&(top, bottom)| (top..=bottom).contains(&ry))
        .unwrap_or_else(|| panic!("no text line at the red item ({ry}): {lines:?}"));
    let (top, bottom) = lines[red_line.checked_sub(above).expect("an item that far up")];
    let iy = ((top + bottom) / 2) as i16;
    app.until_changed(PANE, "the form", || app.click(rx, iy));
}

/// Replaces a text field's contents: click, select all, type.
fn fill(app: &App, x: i16, y: i16, text: &str) {
    app.click(x, y);
    app.chord("Ctrl+a");
    app.type_text(text);
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_project_added_through_the_form() {
    let e = E2e::new("form-add-project");
    // Two scripts, so the Configure step has the layout the clicks below
    // were measured on (each detected row moves the button down).
    let dir = e.root.join("p/webapp");
    tuxflow_e2e::write(
        &dir.join("package.json"),
        r#"{"name":"webapp","scripts":{"dev":"echo dev","test":"echo test"}}"#,
    );
    let mut app = e.launch(&[]);
    // Nothing saved: the app lives in its (empty) cwd, and is ready once
    // that project serves MCP.
    app.mcp("cwd");

    // Ctrl+N opens the palette on "New "; the project row opens the form.
    palette_new(&app, "project (open");
    // Locate: the path, Enter opens it.
    app.click(732, 88);
    app.type_text(dir.to_str().unwrap());
    app.chord("Return");
    app.settle();
    // Configure: a name of our own, dev picked, test left out.
    fill(&app, 732, 91, "shop");
    app.shot("configure-before");
    app.click(845, 257);
    app.shot("configure");
    app.click(826, 650);

    let mut mcp = app.mcp("shop");
    wait_names(&mut mcp, &["dev"]);
    let toml = saved(&e);
    assert!(toml.contains(dir.to_str().unwrap()), "{toml}");
    assert!(toml.contains("shop"), "{toml}");
    app.shot("added");

    // The next launch opens it from projects.toml as it was configured.
    assert!(app.close().success());
    drop(app);
    let app = e.launch(&[]);
    let mut mcp = app.mcp("shop");
    wait_names(&mut mcp, &["dev"]);
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_command_added_then_edited_through_the_forms() {
    let e = E2e::new("form-command");
    let r = e.root.display();
    let counter = |tag: &str| {
        format!(
            "n=$(( $(cat {r}/{tag}.count 2>/dev/null || echo 0) + 1 ))\n\
             echo $$ > {r}/{tag}.pid\n\
             echo $n > {r}/{tag}.count\n\
             echo \"{tag} run $n\"\n\
             exec sleep 100000"
        )
    };
    let first = e.script("worker.sh", &counter("worker"));
    let second = e.script("jobs.sh", &counter("jobs"));
    let dir = webapp(&e);
    let mut app = e.launch(&[dir.to_str().unwrap()]);
    let mut mcp = app.mcp("webapp");
    wait_names(&mut mcp, &["dev", "test"]);

    // Add Command: name, command line, "Add & Start".
    palette_new(&app, "command");
    fill(&app, 749, 243, "worker");
    fill(&app, 749, 311, first.to_str().unwrap());
    app.shot("add-command");
    app.click(589, 583);
    wait_until("worker's first run", T, || {
        e.read("worker.count").trim() == "1"
    });
    wait_names(&mut mcp, &["dev", "test", "worker"]);
    assert_eq!(mcp.status("worker").unwrap().status, "Running");
    assert!(saved(&e).contains(first.to_str().unwrap()), "{}", saved(&e));
    let worker_pid = e.read("worker.pid");

    // Edit Command from the row's menu (worker is the third row): a new
    // name and a new command line. The edit restarts it under the new
    // name; the old run ends.
    // Start / Stop, Restart, Edit Command, Copy Command, Delete Command.
    menu_above_red(&app, 100, 189, 5, 2);
    fill(&app, 749, 243, "jobs");
    fill(&app, 749, 311, second.to_str().unwrap());
    app.shot("edit-command");
    app.click(569, 583);
    wait_names(&mut mcp, &["dev", "jobs", "test"]);
    wait_until("the edited command's run", T, || {
        e.read("jobs.count").trim() == "1"
    });
    wait_until("the old run to end", T, || {
        !std::path::Path::new(&format!("/proc/{}", worker_pid.trim())).exists()
    });
    let toml = saved(&e);
    assert!(toml.contains(second.to_str().unwrap()), "{toml}");
    assert!(
        !toml.contains(first.to_str().unwrap()),
        "the old command stayed: {toml}"
    );
    app.shot("edited");

    assert!(app.close().success());
    drop(app);
    let app = e.launch(&[]);
    let mut mcp = app.mcp("webapp");
    wait_names(&mut mcp, &["dev", "jobs", "test"]);
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn a_project_edited_through_its_form() {
    let e = E2e::new("form-edit-project");
    let dir = webapp(&e);
    let mut app = e.launch(&[dir.to_str().unwrap()]);
    let mut mcp = app.mcp("webapp");
    wait_names(&mut mcp, &["dev", "test"]);

    // Edit Project from the card's menu: rename it, switch test off and
    // the held-back lint on.
    // Start, Stop and Restart All, New Terminal, Command, Agent and SSH
    // Connection, Open in Editor, Edit Project, Copy Path, Remove Project.
    menu_above_red(&app, 100, 72, 11, 2);
    fill(&app, 732, 111, "webshop");
    app.click(845, 433);
    app.click(845, 546);
    app.shot("edit-project");
    app.click(355, 604);

    wait_until("the renamed project in the title", T, || {
        app.title().starts_with("TuxFlow - webshop")
    });
    // The rename may move the MCP server to the new name's socket: ask
    // afresh on every poll, new socket first, so a connection to the
    // server being replaced is never the one waited on.
    wait_until("dev and lint after the edit", T, || {
        ["webshop", "webapp"].iter().any(|name| {
            Mcp::connect(&e.socket(name)).is_some_and(|mut m| names(&mut m) == ["dev", "lint"])
        })
    });
    app.shot("edited");

    assert!(app.close().success());
    drop(app);
    let app = e.launch(&[]);
    wait_until("the renamed project after relaunch", T, || {
        app.title().starts_with("TuxFlow - webshop")
    });
    let mut mcp = app.mcp("webshop");
    wait_names(&mut mcp, &["dev", "lint"]);
}

/// An empty local project to add processes to, open in a fresh app.
fn bare_project<'e>(e: &'e E2e, name: &str) -> (App<'e>, Mcp) {
    let dir = e.root.join("p").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let app = e.launch(&[dir.to_str().unwrap()]);
    let mcp = app.mcp(name);
    (app, mcp)
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn agents_added_through_the_form() {
    let e = E2e::new("form-agents");
    let r = e.root.display();
    // Stands in for the CLI on PATH; records each run's arguments.
    e.script(
        "codex",
        &format!("echo \"[$*]\" >> {r}/codex.args\necho codex ready\nexec sleep 100000"),
    );
    let helper = e.script(
        "helper.sh",
        &format!("touch {r}/helper.ran\necho helper ready\nexec sleep 100000"),
    );
    let (mut app, mut mcp) = bare_project(&e, "crew");
    let runs = || {
        e.read("codex.args")
            .lines()
            .map(String::from)
            .collect::<Vec<_>>()
    };

    // The preset fills name and command: Add & Start as offered.
    palette_new(&app, "Codex");
    app.shot("codex-form");
    app.click(590, 626);
    wait_until("codex's run", T, || runs() == ["[]"]);
    wait_names(&mut mcp, &["codex"]);

    // A second one of the same preset is offered the next free name;
    // its command line is the user's.
    palette_new(&app, "Codex");
    fill(&app, 750, 451, "codex --model e2e");
    app.shot("codex-2-form");
    app.click(590, 626);
    wait_until("codex-2's run", T, || runs() == ["[]", "[--model e2e]"]);
    wait_names(&mut mcp, &["codex", "codex-2"]);

    // A custom agent: no preset, a name and command of the user's own.
    palette_new(&app, "custom agent");
    fill(&app, 750, 384, "helper");
    fill(&app, 750, 451, helper.to_str().unwrap());
    app.click(590, 626);
    wait_until("helper's run", T, || e.path("helper.ran").exists());
    wait_names(&mut mcp, &["codex", "codex-2", "helper"]);
    for name in ["codex", "codex-2", "helper"] {
        assert_eq!(mcp.category(name).as_deref(), Some("agent"), "{name}");
        assert_eq!(mcp.status(name).unwrap().status, "Running", "{name}");
    }
    app.shot("added");
    let toml = saved(&e);
    assert!(toml.contains("codex --model e2e"), "{toml}");

    assert!(app.close().success());
    drop(app);
    let app = e.launch(&[]);
    let mut mcp = app.mcp("crew");
    wait_names(&mut mcp, &["codex", "codex-2", "helper"]);
    assert_eq!(mcp.category("codex-2").as_deref(), Some("agent"));
}

#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn an_ssh_connection_added_through_the_form() {
    let e = E2e::new("form-ssh");
    let Some(host) = Host::start(&e) else { return };
    let (mut app, mut mcp) = bare_project(&e, "box");

    // Pick the host from ~/.ssh/config (it fills host, user, port and
    // key), name the row, auto-connect and auto-reconnect it.
    palette_new(&app, "SSH");
    app.until_changed(PANE, "the host list", || app.click(899, 180));
    app.click(878, 227);
    app.settle();
    fill(&app, 750, 254, "box shell");
    app.click(549, 566);
    app.click(549, 596);
    app.shot("ssh-form");
    app.click(567, 631);

    wait_names(&mut mcp, &["ssh"]);
    assert_eq!(mcp.category("ssh").as_deref(), Some("ssh"));
    let remote_home = host.home.display().to_string();
    let echo = |app: &App, mcp: &mut Mcp, tag: &str| {
        let want = format!("{tag}:{remote_home}");
        wait_until("the remote shell to answer", T, || {
            app.click(750, 400);
            app.type_text(&format!("echo {tag}:$HOME\n"));
            wait_for_quietly(T / 4, || mcp.logs("ssh").contains(&want))
        });
    };
    echo(&app, &mut mcp, "FIRST");
    app.shot("connected");

    // The connection drops: auto-reconnect brings a new session up.
    assert!(host.drop_connections() > 0);
    wait_until("a reconnect", T, || {
        mcp.status("ssh")
            .is_some_and(|s| s.restart_count >= 1 && s.status == "Running")
    });
    echo(&app, &mut mcp, "AGAIN");

    let toml = saved(&e);
    assert!(toml.contains("box shell"), "{toml}");
    assert!(toml.contains("ssh -p "), "{toml}");

    // Auto-connect: the next launch connects without a click.
    assert!(app.close().success());
    drop(app);
    let app = e.launch(&[]);
    let mut mcp = app.mcp("box");
    wait_until("the connection at launch", T, || {
        mcp.status("ssh").is_some_and(|s| s.status == "Running")
    });
    echo(&app, &mut mcp, "LAUNCH");
}

/// Polls `f` for up to `limit` without panicking: the caller retries.
fn wait_for_quietly(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = std::time::Instant::now() + limit;
    while std::time::Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// The sidebar's search shows a closed card's rows without opening it. An
/// agent started from the results' right-click menu keeps its card open
/// once the search closes, as the row's own play button does.
#[test]
#[ignore = "e2e: run scripts/e2e.sh"]
fn an_agent_started_from_the_search_results_keeps_its_card_open() {
    // Under the search field: the two cards' one row each.
    const FIRST_ROW: (i16, i16) = (150, 142);
    const SECOND_ROW: (i16, i16) = (150, 232);
    const SIDEBAR: (u32, u32, u32, u32) = (0, 0, 290, 700);
    let e = E2e::new("search-start");
    // Off, or opening the second card closes the first.
    e.settings("[sidebar]\nsingle_project_expand = false\n");
    let agent = e.script("claude", "echo 'agent ready'\nexec sleep 600");
    let [one, two] = ["one", "two"].map(|name| {
        e.project(
            name,
            &format!(
                "[project]\nname = \"{name}\"\n\n[[process]]\nname = \"helper\"\n\
                 command = \"{}\"\ncategory = \"agent\"\n",
                agent.display()
            ),
        )
    });
    let (one, two) = (one.display(), two.display());
    let projects = e.config.join("tuxflow/projects.toml");
    tuxflow_e2e::write(
        &projects,
        &format!(
            "directories = [\"{one}\", \"{two}\"]\n\n\
             [expanded]\n\"{one}\" = false\n\"{two}\" = false\n"
        ),
    );
    let open = |key: &dyn std::fmt::Display| {
        std::fs::read_to_string(&projects)
            .unwrap()
            .contains(&format!("\"{key}\" = true"))
    };
    let app = e.launch(&[]);
    let (mut first, mut second) = (app.mcp("one"), app.mcp("two"));
    app.settle();
    app.until_changed(SIDEBAR, "the search field", || app.chord("Ctrl+F"));
    app.until_changed(SIDEBAR, "the results", || app.type_text("helper"));
    app.shot("results");
    assert!(!open(&one) && !open(&two), "searching alone opens nothing");

    // The second card first: a started project may move up the list.
    menu_above_red(&app, SECOND_ROW.0, SECOND_ROW.1, 7, 4); // Resume Session
    wait_until("the resumed agent running", T, || {
        second
            .status("helper")
            .is_some_and(|s| s.status == "Running")
    });
    wait_until("the resumed agent's card open", T, || open(&two));
    assert!(!open(&one), "the other result stays closed");
    app.shot("resumed");

    menu_above_red(&app, FIRST_ROW.0, FIRST_ROW.1, 7, 6); // Start / Stop
    wait_until("the started agent running", T, || {
        first
            .status("helper")
            .is_some_and(|s| s.status == "Running")
    });
    wait_until("the started agent's card open", T, || open(&one));

    app.until_changed(SIDEBAR, "the search closed", || app.chord("Ctrl+F"));
    app.shot("search-closed");
    assert!(open(&one) && open(&two));
}
