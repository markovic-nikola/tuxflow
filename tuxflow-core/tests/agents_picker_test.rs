//! The `tuxflow-agents` phone picker against a scratch tmux server and real
//! launch lists: what core publishes is what the picker reads.

use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use tuxflow_core::remote::launch::{
    LAUNCH_ROOT, LaunchEntry, PICKER, icon_hash, order_script, project_dir_name, publish_script,
    task_file,
};

fn has_tmux() -> bool {
    Command::new("tmux")
        .arg("-V")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn entry(name: &str, category: &str, session: &str) -> LaunchEntry {
    LaunchEntry {
        name: name.into(),
        title: name.into(),
        category: category.into(),
        session: session.into(),
        script: "exit 0".into(),
        resume: None,
        pick: None,
        task: None,
    }
}

/// A scratch world: HOME with a published list, its own tmux server.
struct World {
    home: TempDir,
    picker: std::path::PathBuf,
}

const SOCKET: &str = "picker-test";

impl World {
    fn new() -> World {
        let home = TempDir::new().unwrap();
        let project_dir = home.path().join("app");
        std::fs::create_dir_all(&project_dir).unwrap();
        let key = "ssh://box/srv/app";
        let entries = [
            entry("claude", "agent", "tf-claude-00000001"),
            entry("dev", "command", "tf-dev-00000002"),
            // Stopped, and resumable one way only: each script leaves its
            // name behind instead of starting a session.
            LaunchEntry {
                script: "echo fresh >> \"$HOME/started\"".into(),
                resume: Some("echo resume >> \"$HOME/started\"".into()),
                task: Some(format!(
                    "printf 'task: %s\\n' \"$(cat {})\" >> \"$HOME/started\"",
                    task_file("tf-opencode-00000003")
                )),
                ..entry("opencode", "agent", "tf-opencode-00000003")
            },
        ];
        let status = Command::new("sh")
            .arg("-c")
            .arg(publish_script(key, "app", "/srv/app", &entries, None))
            .env("HOME", home.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(
            home.path()
                .join(LAUNCH_ROOT)
                .join(project_dir_name(key))
                .is_dir()
        );
        let picker = home.path().join("tuxflow-agents");
        std::fs::write(&picker, PICKER).unwrap();
        let world = World { home, picker };
        for session in ["tf-claude-00000001", "tf-dev-00000002"] {
            let ok = world
                .tmux()
                .args(["-f", "/dev/null", "new-session", "-d", "-s", session])
                .args(["-c", &project_dir.to_string_lossy(), "sleep 60"])
                .status()
                .unwrap()
                .success();
            assert!(ok, "scratch session {session} did not start");
        }
        world
    }

    fn tmux(&self) -> Command {
        let mut cmd = Command::new("tmux");
        cmd.env("TMUX_TMPDIR", self.home.path())
            .env_remove("TMUX")
            .args(["-L", SOCKET]);
        cmd
    }

    /// The picker run once with `args`, and `env` on top of the scratch world.
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        Command::new("bash")
            .arg(&self.picker)
            .args(args)
            .env("HOME", self.home.path())
            .env("TMUX_TMPDIR", self.home.path())
            .env_remove("TMUX")
            .env("SHELL", "/bin/sh")
            .env("TUXFLOW_TMUX_SOCKET", SOCKET)
            .env("TUXFLOW_LAUNCH_DIR", self.home.path().join(LAUNCH_ROOT))
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    /// What the app reads: `--json`, parsed.
    fn agents(&self) -> serde_json::Value {
        serde_json::from_str(&self.picker(&["--json"])).expect("--json is JSON")
    }

    fn started(&self) -> String {
        std::fs::read_to_string(self.home.path().join("started")).unwrap_or_default()
    }

    fn picker(&self, args: &[&str]) -> String {
        let out = self.run(args, &[]);
        assert!(
            out.status.success(),
            "picker {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// The picker run with `input` on its stdin, as the app sends a reply.
    fn fed(&self, args: &[&str], input: &str) -> std::process::Output {
        self.fed_bytes(args, input.as_bytes())
    }

    /// [`World::fed`] with bytes, as the app sends an image.
    fn fed_bytes(&self, args: &[&str], input: &[u8]) -> std::process::Output {
        self.fed_env(args, input, &[])
    }

    /// [`World::fed_bytes`] with `env` on top, as `--serve` is reached.
    fn fed_env(
        &self,
        args: &[&str],
        input: impl AsRef<[u8]>,
        env: &[(&str, &str)],
    ) -> std::process::Output {
        use std::io::Write;
        let mut child = Command::new("bash")
            .arg(&self.picker)
            .args(args)
            .env("HOME", self.home.path())
            .env("TMPDIR", self.home.path())
            .env("TMUX_TMPDIR", self.home.path())
            .env_remove("TMUX")
            .env("TUXFLOW_TMUX_SOCKET", SOCKET)
            .env("TUXFLOW_LAUNCH_DIR", self.home.path().join(LAUNCH_ROOT))
            .envs(env.iter().copied())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_ref())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// What `session`'s pane shows now.
    fn screen(&self, session: &str) -> String {
        let out = self
            .tmux()
            .args(["capture-pane", "-p", "-t", session])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// The interactive picker with `keys` typed at it, until it quits.
    /// Returns what the launch scripts it ran left behind.
    fn typing(&self, keys: &str) -> String {
        use std::io::Write;
        let mut child = Command::new("bash")
            .arg(&self.picker)
            .env("HOME", self.home.path())
            .env("TMUX_TMPDIR", self.home.path())
            .env_remove("TMUX")
            .env("SHELL", "/bin/sh")
            .env("TUXFLOW_TMUX_SOCKET", SOCKET)
            .env("TUXFLOW_LAUNCH_DIR", self.home.path().join(LAUNCH_ROOT))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(keys.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success(), "picker did not quit");
        self.started()
    }

    fn rang(&self, session: &str) -> bool {
        Path::new(&self.home.path().join(".local/state/tuxflow/agents/rang"))
            .join(session)
            .exists()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.tmux().arg("kill-server").status();
    }
}

#[test]
fn the_list_shows_the_agents_a_launch_list_names_and_nothing_else() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let list = world.picker(&["--list"]);
    assert!(list.contains("app"), "grouped under the project:\n{list}");
    assert!(list.contains("claude"), "the agent is listed:\n{list}");
    assert!(
        !list.contains("dev"),
        "a dev server is noise on a phone:\n{list}"
    );
}

#[test]
fn only_an_agents_bell_is_marked() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    world.picker(&["--bell", "tf-dev-00000002"]);
    assert!(!world.rang("tf-dev-00000002"));
    world.picker(&["--bell", "tf-claude-00000001"]);
    assert!(world.rang("tf-claude-00000001"));
    let list = world.picker(&["--list"]);
    assert!(list.contains("rang"), "the list marks it:\n{list}");
}

/// n, project 1, agent 2 (the stopped one), then the conversation prompt;
/// any key dismisses "exited", q quits.
#[test]
fn a_stopped_agent_starts_fresh_or_continues_its_last_conversation() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    assert_eq!(world.typing("n1\n2cxq"), "resume\n");
    assert_eq!(world.typing("n1\n2\nxq"), "resume\nfresh\n");
    // No chooser twin: p is not an answer. Back is one screen at a time —
    // conversation, agents, projects — and d is back as much as b is: the
    // project list is still up after the first two, so its number works.
    assert_eq!(world.typing("n1\n2pbd1\n2cxq"), "resume\nfresh\nresume\n");
    assert_eq!(world.typing("n1\ndd\nq"), "resume\nfresh\nresume\n");
}

/// A running agent is attached to, never asked which conversation: the
/// prompt is skipped and its (attaching) launch script runs straight away.
#[test]
fn a_running_agent_is_not_asked_which_conversation() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let ok = world
        .tmux()
        .args([
            "new-session",
            "-d",
            "-s",
            "tf-opencode-00000003",
            "sleep 60",
        ])
        .status()
        .unwrap()
        .success();
    assert!(ok);
    assert_eq!(world.typing("n1\n2q"), "fresh\n");
}

/// The app's list: every agent a launch list names, running or not, and
/// nothing that is not an agent.
#[test]
fn the_app_lists_running_and_stopped_agents_as_json() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let list = world.agents();
    assert_eq!(list["protocol"], 3);
    assert_eq!(
        list["can"],
        serde_json::json!(["attach", "start", "watch", "peek", "send", "upload", "icon"]),
        "every mode the app may use, so it can tell what this server has"
    );
    let agents = list["agents"].as_array().unwrap();
    let titles: Vec<&str> = agents
        .iter()
        .map(|a| a["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["claude", "opencode"], "agents only:\n{list}");
    let claude = &agents[0];
    assert_eq!(claude["project"], "app");
    assert_eq!(claude["dir"], "/srv/app");
    assert_eq!(claude["running"], true);
    assert!(claude["id"].as_str().unwrap().starts_with('$'), "{claude}");
    let opencode = &agents[1];
    assert_eq!(opencode["running"], false);
    assert!(opencode.get("id").is_none());
    assert_eq!(opencode["resume"], true);
    assert_eq!(opencode["pick"], false);
    assert!(
        opencode["file"].as_str().unwrap().ends_with(".sh"),
        "{opencode}"
    );
    assert!(
        claude.get("rank").is_none(),
        "no order published yet: {claude}"
    );

    // The desktop's sidebar order: another project above this one.
    let order = order_script(&["ssh://box/srv/other".into(), "ssh://box/srv/app".into()]);
    let ok = Command::new("sh")
        .arg("-c")
        .arg(order)
        .env("HOME", world.home.path())
        .status()
        .unwrap();
    assert!(ok.success());
    let list = world.agents();
    for a in list["agents"].as_array().unwrap() {
        assert_eq!(a["rank"], 1, "the project's place in the sidebar: {a}");
    }
}

/// --start runs the launch file --json named, or the twin asked for, and
/// refuses anything that is not one of those files.
#[test]
fn the_app_starts_an_agent_the_way_it_asked() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let list = world.agents();
    let file = list["agents"][1]["file"].as_str().unwrap().to_owned();
    assert!(
        world
            .run(&["--start", &file, "resume"], &[])
            .status
            .success()
    );
    assert!(world.run(&["--start", &file], &[]).status.success());
    assert_eq!(world.started(), "resume\nfresh\n");
    let no_pick = world.run(&["--start", &file, "pick"], &[]);
    assert_eq!(
        no_pick.status.code(),
        Some(3),
        "opencode has no chooser here"
    );
    for bad in ["../../../etc/passwd.sh", "x/../y.sh", "/abs/path.sh"] {
        let out = world.run(&["--start", bad], &[]);
        assert_eq!(out.status.code(), Some(2), "{bad} must be refused");
    }
    let dev = format!("{}/01-tf-dev-00000002.sh", file.split('/').next().unwrap());
    assert!(world.home.path().join(LAUNCH_ROOT).join(&dev).exists());
    let out = world.run(&["--start", &dev], &[]);
    assert_eq!(out.status.code(), Some(3), "a dev server is not an agent");
    assert_eq!(world.started(), "resume\nfresh\n", "nothing else ran");
}

/// A key whose forced command is `tuxflow-agents --serve` reaches the app's
/// modes and nothing else; with no command it is the picker.
#[test]
fn a_serve_key_runs_the_app_modes_and_nothing_else() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let json = world.run(
        &["--serve"],
        &[("SSH_ORIGINAL_COMMAND", "~/.local/bin/tuxflow-agents --json")],
    );
    assert!(json.status.success());
    let list: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(list["agents"].as_array().unwrap().len(), 2);
    for refused in [
        "sh -c 'touch $HOME/pwned'",
        "tuxflow-agents --json; touch $HOME/pwned",
        "tuxflow-agents --bell tf-claude-00000001",
        "tuxflow-agents --watch '$(touch $HOME/pwned)'",
        "tuxflow-agents --watch 30 40",
        "tuxflow-agents --peek",
        "tuxflow-agents --send '$1'",
        "tuxflow-agents --send '$1' text extra",
        "tuxflow-agents --upload '$1'",
        "tuxflow-agents --icon",
        "tuxflow-agents --icon a b",
        "internal-sftp",
    ] {
        let out = world.run(&["--serve"], &[("SSH_ORIGINAL_COMMAND", refused)]);
        assert_eq!(out.status.code(), Some(126), "{refused} must be refused");
    }
    assert!(!world.home.path().join("pwned").exists());
    // The app quotes for a login shell; --serve takes the same command.
    let file = list["agents"][1]["file"].as_str().unwrap();
    let quoted = format!("~/.local/bin/tuxflow-agents --start '{file}' 'resume'");
    let out = world.run(&["--serve"], &[("SSH_ORIGINAL_COMMAND", &quoted)]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(world.started(), "resume\n");
}

/// --watch prints --json's line at once, again when a bell has gone
/// unanswered for the delay, and again when it is answered.
#[test]
fn the_app_hears_an_unanswered_bell_while_it_watches() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    use std::io::BufRead;
    use std::sync::mpsc;
    use std::time::Duration;
    let world = World::new();
    let mut child = Command::new("bash")
        .arg(&world.picker)
        .args(["--watch", "1"])
        .env("HOME", world.home.path())
        .env("TMUX_TMPDIR", world.home.path())
        .env_remove("TMUX")
        .env("TUXFLOW_TMUX_SOCKET", SOCKET)
        .env("TUXFLOW_LAUNCH_DIR", world.home.path().join(LAUNCH_ROOT))
        .env("TUXFLOW_WATCH_TICK", "0.2")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let (tx, lines) = mpsc::channel();
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            let _ = tx.send(serde_json::from_str::<serde_json::Value>(&line).unwrap());
        }
    });
    let next = || {
        lines
            .recv_timeout(Duration::from_secs(5))
            .expect("a line from --watch")
    };
    let claude_rang = |list: &serde_json::Value| list["agents"][0]["rang"].as_i64().unwrap();

    assert_eq!(claude_rang(&next()), 0, "the list as it is, at once");
    world.picker(&["--bell", "tf-claude-00000001"]);
    let alert = next();
    assert!(
        claude_rang(&alert) > 0,
        "the bell, once a second has passed:\n{alert}"
    );
    assert!(
        alert["now"].as_i64().unwrap() - claude_rang(&alert) >= 1,
        "not before the delay:\n{alert}"
    );

    // Unanswered, it stays: nothing more for the rang_at grace and more.
    assert!(
        lines.recv_timeout(Duration::from_secs(3)).is_err(),
        "a bell nobody answered does not clear itself"
    );
    // Answered: the agent prints after its bell (the pane echoes what is typed).
    world
        .tmux()
        .args(["send-keys", "-t", "=tf-claude-00000001:", "x"])
        .status()
        .unwrap();
    assert_eq!(claude_rang(&next()), 0, "answered, so no longer an alert");
    let _ = child.kill();
    let _ = child.wait();
}

/// A quick reply: --peek shows the agent's screen, --send types keys or a
/// text into it without attaching, and answers its bell.
#[test]
fn the_app_reads_an_agents_screen_and_answers_it() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let session = "tf-claude-00000001";
    // An "agent" that echoes what reaches it, and asks something first.
    assert!(
        world
            .tmux()
            .args(["respawn-pane", "-k", "-t", session])
            .arg("printf 'Edit checkout.ts?\\n1. Yes\\n2. No\\n'; stty -echo; exec cat")
            .status()
            .unwrap()
            .success()
    );
    std::thread::sleep(std::time::Duration::from_millis(300));
    let id = world.agents()["agents"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        world.picker(&["--peek", &id, "2"]),
        "1. Yes\n2. No\n",
        "the last lines, blanks dropped"
    );
    assert!(
        world
            .picker(&["--peek", &id])
            .starts_with("Edit checkout.ts?")
    );

    world.run(&["--bell", session], &[]);
    assert!(world.rang(session));
    let keys = world.fed(&["--send", &id, "keys"], "1 Enter\n");
    assert!(
        keys.status.success(),
        "{}",
        String::from_utf8_lossy(&keys.stderr)
    );
    assert!(!world.rang(session), "a reply answers the bell");
    let text = world.fed(&["--send", &id, "text"], "run the tests\nthen commit\n");
    assert!(
        text.status.success(),
        "{}",
        String::from_utf8_lossy(&text.stderr)
    );
    std::thread::sleep(std::time::Duration::from_millis(400));
    let screen = world.screen(session);
    assert!(
        screen.contains("\n1\n"),
        "the menu key and Enter:\n{screen}"
    );
    assert!(
        screen.contains("run the tests\nthen commit\n"),
        "the text, its line break kept, then Enter:\n{screen}"
    );
    assert_eq!(
        world.agents()["agents"][0]["attached"],
        0,
        "nothing attached to type"
    );

    for (args, input) in [
        (vec!["--send", &id, "keys"], "rm -rf"),
        (vec!["--send", &id, "keys"], "1 2 3 4 5 6 7 8 9"),
        (vec!["--send", &id, "keys"], ""),
        (vec!["--send", &id, "text"], "   \n"),
        (vec!["--send", &id, "paste"], "hi"),
        (vec!["--send", "tf-claude-00000001", "text"], "hi"),
        (vec!["--peek", &id, "0"], ""),
        (vec!["--peek", &id, "1000"], ""),
    ] {
        let out = world.fed(&args, input);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?} {input:?} must be refused"
        );
    }
    let long = "x".repeat(4097);
    assert_eq!(
        world.fed(&["--send", &id, "text"], &long).status.code(),
        Some(2)
    );
    assert_eq!(
        world.fed(&["--send", "$999", "text"], "hi").status.code(),
        Some(3),
        "a session that has gone"
    );
    let screen_after = world.screen(session);
    assert!(
        !screen_after.contains("rm -rf") && !screen_after.contains("xxxx"),
        "{screen_after}"
    );

    // Through the restricted key, quoted as the app quotes.
    let served = world.run(
        &["--serve"],
        &[(
            "SSH_ORIGINAL_COMMAND",
            &format!("tuxflow-agents --peek '{id}' '2'"),
        )],
    );
    assert_eq!(
        String::from_utf8_lossy(&served.stdout),
        "run the tests\nthen commit\n"
    );
}

/// --upload saves an image from the phone on the host and pastes its path
/// into the agent's input, without Enter, for the agent to attach.
#[test]
fn the_app_hands_an_agent_an_image() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let session = "tf-claude-00000001";
    assert!(
        world
            .tmux()
            .args(["respawn-pane", "-k", "-t", session])
            // Raw, so a line without Enter shows; -v, so an Enter shows as ^M.
            .arg("stty raw -echo; exec cat -v")
            .status()
            .unwrap()
            .success()
    );
    std::thread::sleep(std::time::Duration::from_millis(300));
    let id = world.agents()["agents"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let can = world.agents()["can"].clone();
    assert!(
        can.as_array().unwrap().iter().any(|m| m == "upload"),
        "{can}"
    );

    let png = b"\x89PNG\r\n\x1a\n not really an image, but bytes all the same";
    let out = world.fed_bytes(&["--upload", &id, "png"], png);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(
        path.starts_with(&format!("{}/.tuxflow-img-", world.home.path().display()))
            && path.ends_with(".png"),
        "{path}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), png, "the bytes as sent");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600,
        "the user's own"
    );
    std::thread::sleep(std::time::Duration::from_millis(400));
    let screen = world.screen(session);
    assert!(
        screen.contains(&path) && !screen.contains("^M"),
        "the path pasted, no Enter:\n{screen}"
    );

    for (args, input) in [
        (vec!["--upload", &id, "sh"], &b"x"[..]),
        (vec!["--upload", &id, "png"], &b""[..]),
        (vec!["--upload", "tf-claude-00000001", "png"], &b"x"[..]),
    ] {
        let out = world.fed_bytes(&args, input);
        assert_eq!(out.status.code(), Some(2), "{args:?} must be refused");
    }
    let huge = vec![0u8; 20 * 1024 * 1024 + 1];
    assert_eq!(
        world
            .fed_bytes(&["--upload", &id, "jpg"], &huge)
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        world
            .fed_bytes(&["--upload", "$999", "png"], b"x")
            .status
            .code(),
        Some(3),
        "a session that has gone"
    );
    let left: Vec<_> = std::fs::read_dir(world.home.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(".tuxflow-img-"))
        .collect();
    assert_eq!(left.len(), 1, "a refused upload leaves no file");
}

/// A project's icon: --json names it by hash once the desktop published
/// one, --icon hands over its bytes, and nothing but a project's own
/// icon.png can be read that way.
#[test]
fn the_app_fetches_a_projects_icon() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let first = &world.agents()["agents"][0];
    assert!(first.get("icon").is_none(), "no icon published: {first}");
    let project = first["file"]
        .as_str()
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_string();

    // The desktop republishes, this time with the avatar.
    let png: Vec<u8> = (0..=255u8).cycle().take(2000).collect();
    let key = "ssh://box/srv/app";
    let entries = [entry("claude", "agent", "tf-claude-00000001")];
    let ok = Command::new("sh")
        .arg("-c")
        .arg(publish_script(key, "app", "/srv/app", &entries, Some(&png)))
        .env("HOME", world.home.path())
        .status()
        .unwrap();
    assert!(ok.success());
    let list = world.agents();
    assert_eq!(list["agents"][0]["icon"], icon_hash(&png).as_str());

    let out = world.run(&["--icon", &project], &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, png, "byte for byte");
    // Through a restricted key, quoted as the app quotes.
    let command = format!("~/.local/bin/tuxflow-agents --icon '{project}'");
    let out = world.run(&["--serve"], &[("SSH_ORIGINAL_COMMAND", &command)]);
    assert_eq!(out.stdout, png);

    // A name --json handed out, or nothing.
    std::fs::write(world.home.path().join("secret"), "x").unwrap();
    for bad in [
        "../../secret",
        "..",
        "0123456789abcdeg",
        &format!("{project}/icon.png"),
    ] {
        let out = world.run(&["--icon", bad], &[]);
        assert_eq!(out.status.code(), Some(2), "{bad} must be refused");
        assert!(out.stdout.is_empty());
    }
    let out = world.run(&["--icon", &project_dir_name("ssh://box/srv/other")], &[]);
    assert_eq!(out.status.code(), Some(3), "a project without one");
}

/// A stand-in `tuxflow-host` in the world's ~/.local/bin: records its
/// arguments and stdin, answers with a canned state. The real binary has
/// its own tests (tuxflow-host/tests); here only the hand-over is checked.
fn fake_host(world: &World) {
    let bin = world.home.path().join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join("tuxflow-host");
    std::fs::write(
        &path,
        "#!/bin/sh\n\
         [ \"$1\" = agents ] || echo \"$*\" >> \"$HOME/host.args\"\n\
         [ \"$1\" = apply ] && cat > \"$HOME/host.stdin\"\n\
         [ \"$1\" = prompt ] && { [ \"$2\" = gone ] && exit 1; echo \"Do $2 \\$(touch \\$HOME/pwned)\"; exit; }\n\
         [ \"$1\" = agents ] && { cat \"$HOME/host.turns\" 2>/dev/null; exit; }\n\
         echo '{\"exists\":true,\"state\":{\"format\":1,\"generation\":3,\"tasks\":{}}}'\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn tasks_are_offered_only_where_tuxflow_host_is_installed() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let can = |w: &World| w.agents()["can"].as_array().unwrap().clone();
    assert!(!can(&world).contains(&serde_json::json!("tasks")));
    let refused = world.run(
        &["--serve"],
        &[("SSH_ORIGINAL_COMMAND", "tuxflow-agents --state")],
    );
    assert_eq!(refused.status.code(), Some(3));

    fake_host(&world);
    assert!(can(&world).contains(&serde_json::json!("tasks")));
}

#[test]
fn a_serve_key_reads_and_changes_tasks_through_tuxflow_host() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    fake_host(&world);
    let state = world.run(
        &["--serve"],
        &[(
            "SSH_ORIGINAL_COMMAND",
            "~/.local/bin/tuxflow-agents --state",
        )],
    );
    assert!(
        state.status.success(),
        "{}",
        String::from_utf8_lossy(&state.stderr)
    );
    assert!(String::from_utf8_lossy(&state.stdout).contains("\"generation\":3"));
    let since = world.run(
        &["--serve"],
        &[(
            "SSH_ORIGINAL_COMMAND",
            "~/.local/bin/tuxflow-agents --state '3'",
        )],
    );
    assert!(since.status.success());

    let ops = r#"{"ops":[{"op":"set_done","id":"1","done":"2026-12-20"}]}"#;
    let applied = world.fed_env(
        &["--serve"],
        ops,
        &[(
            "SSH_ORIGINAL_COMMAND",
            "~/.local/bin/tuxflow-agents --apply",
        )],
    );
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let read = |name: &str| std::fs::read_to_string(world.home.path().join(name)).unwrap();
    assert_eq!(
        read("host.args"),
        "get --prompts\nget --prompts --since 3\napply --tasks-only\n"
    );
    assert_eq!(read("host.stdin"), ops);

    for refused in [
        "tuxflow-agents --state '$(touch $HOME/pwned)'",
        "tuxflow-agents --state 3 4",
        "tuxflow-agents --apply now",
    ] {
        let out = world.run(&["--serve"], &[("SSH_ORIGINAL_COMMAND", refused)]);
        assert_ne!(out.status.code(), Some(0), "{refused} must be refused");
    }
    assert!(!world.home.path().join("pwned").exists());
}

/// A stopped agent starts on a task by its id alone: the text comes from
/// tuxflow-host and reaches the agent as it is. A running one is refused,
/// because its launch script would attach and the task be lost.
#[test]
fn the_app_starts_an_agent_on_a_task() {
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    let agent = |w: &World, n: usize| w.agents()["agents"][n].clone();
    assert_eq!(agent(&world, 1)["task"], false, "no tuxflow-host, no tasks");
    let file = agent(&world, 1)["file"].as_str().unwrap().to_owned();
    fake_host(&world);
    assert_eq!(agent(&world, 1)["task"], true);
    assert_eq!(agent(&world, 0)["task"], false, "claude has no twin here");

    let serve = |id: &str| {
        let command = format!("~/.local/bin/tuxflow-agents --start '{file}' 'task' '{id}'");
        world.run(&["--serve"], &[("SSH_ORIGINAL_COMMAND", &command)])
    };
    let out = serve("18a1f");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let started = "task: Do 18a1f $(touch $HOME/pwned)\n";
    assert_eq!(world.started(), started);

    assert_eq!(serve("gone").status.code(), Some(3), "no such task");
    for bad in ["", "../x", "$(id)", "--since"] {
        assert_eq!(serve(bad).status.code(), Some(2), "{bad:?} is no task id");
    }
    let claude = agent(&world, 0)["file"].as_str().unwrap().to_owned();
    let out = world.run(&["--start", &claude, "task", "18a1f"], &[]);
    assert_eq!(out.status.code(), Some(3), "no such twin");

    let ok = world
        .tmux()
        .args(["new-session", "-d", "-s", "tf-opencode-00000003"])
        .arg("sleep 60")
        .status()
        .unwrap();
    assert!(ok.success());
    let out = serve("18a1f");
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).contains("running already"));
    assert_eq!(world.started(), started, "nothing else ran");
    assert!(!world.home.path().join("pwned").exists());
}

/// How an agent's turn ended, from the hook in its pane to the phone's list:
/// the hook keeps it under the session's name, and --json hands on what
/// tuxflow-host makes of it, unless it is an earlier run's or a dialog the
/// agent has printed past.
#[test]
fn the_app_hears_how_an_agents_turn_ended() {
    use tuxflow_model::agent_turn::{Recorded, recorded};
    if !has_tmux() {
        eprintln!("skipping: tmux not installed");
        return;
    }
    let world = World::new();
    fake_host(&world);
    let home = world.home.path();
    let installed = Command::new("sh")
        .arg("-c")
        .arg(tuxflow_core::mcp::agent_hooks::remote_install_script())
        .env("HOME", home)
        .status()
        .unwrap();
    assert!(installed.success());
    std::fs::write(
        home.join("hook.json"),
        r#"{"hook_event_name":"Stop","last_assistant_message":"Running the tests.",
            "background_tasks":[{"type":"shell","status":"running","command":"make test"}]}"#,
    )
    .unwrap();
    let session = "tf-claude-00000001";
    let hook = format!(
        "HOME='{home}' TUXFLOW_PROCESS=claude TUXFLOW_MCP_SOCKET=/nowhere \
         python3 '{home}/.cache/tuxflow/claude-plugin/hooks/tuxflow-event.py' \
         < '{home}/hook.json'; sleep 60",
        home = home.display()
    );
    let ok = world
        .tmux()
        .args(["respawn-pane", "-k", "-t", session, &hook])
        .status()
        .unwrap();
    assert!(ok.success());
    let mut kept: Vec<Recorded> = Vec::new();
    for _ in 0..100 {
        kept = recorded(home);
        if !kept.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let [kept] = &kept[..] else {
        panic!("the hook kept nothing: {kept:?}");
    };
    assert_eq!(kept.session, session);
    let turn = |at: u64, json: &str| {
        std::fs::write(
            home.join("host.turns"),
            format!("{session}\t{at}\t{json}\n"),
        )
        .unwrap();
        world.agents()["agents"][0]["turn"].clone()
    };
    let json = serde_json::to_string(&kept.turn).unwrap();
    assert_eq!(
        turn(kept.at, &json),
        serde_json::json!({"state": "finished", "running": "1 shell still running"})
    );
    // From before this session started: a run that is over.
    assert_eq!(turn(1, &json), serde_json::Value::Null);
    // A question asked in passing stays; a dialog is gone once it printed.
    let dialog = r#"{"state":"needs_you","reason":"wants to use Bash","blocked":true}"#;
    assert_eq!(turn(kept.at, dialog)["blocked"], true);
    std::thread::sleep(std::time::Duration::from_secs(4));
    let printed = world
        .tmux()
        .args(["respawn-pane", "-k", "-t", session, "echo on; sleep 60"])
        .status()
        .unwrap();
    assert!(printed.success());
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(turn(kept.at, dialog), serde_json::Value::Null);
    assert_eq!(turn(kept.at, &json)["state"], "finished");
    // An installed tuxflow-host from before `agents` answers something else.
    std::fs::write(home.join("host.turns"), "{\"exists\":true}\n").unwrap();
    assert!(world.agents()["agents"][0].get("turn").is_none());
}
