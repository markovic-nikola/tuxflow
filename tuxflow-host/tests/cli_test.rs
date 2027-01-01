//! The binary as a client runs it: arguments, JSON on stdin, one line of
//! JSON back, a refusal on stderr with status 1.

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(dir: &std::path::Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tuxflow-host"))
        .args(args)
        .env("TUXFLOW_HOST_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tuxflow-host runs");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn version_names_the_package_and_the_format() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), &["version"], "");
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["format"], tuxflow_model::host::FORMAT);
}

#[test]
fn import_then_apply_then_get_since() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), &["get"], "");
    assert_eq!(
        stdout(&out),
        r#"{"exists":false,"state":{"format":0,"generation":0,"tasks":{},"projects":{}}}"#
    );

    let refused = run(
        dir.path(),
        &["apply"],
        r#"{"ops":[{"op":"remove_task","id":"1"}]}"#,
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("no host state yet"));

    let first =
        r#"{"tasks":{"1":{"project":"/srv/app","title":"Renew cert","date":"2026-12-22"}}}"#;
    let out = run(dir.path(), &["import"], first);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let snap: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(snap["exists"], true);
    assert_eq!(snap["state"]["generation"], 1);

    let out = run(
        dir.path(),
        &["apply"],
        r#"{"ops":[{"op":"set_done","id":"1","done":"2026-12-20"}]}"#,
    );
    let snap: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(snap["state"]["generation"], 2);
    assert_eq!(snap["state"]["tasks"]["1"]["done"], "2026-12-20");

    // Nothing newer than 2: no answer at all, which is what makes polling cheap.
    let out = run(dir.path(), &["get", "--since", "2"], "");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "");
    let out = run(dir.path(), &["get", "--since", "1"], "");
    assert!(stdout(&out).contains(r#""generation":2"#));
}

#[test]
fn concurrent_applies_lose_nothing() {
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), &["import"], r#"{"tasks":{}}"#);
    let handles: Vec<_> = (0..8)
        .map(|n| {
            let dir = dir.path().to_path_buf();
            std::thread::spawn(move || {
                let ops = format!(
                    r#"{{"ops":[{{"op":"add_task","id":"t{n}","task":{{"project":"/srv/app","title":"task {n}","date":"2026-12-22"}}}}]}}"#
                );
                assert!(run(&dir, &["apply"], &ops).status.success());
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let out = run(dir.path(), &["get"], "");
    let snap: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(snap["state"]["tasks"].as_object().unwrap().len(), 8);
    assert_eq!(snap["state"]["generation"], 9);
}

#[test]
fn an_unknown_command_is_refused_with_the_usage() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(dir.path(), &["frobnicate"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage"));
}

#[test]
fn a_phone_reads_prompts_and_changes_tasks_only() {
    let dir = tempfile::tempdir().unwrap();
    let first =
        r#"{"tasks":{"1":{"project":"/srv/app","title":"Renew cert","date":"2026-12-22"}}}"#;
    assert!(run(dir.path(), &["import"], first).status.success());

    let out = run(dir.path(), &["get", "--prompts"], "");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        v["prompts"]["1"]
            .as_str()
            .unwrap()
            .starts_with("Renew cert\n\n(This is task 1")
    );
    // --since and --prompts together, either order.
    assert_eq!(
        stdout(&run(dir.path(), &["get", "--prompts", "--since", "1"], "")),
        ""
    );

    let refused = run(
        dir.path(),
        &["apply", "--tasks-only"],
        r#"{"ops":[{"op":"set_done","id":"1","done":"2026-12-20"},{"op":"forget_project","dir":"/srv/app"}]}"#,
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("not a change this client may make"));
    // All or nothing: the tick before it did not land either.
    let v: serde_json::Value =
        serde_json::from_str(&stdout(&run(dir.path(), &["get"], ""))).unwrap();
    assert_eq!(v["state"]["generation"], 1);

    let out = run(
        dir.path(),
        &["apply", "--tasks-only"],
        r#"{"ops":[{"op":"set_done","id":"1","done":"2026-12-20"}]}"#,
    );
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["state"]["tasks"]["1"]["done"], "2026-12-20");
}

#[test]
fn a_backup_is_put_back_by_restore_under_a_newer_generation() {
    let dir = tempfile::tempdir().unwrap();
    let first = r#"{"tasks":{"1":{"project":"/srv/app","title":"Keep me","date":"2026-12-22"}}}"#;
    assert!(run(dir.path(), &["import"], first).status.success());
    let removed = run(
        dir.path(),
        &["apply"],
        r#"{"ops":[{"op":"remove_task","id":"1"}]}"#,
    );
    assert!(removed.status.success());
    // The change kept the file as it was before it.
    let backup = dir.path().join("backups/host.1.toml");
    assert!(backup.is_file());

    let out = run(dir.path(), &["restore", backup.to_str().unwrap()], "");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let state: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(state["state"]["tasks"]["1"]["title"], "Keep me");
    assert_eq!(state["state"]["generation"], 3);
    assert_eq!(run(dir.path(), &["restore"], "").status.code(), Some(1));
}

/// What the picker starts an agent on: the text `get --prompts` carries,
/// bare, for one task.
#[test]
fn prompt_prints_one_tasks_text() {
    let dir = tempfile::tempdir().unwrap();
    let first = r#"{"tasks":{"18a":{"project":"/srv/app","title":"Renew \"cert\"","date":"2026-12-22","notes":"line one\nline two"}}}"#;
    run(dir.path(), &["import"], first);
    let out = run(dir.path(), &["prompt", "18a"], "");
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(
        text.starts_with("Renew \"cert\"\n\nline one\nline two\n\n(This is task 18a "),
        "{text}"
    );
    let all = run(dir.path(), &["get", "--prompts"], "");
    let all: serde_json::Value = serde_json::from_str(&stdout(&all)).unwrap();
    assert_eq!(all["prompts"]["18a"], text);

    let gone = run(dir.path(), &["prompt", "18b"], "");
    assert_eq!(gone.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&gone.stderr).contains("no longer on the schedule"));
    assert_eq!(run(dir.path(), &["prompt"], "").status.code(), Some(1));
}
