//! The `tuxflow-agents` phone picker against a scratch tmux server and real
//! launch lists: what core publishes is what the picker reads.

use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use tuxflow_core::remote::launch::{
    LAUNCH_ROOT, LaunchEntry, PICKER, project_dir_name, publish_script,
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
                ..entry("opencode", "agent", "tf-opencode-00000003")
            },
        ];
        let status = Command::new("sh")
            .arg("-c")
            .arg(publish_script(key, "app", "/srv/app", &entries))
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

    fn picker(&self, args: &[&str]) -> String {
        let out = Command::new("bash")
            .arg(&self.picker)
            .args(args)
            .env("HOME", self.home.path())
            .env("TMUX_TMPDIR", self.home.path())
            .env_remove("TMUX")
            .env("TUXFLOW_TMUX_SOCKET", SOCKET)
            .env("TUXFLOW_LAUNCH_DIR", self.home.path().join(LAUNCH_ROOT))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "picker {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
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
        std::fs::read_to_string(self.home.path().join("started")).unwrap_or_default()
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
