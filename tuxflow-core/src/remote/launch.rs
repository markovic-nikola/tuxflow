//! Launch lists: each remote project's processes, written onto the host so
//! a client running THERE can start one exactly as TuxFlow would.
//!
//! The client is the `tuxflow-agents` picker ([`PICKER`]) a phone lands in
//! over ssh, which TuxFlow installs on the host beside the lists. It can attach to
//! any live `tf-*` session on its own, but starting a stopped process needs
//! what only TuxFlow knows: the session name (a hash of the project key and
//! process name), the environment (MCP socket, agent hooks), the tmux
//! bootstrap and the exit-file protocol the desktop reads a run's end from.
//! Rather than re-derive any of that in shell, TuxFlow writes out the very
//! script its own spawn runs on the host ([`super::remote_launch_script`]),
//! so a phone-started agent is indistinguishable from a desktop-started one:
//! a running desktop adopts it within a poll (the app's `SessionsTick`
//! asks each host which sessions are alive) and reattaches, as a fresh load
//! or ▶ would (`new-session -A` attaches instead of starting a second copy).
//!
//! On the host, under `~/.local/state/tuxflow/launch/<project hash>/`:
//!
//! ```text
//! project              # tuxflow-launch 1 / # project: <name> / # dir: <dir>
//! 00-<session>.sh      # tuxflow-launch 1 / # process: … / # title: …
//! 01-<session>.sh      #   / # category: … / # session: …, then the script
//! ```
//!
//! An agent that can resume an earlier conversation has up to two twins
//! beside its `.sh`, same headers and session name, only the agent's
//! command differing: `NN-<session>.resume` (continue the last one) and
//! `NN-<session>.pick` (the agent's own chooser). One that can start with a
//! first message has `NN-<session>.task`, which starts a new conversation on
//! whatever [`task_file`] holds: the picker writes a scheduled task there
//! and runs it. A reader globbing `*.sh` never sees any of them, so they
//! needed no [`FORMAT`] bump.
//!
//! Beside the project directories, `order` ([`order_script`]) lists them
//! in the sidebar's order for the phone app.
//!
//! A project with an avatar also gets `icon.png`: the avatar as the desktop
//! draws it, rendered by the app to a [`ICON_PX`] square, and named in the
//! `project` file as `# icon: <hash of the PNG>`. The phone app shows it on
//! the project's card and fetches it again only when the hash moves. The
//! desktop renders because it already decodes every format an avatar comes
//! in (SVG, ICO, WebP, PNG…), so the phone draws one PNG and nothing more.
//! An older picker ignores both.
//!
//! Files are ordered as the sidebar orders them. The whole directory is
//! rebuilt aside and swapped in, so a reader never sees half a list. The
//! header lines are the format — the picker parses them; bump [`FORMAT`]
//! (and the picker's copy of it) if they change.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use super::{fnv64_iter, sh_quote};

/// Where the lists live, relative to the host user's home.
pub const LAUNCH_ROOT: &str = ".local/state/tuxflow/launch";

/// First header line of every file; a reader checks it before trusting the rest.
pub const FORMAT: &str = "tuxflow-launch 1";

/// Heredoc terminator in the publish script. An entry whose content
/// contains it as a whole line is skipped rather than allowed to cut its
/// file short and run the remainder as shell.
const EOF_MARK: &str = "TUXFLOW_LAUNCH_EOF";

/// The phone picker: lists the agents running on the host, attaches with a
/// keypress, starts a stopped one from these lists. Shell, so it runs on
/// any host with tmux and bash; embedded so the installed copy always
/// matches the [`FORMAT`] this build writes.
pub const PICKER: &str = include_str!("agents.sh");

/// The picker's name in the host's `~/.local/bin`.
pub const PICKER_NAME: &str = "tuxflow-agents";

/// Heredoc terminator for the picker install (its text never holds it —
/// pinned by a test).
const PICKER_EOF: &str = "TUXFLOW_AGENTS_EOF";

/// Queue key of the picker install: no project key is empty, and the
/// worker runs keys in order, so the picker lands before the lists.
const PICKER_JOB: &str = "";

/// Queue key of a host's sidebar order: no project key starts with `~`,
/// and after every `ssh://` key, so it lands after the lists it orders.
pub const ORDER_JOB: &str = "~order";

/// The host's sidebar order, under [`LAUNCH_ROOT`] beside the projects.
pub const ORDER_FILE: &str = "order";

/// Hosts the picker was installed on by this app run.
static PICKER_INSTALLED: LazyLock<Mutex<BTreeSet<String>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

/// The side of `icon.png`, in pixels: the phone's 22 dp avatar at the
/// densest screens with room to spare.
pub const ICON_PX: u32 = 96;

/// The largest `icon.png` published. It travels inside the publish script,
/// one ssh argument, which Linux caps at 128 KiB; a 96 px PNG is a few KB,
/// so only a pathological one is left out.
pub const ICON_MAX: usize = 32 * 1024;

/// The project's icon file, beside its launch files.
pub const ICON_FILE: &str = "icon.png";

/// What the `project` file's `# icon:` line says about an `icon.png`: the
/// phone's cache key, so a changed icon is fetched and an unchanged one never.
pub fn icon_hash(png: &[u8]) -> String {
    format!("{:016x}", fnv64_iter(png.iter().copied()))
}

/// How long one publish may take before it is abandoned (the next change
/// republishes anyway).
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(20);

/// One startable process, as a client on the host sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchEntry {
    /// The process's name (stable identity, part of the session name).
    pub name: String,
    /// What the sidebar shows (display name, else the name).
    pub title: String,
    /// `agent`, `command` or `terminal`.
    pub category: String,
    /// The tmux session the script creates or attaches to.
    pub session: String,
    /// [`super::remote_launch_script`]'s output — run it with the host
    /// user's shell, in a terminal.
    pub script: String,
    /// The same script running the agent's "continue the last conversation"
    /// command (`util::agents::resume_command`), where it has one.
    pub resume: Option<String>,
    /// Likewise for the agent's own conversation chooser.
    pub pick: Option<String>,
    /// The same script starting the agent on the message in [`task_file`]
    /// (`util::agents::prompt_file_command`), where it takes one.
    pub task: Option<String>,
}

/// Extension of the launch file a client starts a fresh run from.
pub const EXT_FRESH: &str = "sh";
/// Extension of the twin that continues the agent's last conversation.
pub const EXT_RESUME: &str = "resume";
/// Extension of the twin that opens the agent's conversation chooser.
pub const EXT_PICK: &str = "pick";
/// Extension of the twin that starts the agent on a scheduled task.
pub const EXT_TASK: &str = "task";

/// Where the picker leaves the task an agent is about to start with, one
/// file per session (its `TASKS`).
const TASK_DIR: &str = ".local/state/tuxflow/agents/tasks";

/// The file a session's [`EXT_TASK`] twin reads its first message from, as
/// a shell word on the host. Session names are slugs, so it needs no quotes.
pub fn task_file(session: &str) -> String {
    format!("~/{TASK_DIR}/{session}")
}

/// The project's directory under [`LAUNCH_ROOT`]: a hash of its key, since
/// two projects may share a basename.
pub fn project_dir_name(project_key: &str) -> String {
    format!("{:016x}", fnv64_iter(project_key.bytes()))
}

/// A header value on one line, whatever a name contains.
fn one_line(s: &str) -> String {
    s.replace(['\n', '\r'], " ")
}

/// The shell script that replaces a project's list on the host. Pure, so
/// the format is testable without a host.
pub fn publish_script(
    project_key: &str,
    project_name: &str,
    project_dir: &str,
    entries: &[LaunchEntry],
    icon: Option<&[u8]>,
) -> String {
    let icon = icon.filter(|png| !png.is_empty() && png.len() <= ICON_MAX);
    let dir = format!("\"$HOME\"/{LAUNCH_ROOT}/{}", project_dir_name(project_key));
    // umask 077: a process's env can carry tokens, and on a shared host
    // the files must be readable by their owner alone.
    let mut out =
        format!("set -e\numask 077\nd={dir}\nt=\"$d.tmp.$$\"\nrm -rf \"$t\"\nmkdir -p \"$t\"\n");
    let mut file = |name: &str, body: &str| {
        out.push_str(&format!(
            "cat > \"$t\"/{} <<'{EOF_MARK}'\n{body}\n{EOF_MARK}\n",
            sh_quote(name)
        ));
    };
    let mut project = format!(
        "# {FORMAT}\n# project: {}\n# dir: {}\n# key: {}",
        one_line(project_name),
        one_line(project_dir),
        one_line(project_key)
    );
    if let Some(png) = icon {
        project.push_str(&format!("\n# icon: {}", icon_hash(png)));
    }
    file("project", &project);
    for (i, entry) in entries.iter().enumerate() {
        let header = format!(
            "#!/bin/sh\n# {FORMAT}\n# process: {}\n# title: {}\n# category: {}\n# session: {}\n",
            one_line(&entry.name),
            one_line(&entry.title),
            one_line(&entry.category),
            one_line(&entry.session),
        );
        let variants = [
            (EXT_FRESH, Some(&entry.script)),
            (EXT_RESUME, entry.resume.as_ref()),
            (EXT_PICK, entry.pick.as_ref()),
            (EXT_TASK, entry.task.as_ref()),
        ];
        for (ext, script) in variants {
            let Some(script) = script else { continue };
            let body = format!("{header}{script}");
            if body.lines().any(|l| l == EOF_MARK) {
                continue;
            }
            // Session names are tmux-safe slugs (`remote_session_name`),
            // so they are safe as file names too.
            file(&format!("{i:02}-{}.{ext}", entry.session), &body);
        }
    }
    if let Some(png) = icon {
        // Base64 cannot contain the terminator line (it has no `_`).
        use base64::Engine as _;
        let text = base64::engine::general_purpose::STANDARD.encode(png);
        out.push_str(&format!(
            "base64 -d > \"$t\"/{ICON_FILE} <<'{EOF_MARK}'\n{text}\n{EOF_MARK}\n"
        ));
    }
    out.push_str("rm -rf \"$d\"\nmv \"$t\" \"$d\"\n");
    out
}

/// The shell script that installs [`PICKER`] as `~/.local/bin/`[`PICKER_NAME`].
///
/// Written aside and renamed over the old copy, never rewritten in place:
/// bash reads a script as it runs it, so a picker open on a phone would
/// otherwise continue mid-way through the NEW text. Left alone when
/// unchanged.
pub fn install_picker_script() -> String {
    format!(
        r#"set -e
mkdir -p "$HOME"/.local/bin
f="$HOME"/.local/bin/{PICKER_NAME}
t="$f.tmp.$$"
cat > "$t" <<'{PICKER_EOF}'
{PICKER}{PICKER_EOF}
chmod 755 "$t"
if cmp -s "$t" "$f"; then rm -f "$t"; else mv -f "$t" "$f"; fi
"#
    )
}

/// Install the picker on `host` once per app run, ahead of any list
/// queued after this call. A failed install is retried with the next
/// publish to that host.
pub fn ensure_picker(host: &str) {
    let fresh = PICKER_INSTALLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(host.to_string());
    if fresh {
        submit(host, PICKER_JOB, install_picker_script());
    }
}

/// The shell script that writes the host's [`ORDER_FILE`]: the [`FORMAT`]
/// line, then each project's [`project_dir_name`] in the order the
/// sidebar shows them (`project_keys`, this host's alone). The picker
/// hands it to the phone as each agent's `rank`, so the app lists projects
/// as the desktop does — recent-first or the user's own order — instead of
/// alphabetically. A project missing from it (published by another
/// machine) ranks last. Renamed into place, as the lists are swapped in.
pub fn order_script(project_keys: &[String]) -> String {
    let mut body = format!("# {FORMAT}");
    for key in project_keys {
        body.push('\n');
        body.push_str(&project_dir_name(key));
    }
    format!(
        "set -e\numask 077\nr=\"$HOME\"/{LAUNCH_ROOT}\nmkdir -p \"$r\"\nt=\"$r/{ORDER_FILE}.tmp.$$\"\n\
         cat > \"$t\" <<'{EOF_MARK}'\n{body}\n{EOF_MARK}\nmv -f \"$t\" \"$r/{ORDER_FILE}\"\n"
    )
}

/// The shell script that removes a project's list (the project was removed
/// from TuxFlow).
pub fn unpublish_script(project_key: &str) -> String {
    format!(
        "rm -rf \"$HOME\"/{LAUNCH_ROOT}/{}",
        project_dir_name(project_key)
    )
}

/// A script, or what builds it on the worker (a render that must not run
/// on the UI thread).
type Script = Box<dyn FnOnce() -> String + Send>;

struct Job {
    host: String,
    project_key: String,
    script: Script,
}

static QUEUE: LazyLock<Mutex<Option<Sender<Job>>>> = LazyLock::new(|| Mutex::new(None));

/// Queue `script` (from [`publish_script`] / [`unpublish_script`]) to run on
/// `host`. Returns at once. One worker thread runs the queue in order, and a
/// burst of changes to the same project collapses to its latest script — a
/// slower, older publish can never land after a newer one.
pub fn submit(host: &str, project_key: &str, script: String) {
    submit_with(host, project_key, move || script);
}

/// [`submit`] with the script built on the worker, when its turn comes —
/// for a publish that renders the project's icon first. Coalesced the same
/// way: a build superseded before its turn never runs.
pub fn submit_with(host: &str, project_key: &str, build: impl FnOnce() -> String + Send + 'static) {
    let job = Job {
        host: host.to_string(),
        project_key: project_key.to_string(),
        script: Box::new(build),
    };
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    // A send fails only if the worker died; start a fresh one with the job.
    let job = match queue.as_ref() {
        Some(tx) => match tx.send(job) {
            Ok(()) => return,
            Err(err) => err.0,
        },
        None => job,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = tx.send(job);
    *queue = Some(tx);
    std::thread::spawn(move || worker(rx));
}

fn worker(rx: Receiver<Job>) {
    while let Ok(first) = rx.recv() {
        // Drain what queued up meanwhile; the latest script per project wins.
        let mut latest: BTreeMap<(String, String), Script> = BTreeMap::new();
        latest.insert((first.host, first.project_key), first.script);
        while let Ok(job) = rx.try_recv() {
            latest.insert((job.host, job.project_key), job.script);
        }
        for ((host, key), build) in latest {
            if let Err(err) = run(&host, &build()) {
                if key == PICKER_JOB {
                    eprintln!("tuxflow: {PICKER_NAME} not installed on {host}: {err}");
                    PICKER_INSTALLED
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&host);
                } else {
                    eprintln!("tuxflow: launch list for {key} not written: {err}");
                }
            }
        }
    }
}

fn run(host: &str, script: &str) -> Result<(), String> {
    let _permit = super::ssh_permit();
    let mut cmd = std::process::Command::new("ssh");
    cmd.args(super::ssh_mux_options())
        .args(["-o", "BatchMode=yes", "-o", "LogLevel=ERROR"])
        .arg(host)
        .arg(script);
    let out = super::git::output_within(cmd, PUBLISH_TIMEOUT).map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, session: &str, script: &str) -> LaunchEntry {
        LaunchEntry {
            name: name.into(),
            title: name.into(),
            category: "agent".into(),
            session: session.into(),
            script: script.into(),
            resume: None,
            pick: None,
            task: None,
        }
    }

    /// Runs a script the way the host does — through a shell, with `$HOME`
    /// pointing at a scratch directory.
    fn run_local(home: &std::path::Path, script: &str) {
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .env("HOME", home)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn project_dirs_are_stable_and_distinct() {
        let a = project_dir_name("ssh://box/srv/app");
        assert_eq!(a, project_dir_name("ssh://box/srv/app"));
        assert_eq!(a.len(), 16);
        assert_ne!(a, project_dir_name("ssh://box/srv/other"));
    }

    #[test]
    fn publish_writes_one_file_per_process_in_order_and_replaces_the_old_list() {
        let home = tempfile::tempdir().unwrap();
        let key = "ssh://box/srv/app";
        let dir = home.path().join(LAUNCH_ROOT).join(project_dir_name(key));
        // A stale list from before: the publish must not leave it behind.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("00-tf-gone-00000000.sh"), "old").unwrap();

        let script = "cd '/srv/app' && echo \"$HOME\" 'it''s' $ef";
        let entries = [
            entry("claude", "tf-claude-1234abcd", script),
            entry("dev\nserver", "tf-dev-server-5678ef01", "exit 0"),
        ];
        run_local(
            home.path(),
            &publish_script(key, "app", "/srv/app", &entries, None),
        );

        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        assert_eq!(
            files,
            [
                "00-tf-claude-1234abcd.sh",
                "01-tf-dev-server-5678ef01.sh",
                "project"
            ]
        );
        let first = std::fs::read_to_string(dir.join("00-tf-claude-1234abcd.sh")).unwrap();
        assert_eq!(
            first,
            format!(
                "#!/bin/sh\n# {FORMAT}\n# process: claude\n# title: claude\n# category: agent\n# session: tf-claude-1234abcd\n{script}\n"
            ),
            "the script arrives byte for byte, nothing expanded"
        );
        let second = std::fs::read_to_string(dir.join("01-tf-dev-server-5678ef01.sh")).unwrap();
        assert!(
            second.contains("# process: dev server\n"),
            "headers stay one line"
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700, "env may hold tokens: owner only");
        assert_eq!(mode(&dir.join("00-tf-claude-1234abcd.sh")), 0o600);
        let project = std::fs::read_to_string(dir.join("project")).unwrap();
        assert!(project.starts_with(&format!("# {FORMAT}\n# project: app\n# dir: /srv/app\n")));
        assert!(
            !home
                .path()
                .join(LAUNCH_ROOT)
                .read_dir()
                .unwrap()
                .any(|e| { e.unwrap().file_name().to_string_lossy().contains(".tmp.") }),
            "no staging directory left behind"
        );
    }

    #[test]
    fn an_icon_lands_beside_the_list_named_by_its_hash() {
        let home = tempfile::tempdir().unwrap();
        let key = "ssh://box/srv/app";
        let dir = home.path().join(LAUNCH_ROOT).join(project_dir_name(key));
        // Every byte value, so nothing in between may mangle one.
        let png: Vec<u8> = (0..=255u8).cycle().take(3000).collect();
        run_local(
            home.path(),
            &publish_script(key, "app", "/srv/app", &[], Some(&png)),
        );
        assert_eq!(std::fs::read(dir.join(ICON_FILE)).unwrap(), png);
        let project = std::fs::read_to_string(dir.join("project")).unwrap();
        assert!(project.ends_with(&format!("\n# icon: {}\n", icon_hash(&png))));

        // Too big for one ssh argument: published without, and the swap
        // takes the old icon away with the old list.
        let huge = vec![7u8; ICON_MAX + 1];
        run_local(
            home.path(),
            &publish_script(key, "app", "/srv/app", &[], Some(&huge)),
        );
        assert!(!dir.join(ICON_FILE).exists());
        let project = std::fs::read_to_string(dir.join("project")).unwrap();
        assert!(!project.contains("# icon:"));
    }

    #[test]
    fn a_resumable_agent_gets_twins_a_sh_glob_never_sees() {
        let home = tempfile::tempdir().unwrap();
        let key = "ssh://box/srv/app";
        let entries = [
            LaunchEntry {
                resume: Some("claude --continue".into()),
                pick: Some("claude --resume".into()),
                task: Some("claude \"$(cat x)\"".into()),
                ..entry("claude", "tf-claude-1234abcd", "claude")
            },
            LaunchEntry {
                resume: Some("opencode --continue".into()),
                ..entry("opencode", "tf-opencode-00000002", "opencode")
            },
        ];
        run_local(
            home.path(),
            &publish_script(key, "app", "/srv/app", &entries, None),
        );
        let dir = home.path().join(LAUNCH_ROOT).join(project_dir_name(key));
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
        let fresh = read("00-tf-claude-1234abcd.sh").unwrap();
        let resume = read("00-tf-claude-1234abcd.resume").unwrap();
        let pick = read("00-tf-claude-1234abcd.pick").unwrap();
        let task = read("00-tf-claude-1234abcd.task").unwrap();
        assert!(resume.ends_with("\nclaude --continue\n"));
        assert!(pick.ends_with("\nclaude --resume\n"));
        assert!(task.ends_with("\nclaude \"$(cat x)\"\n"));
        let headers = |s: &str| s.lines().take(6).map(String::from).collect::<Vec<_>>();
        assert_eq!(headers(&fresh), headers(&resume), "same session, same row");
        assert_eq!(headers(&fresh), headers(&pick));
        assert_eq!(headers(&fresh), headers(&task));
        assert!(read("01-tf-opencode-00000002.resume").is_some());
        assert!(read("01-tf-opencode-00000002.pick").is_none());
        assert!(read("01-tf-opencode-00000002.task").is_none());
    }

    #[test]
    fn an_entry_holding_the_terminator_is_skipped_not_spliced() {
        let home = tempfile::tempdir().unwrap();
        let key = "ssh://box/srv/app";
        let entries = [
            entry(
                "evil",
                "tf-evil-00000001",
                &format!("echo\n{EOF_MARK}\ntouch \"$HOME/pwned\""),
            ),
            entry("ok", "tf-ok-00000002", "exit 0"),
        ];
        run_local(
            home.path(),
            &publish_script(key, "app", "/srv/app", &entries, None),
        );
        let dir = home.path().join(LAUNCH_ROOT).join(project_dir_name(key));
        assert!(!home.path().join("pwned").exists());
        assert!(!dir.join("00-tf-evil-00000001.sh").exists());
        assert!(dir.join("01-tf-ok-00000002.sh").exists());
    }

    #[test]
    fn the_picker_installs_executable_and_byte_for_byte() {
        assert!(
            !PICKER.lines().any(|l| l == PICKER_EOF),
            "the picker must not hold its own heredoc terminator"
        );
        assert!(
            PICKER.contains(&format!("FORMAT=\"# {FORMAT}\"")),
            "the picker must read the format this build writes"
        );
        let home = tempfile::tempdir().unwrap();
        run_local(home.path(), &install_picker_script());
        let path = home.path().join(".local/bin").join(PICKER_NAME);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), PICKER);
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(&path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o755);

        // A reinstall replaces the FILE, never its contents in place: a
        // picker running from the old inode must keep reading old text.
        use std::os::unix::fs::MetadataExt;
        std::fs::write(
            &path,
            "#!/bin/sh
# an older picker
",
        )
        .unwrap();
        let old_inode = std::fs::metadata(&path).unwrap().ino();
        run_local(home.path(), &install_picker_script());
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), old_inode);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), PICKER);
        let leftovers = std::fs::read_dir(home.path().join(".local/bin"))
            .unwrap()
            .count();
        assert_eq!(leftovers, 1, "no staging file left behind");
    }

    #[test]
    fn the_picker_is_valid_bash() {
        let out = std::process::Command::new("bash")
            .args(["-n", "-c", PICKER])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn unpublish_removes_only_that_project() {
        let home = tempfile::tempdir().unwrap();
        let (a, b) = ("ssh://box/srv/a", "ssh://box/srv/b");
        run_local(home.path(), &publish_script(a, "a", "/srv/a", &[], None));
        run_local(home.path(), &publish_script(b, "b", "/srv/b", &[], None));
        run_local(home.path(), &unpublish_script(a));
        let root = home.path().join(LAUNCH_ROOT);
        assert!(!root.join(project_dir_name(a)).exists());
        assert!(root.join(project_dir_name(b)).join("project").exists());
    }

    #[test]
    fn the_order_file_lists_project_dirs_in_sidebar_order_and_is_replaced() {
        let home = tempfile::tempdir().unwrap();
        let (a, b) = ("ssh://box/srv/a".to_string(), "ssh://box/srv/b".to_string());
        run_local(home.path(), &order_script(&[a.clone(), b.clone()]));
        run_local(home.path(), &order_script(&[b.clone(), a.clone()]));
        let root = home.path().join(LAUNCH_ROOT);
        let order = std::fs::read_to_string(root.join(ORDER_FILE)).unwrap();
        assert_eq!(
            order,
            format!(
                "# {FORMAT}\n{}\n{}\n",
                project_dir_name(&b),
                project_dir_name(&a)
            )
        );
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            1,
            "no temp file left beside it"
        );
        assert!(
            ORDER_JOB > "ssh://",
            "the order lands after the lists it orders"
        );
    }
}
