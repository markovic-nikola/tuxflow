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
