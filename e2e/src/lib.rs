//! End-to-end harness for the RELEASE `tuxflow` binary.
//!
//! One [`E2e`] per test: a short sandbox root under `/tmp` (sockets cap
//! paths at ~108 bytes, and the app nests its ssh ControlPath under
//! `XDG_RUNTIME_DIR`), a private `Xvfb`, and every XDG directory plus HOME
//! pointed inside the sandbox. [`App`] is one launch of the binary there.
//! The test acts through XTest (keys and clicks, as a user would) and
//! reads what happened from the app's MCP socket, from files its fixture
//! commands write, and from screenshots.
//!
//! What keeps a run away from the user's own session:
//! - the app gets a CLEARED environment: no `DBUS_SESSION_BUS_ADDRESS`
//!   (no notification reaches the real desktop), no `WAYLAND_DISPLAY`, no
//!   `SSH_AUTH_SOCK`, `SHELL=/bin/bash` over an empty HOME (a fixture
//!   never meets the user's rc files or an nvm-shadowed command);
//! - processes are only ever killed by recorded pid, or by the
//!   `TUXFLOW_E2E_SANDBOX=<root>` marker every sandbox process inherits —
//!   never by name or path, which once killed the user's live app;
//! - the user's real `projects.toml` is fingerprinted before and checked
//!   after every test.
//!
//! Artifacts (app logs, screenshots, a `failure.png` from any panicking
//! test) land in `target/e2e/<test>/`.

pub mod mcp;
pub mod sshd;
pub mod x11;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

pub use mcp::{Mcp, Status};
pub use x11::{Display, Image};

/// Poll `f` every 100 ms until it answers, or panic naming `what`.
pub fn wait_for<T>(what: &str, timeout: Duration, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return v;
        }
        if Instant::now() > deadline {
            panic!("timed out after {timeout:?} waiting for {what}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The same, for a plain condition.
pub fn wait_until(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    wait_for(what, timeout, || f().then_some(()))
}

/// `cmd.output()`, retried while the program is "text file busy": a
/// script this process just wrote can still be open for writing in a
/// child another test thread forked meanwhile (it holds every fd until
/// its exec), and running the script in that window fails with ETXTBSY.
pub fn output(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match cmd.output() {
            Err(e)
                if e.kind() == std::io::ErrorKind::ExecutableFileBusy && Instant::now() < end =>
            {
                std::thread::sleep(Duration::from_millis(20))
            }
            result => return result,
        }
    }
}

pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

/// The binary under test: `TUXFLOW_E2E_BIN`, else `target/release/tuxflow`
/// — refused when older than the sources it is built from, so a test
/// never passes against yesterday's build.
pub fn binary() -> PathBuf {
    if let Ok(bin) = std::env::var("TUXFLOW_E2E_BIN") {
        return PathBuf::from(bin);
    }
    let bin = workspace().join("target/release/tuxflow");
    let built = std::fs::metadata(&bin)
        .and_then(|m| m.modified())
        .unwrap_or_else(|_| {
            panic!(
                "{} is missing — run scripts/e2e.sh, or cargo build --release --bins",
                bin.display()
            )
        });
    let ws = workspace();
    let newest = ["src", "tuxflow-core/src", "vendor/iced_term/src"]
        .iter()
        .filter_map(|d| newest_mtime(&ws.join(d)))
        .max();
    if let Some(newest) = newest {
        assert!(
            newest <= built,
            "{} is older than its sources — run scripts/e2e.sh, or cargo build --release --bins",
            bin.display()
        );
    }
    bin
}

fn newest_mtime(dir: &Path) -> Option<SystemTime> {
    let mut newest = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let t = if path.is_dir() {
            newest_mtime(&path)
        } else {
            entry.metadata().and_then(|m| m.modified()).ok()
        };
        newest = newest.max(t);
    }
    newest
}

/// The user's real projects.toml, which a sandbox leak would rewrite.
fn real_projects_toml() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))?;
    Some(config.join("tuxflow/projects.toml"))
}

fn fingerprint(path: &Option<PathBuf>) -> Option<Vec<u8>> {
    path.as_ref().and_then(|p| std::fs::read(p).ok())
}

static SEQ: AtomicU32 = AtomicU32::new(0);

pub struct E2e {
    pub name: String,
    pub root: PathBuf,
    pub home: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
    pub runtime: PathBuf,
    pub bin: PathBuf,
    pub artifacts: PathBuf,
    /// Directories put on the app's PATH ahead of the system's.
    pub path_extra: Vec<PathBuf>,
    pub x: Display,
    guard: (Option<PathBuf>, Option<Vec<u8>>),
    launches: AtomicU32,
    started: SystemTime,
}

impl E2e {
    pub fn new(name: &str) -> E2e {
        let bin = binary();
        let guard_path = real_projects_toml();
        let guard = (guard_path.clone(), fingerprint(&guard_path));
        let root = PathBuf::from(format!(
            "/tmp/tfe2e-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("h");
        let config = root.join("c");
        let state = root.join("s");
        let cache = root.join("k");
        let runtime = root.join("r");
        for d in [
            &home,
            &config,
            &state,
            &cache,
            &runtime,
            &root.join("bin"),
            &root.join("cwd"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        // Ubuntu's bash.bashrc greets a sudo-group user with a hint on
        // every login shell, i.e. at the top of every fixture's terminal.
        write(&home.join(".hushlogin"), "");
        // Commits made in the app (Git Changes) need an identity; the
        // sandbox HOME is the only one the app's git sees.
        write(
            &home.join(".gitconfig"),
            "[user]\n\tname = E2E\n\temail = e2e@example.invalid\n\
             [init]\n\tdefaultBranch = main\n",
        );
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        let artifacts = workspace().join("target/e2e").join(name);
        let _ = std::fs::remove_dir_all(&artifacts);
        std::fs::create_dir_all(&artifacts).unwrap();

        // No release check from a test: a fresh cache entry saying
        // "nothing newer" keeps it off the network.
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        write(
            &cache.join("tuxflow/update-check.json"),
            &format!(r#"{{"checked_at":{now},"info":null}}"#),
        );
        // A known window: no WM, so it sits at 0,0 and screenshot pixels
        // are click coordinates.
        write(
            &state.join("tuxflow/state.toml"),
            "[window]\nwidth = 1200\nheight = 800\nmaximized = false\n",
        );
        write(
            &config.join("tuxflow/settings.toml"),
            "[notifications]\nsound_enabled = false\n",
        );

        E2e {
            name: name.into(),
            bin,
            root,
            home,
            config,
            state,
            cache,
            runtime,
            artifacts,
            path_extra: Vec::new(),
            x: Display::start(),
            guard,
            launches: AtomicU32::new(0),
            started: SystemTime::now(),
        }
    }

    /// Replaces settings.toml (sound stays off unless the text says so).
    pub fn settings(&self, toml: &str) {
        let mut text = toml.to_string();
        if !toml.contains("[notifications]") {
            text.push_str("\n[notifications]\nsound_enabled = false\n");
        }
        write(&self.config.join("tuxflow/settings.toml"), &text);
    }

    /// A local project directory with this `tuxflow.toml`.
    pub fn project(&self, name: &str, toml: &str) -> PathBuf {
        let dir = self.root.join("p").join(name);
        write(&dir.join("tuxflow.toml"), toml);
        dir
    }

    /// An executable `#!/bin/bash` fixture in the sandbox's bin.
    pub fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.root.join("bin").join(name);
        write(&path, &format!("#!/bin/bash\n{body}\n"));
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Runs git as the app would (the sandbox HOME's config, nothing
    /// system-wide) and returns its trimmed stdout; panics on failure.
    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("GIT_DIR")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?} in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Unique to this sandbox (`tfe2e-<pid>-<n>`): put it in the names of
    /// files that leave the sandbox, so their cleanup can tell them apart.
    pub fn tag(&self) -> String {
        self.root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    /// A path in the sandbox root (fixture output and the like).
    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.root.join(rel)).unwrap_or_default()
    }

    pub fn socket(&self, project: &str) -> PathBuf {
        let sane: String = project
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        self.runtime.join(format!("tuxflow-{sane}.sock"))
    }

    fn command(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Command {
        let mut path: Vec<String> = vec![self.root.join("bin").display().to_string()];
        path.extend(self.path_extra.iter().map(|p| p.display().to_string()));
        path.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(String::from));
        let user = std::env::var("USER").unwrap_or_else(|_| "e2e".into());
        let mut cmd = Command::new(&self.bin);
        cmd.args(args)
            .env_clear()
            // Launched with nothing saved and no argument, the app lives in
            // its cwd as an unsaved project: make that an empty directory.
            .current_dir(self.root.join("cwd"))
            .env("PATH", path.join(":"))
            .env("HOME", &self.home)
            .env("USER", &user)
            .env("LOGNAME", &user)
            .env("SHELL", "/bin/bash")
            .env("LANG", "C.UTF-8")
            .env("DISPLAY", &self.x.name)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_STATE_HOME", &self.state)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("XDG_DATA_HOME", self.root.join("d"))
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env(
                "RUST_LOG",
                std::env::var("TUXFLOW_E2E_LOG").unwrap_or_else(|_| "info".into()),
            )
            .env("RUST_BACKTRACE", "1")
            .env("TUXFLOW_E2E_SANDBOX", &self.root)
            .stdin(Stdio::null());
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd
    }

    /// Launches the app and waits for its window.
    pub fn launch(&self, args: &[&str]) -> App<'_> {
        self.launch_with(args, &[])
    }

    pub fn launch_with(&self, args: &[&str], env: &[(&str, &str)]) -> App<'_> {
        let n = self.launches.fetch_add(1, Ordering::SeqCst);
        let log = self.artifacts.join(format!("app-{n}.log"));
        let out = std::fs::File::create(&log).unwrap();
        let mut child = self
            .command(args, env)
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .expect("launch tuxflow");
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(60);
        let window = loop {
            if let Some(w) = self.x.window_of(pid) {
                break w;
            }
            if let Ok(Some(status)) = child.try_wait() {
                panic!(
                    "tuxflow exited ({status}) before showing a window:\n{}",
                    tail(&log, 40)
                );
            }
            assert!(
                Instant::now() < deadline,
                "no window from tuxflow after 60 s:\n{}",
                tail(&log, 40)
            );
            std::thread::sleep(Duration::from_millis(100));
        };
        let app = App {
            e: self,
            child,
            pid,
            window,
            log,
            shots: AtomicU32::new(0),
        };
        app.focus();
        app
    }

    /// Runs the binary to completion (a second launch, `--version`), with
    /// the sandbox's environment. Panics if it outlives `timeout`.
    pub fn run_cli(&self, args: &[&str], timeout: Duration) -> (ExitStatus, Duration, String) {
        let log = self.artifacts.join(format!(
            "cli-{}.log",
            self.launches.fetch_add(1, Ordering::SeqCst)
        ));
        let out = std::fs::File::create(&log).unwrap();
        let started = Instant::now();
        let mut child = self
            .command(args, &[])
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return (
                    status,
                    started.elapsed(),
                    std::fs::read_to_string(&log).unwrap_or_default(),
                );
            }
            if started.elapsed() > timeout {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "`tuxflow {}` still running after {timeout:?}",
                    args.join(" ")
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// SIGKILL every process of this sandbox: those carrying its marker
    /// (what the app spawned, and what those spawned; sshd sessions get
    /// it from `SetEnv`), and those whose command line names its root —
    /// ssh's ControlMaster retitles itself over its environment, but its
    /// title is the ControlPath under the sandbox's runtime dir. Neither
    /// can match anything outside the sandbox.
    pub fn sweep(&self) {
        let marker = format!("TUXFLOW_E2E_SANDBOX={}\0", self.root.display());
        let root = format!("{}/", self.root.display());
        let has = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
        let me = std::process::id();
        let mut pids = Vec::new();
        for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == me {
                continue;
            }
            let env = std::fs::read(entry.path().join("environ")).unwrap_or_default();
            let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
            if has(&env, marker.as_bytes()) || has(&cmdline, root.as_bytes()) {
                pids.push(pid.to_string());
            }
        }
        if !pids.is_empty() {
            let _ = Command::new("kill")
                .arg("-KILL")
                .args(&pids)
                .stderr(Stdio::null())
                .status();
        }
        self.remove_host_litter();
    }

    /// The remote wrap keeps a pidfile in the host's /tmp and removes it
    /// when its run ends — not when the sweep kills it — and an uploaded
    /// file stays in its `/tmp/.tuxflow-drop-*` for the agent to read. The
    /// host here is this machine, so take back what this test left:
    /// written since it started, and for a pidfile, naming a process that
    /// is gone (a parallel test's live runs keep theirs).
    fn remove_host_litter(&self) {
        for entry in std::fs::read_dir("/tmp").into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let fresh = entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t >= self.started);
            if name.starts_with(".tuxflow-drop-") {
                let ours = std::fs::read_dir(entry.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|f| f.file_name().to_string_lossy().contains(&self.tag()));
                if fresh && ours {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
                continue;
            }
            if !(name.starts_with(".tuxflow-") && name.ends_with(".pid")) {
                continue;
            }
            let pid = std::fs::read_to_string(entry.path()).unwrap_or_default();
            let gone =
                !Path::new(&format!("/proc/{}", pid.trim())).exists() || pid.trim().is_empty();
            if fresh && gone {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

impl Drop for E2e {
    fn drop(&mut self) {
        self.sweep();
        if std::env::var_os("TUXFLOW_E2E_KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
        if !std::thread::panicking() {
            assert!(
                fingerprint(&self.guard.0) == self.guard.1,
                "the REAL {} changed during this test — the sandbox leaked",
                self.guard.0.as_ref().unwrap().display()
            );
        }
    }
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn tail(path: &Path, lines: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// One running `tuxflow`.
pub struct App<'a> {
    pub e: &'a E2e,
    child: Child,
    pub pid: u32,
    pub window: u32,
    pub log: PathBuf,
    shots: AtomicU32,
}

impl App<'_> {
    pub fn focus(&self) {
        self.e.x.focus(self.window);
    }

    pub fn chord(&self, chord: &str) {
        self.focus();
        self.e.x.chord(chord);
    }

    pub fn type_text(&self, text: &str) {
        self.focus();
        self.e.x.type_text(text);
    }

    pub fn click(&self, x: i16, y: i16) {
        self.focus();
        self.e.x.click(x, y);
    }

    /// Waits for the screen to stop changing (≤ 2 s): after a step that
    /// opens a palette, menu or form, whose input takes focus a frame
    /// later — keys sent sooner land nowhere.
    pub fn settle(&self) {
        self.e
            .x
            .settle(Duration::from_millis(150), Duration::from_secs(2));
    }

    /// The window as it is now, without saving a screenshot.
    pub fn capture(&self) -> x11::Image {
        self.e.x.capture()
    }

    /// Runs `act`, then waits until `region` of the screen has changed
    /// (≤ 10 s) and the screen has settled. `settle` alone can return
    /// before a slow frame lands — two equal captures from BEFORE the
    /// menu or form appeared — and the next click then hits nothing.
    pub fn until_changed(&self, region: (u32, u32, u32, u32), what: &str, act: impl FnOnce()) {
        let before = self.e.x.capture();
        act();
        wait_until(what, Duration::from_secs(10), || {
            self.e.x.capture().differs(&before, region)
        });
        self.settle();
    }

    pub fn title(&self) -> String {
        self.e.x.title(self.window)
    }

    /// Selects `process` in the open project with Ctrl+Up/Ctrl+Down, read
    /// back from the window title.
    pub fn select(&self, process: &str) {
        let suffix = format!(": {process}");
        for chord in ["Ctrl+Up", "Ctrl+Down"] {
            for _ in 0..12 {
                if self.title().ends_with(&suffix) {
                    return;
                }
                let before = self.title();
                self.chord(chord);
                let deadline = Instant::now() + Duration::from_secs(2);
                while self.title() == before && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
                if self.title() == before {
                    break; // the end of the list
                }
            }
        }
        panic!("could not select {process}; title is {:?}", self.title());
    }

    /// Makes `project` the open one with Ctrl+Shift+Up/Down, read back
    /// from the window title (`TuxFlow - <project>: …`).
    pub fn open_project(&self, project: &str) {
        let prefix = format!("TuxFlow - {project}:");
        for chord in ["Ctrl+Shift+Down", "Ctrl+Shift+Up"] {
            for _ in 0..12 {
                if self.title().starts_with(&prefix) {
                    return;
                }
                let before = self.title();
                self.chord(chord);
                let deadline = Instant::now() + Duration::from_secs(2);
                while self.title() == before && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
                if self.title() == before {
                    break;
                }
            }
        }
        panic!("could not open {project}; title is {:?}", self.title());
    }

    pub fn right_click(&self, x: i16, y: i16) {
        self.focus();
        self.e.x.right_click(x, y);
    }

    pub fn wheel_down(&self, x: i16, y: i16, notches: usize) {
        self.focus();
        self.e.x.wheel_down(x, y, notches);
    }

    /// A left-button drag from `from` to `to`.
    pub fn drag(&self, from: (i16, i16), to: (i16, i16)) {
        self.focus();
        self.e.x.drag(from, to);
    }

    /// Files dropped on the window at (`x`, `y`), as from a file manager.
    pub fn drop_files(&self, x: i16, y: i16, paths: &[&Path]) {
        let uris: Vec<String> = paths
            .iter()
            .map(|p| format!("file://{}", p.display()))
            .collect();
        assert!(
            self.e.x.drop_files(self.window, x, y, &uris),
            "the app never finished the drop"
        );
    }

    /// Saves a screenshot as `target/e2e/<test>/<n>-<name>.png` once the
    /// screen has settled (≤ 2 s).
    pub fn shot(&self, name: &str) -> Image {
        let img = self
            .e
            .x
            .settle(Duration::from_millis(250), Duration::from_secs(2));
        let n = self.shots.fetch_add(1, Ordering::SeqCst);
        img.save(&self.e.artifacts.join(format!("{n:02}-{name}.png")));
        img
    }

    /// The project's MCP connection, once its socket answers.
    pub fn mcp(&self, project: &str) -> Mcp {
        let socket = self.e.socket(project);
        wait_for(
            &format!("MCP socket {}", socket.display()),
            Duration::from_secs(20),
            || Mcp::connect(&socket),
        )
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Closes the window the way a user does and waits for the process to
    /// exit.
    pub fn close(&mut self) -> ExitStatus {
        self.e.x.close(self.window);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!(
                    "tuxflow did not exit within 15 s of WM_DELETE:\n{}",
                    tail(&self.log, 40)
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for App<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            if matches!(self.child.try_wait(), Ok(None)) {
                self.e
                    .x
                    .capture()
                    .save(&self.e.artifacts.join("failure.png"));
            }
            eprintln!(
                "--- {} (tail) ---\n{}\n--- screenshots: {} ---",
                self.log.display(),
                tail(&self.log, 40),
                self.e.artifacts.display()
            );
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            // Recorded pid only — never by name (see the module doc).
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
