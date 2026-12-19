//! The forms a user fills in: adding a project, adding and editing a
//! command, editing a project. Reached the way a user reaches them (the
//! Ctrl+N palette, a row's or a card's right-click menu), filled with
//! clicks and typing, and checked against what the app then runs (MCP)
//! and what it saved (projects.toml), across a relaunch.
//!
//! Click targets are the forms' fixed layout in the seeded 1200x800
//! window; menu items sit at a fixed offset from the right-click.

use std::time::Duration;

use tuxflow_e2e::{App, E2e, Mcp, wait_for, wait_until};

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

/// Right-click at (x, y), then the menu item `down` px below and 55 px
/// right of it, waiting each time for what the click opens to be drawn.
fn menu(app: &App, x: i16, y: i16, down: i16) {
    let (ix, iy) = (x + 55, y + down);
    let item = (ix as u32 - 40, iy as u32 - 8, 80, 16);
    app.until_changed(item, "the context menu", || app.right_click(x, y));
    app.until_changed(PANE, "the form", || app.click(ix, iy));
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
    menu(&app, 100, 189, 76);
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
    menu(&app, 100, 72, 235);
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
