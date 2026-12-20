//! Release check, in-place .deb install and relaunch — shared by both
//! shells. Every network call takes the RUNNING version explicitly: this
//! crate's own `CARGO_PKG_VERSION` is not the app's, and comparing against
//! it would light the chip on every launch.
//!
//! Blocking throughout: call from a worker thread.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UpdateInfo {
    pub latest_version: String,
    pub release_url: String,
    /// GitHub's generated release notes, shown before installing.
    #[serde(default)]
    pub notes: String,
    /// Direct .deb URL, when the release carries one. Absent for source-only
    /// releases, which fall back to opening the release page.
    #[serde(default)]
    pub deb_url: Option<String>,
}

/// How long a check is reused before asking GitHub again.
///
/// Short on purpose. Restarting the app is what people do when they want to
/// know about a new version, and a long window makes that silently do nothing
/// — a release stayed invisible for hours with no way to ask for a re-check.
/// The limit this guards against (60 anonymous requests/hour/IP) is nowhere
/// near reachable at four checks an hour, so the earlier six-hour window cost
/// real usefulness to save nothing.
const CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// How often a RUNNING app asks again. The launch check alone leaves a window
/// that stays open for days blind to every release published after it started
/// — unless something else installs the package, nothing ever lights the chip.
/// Hours, not minutes: nobody is waiting on this one, and it must stay longer
/// than `CHECK_INTERVAL` or a re-check would only ever re-read the cache.
pub const RECHECK_INTERVAL: Duration = Duration::from_secs(3 * 60 * 60);

#[derive(serde::Serialize, serde::Deserialize)]
struct Cached {
    checked_at: u64,
    /// Latest version seen, whether or not it was newer than ours at the time
    /// (the running binary can be older after a downgrade).
    info: Option<UpdateInfo>,
}

fn cache_path() -> Option<PathBuf> {
    let dir = dirs::cache_dir()?.join("tuxflow");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("update-check.json"))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read_cache() -> Option<Cached> {
    let raw = std::fs::read_to_string(cache_path()?).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_cache(info: Option<&UpdateInfo>) {
    let Some(path) = cache_path() else { return };
    let cached = Cached {
        checked_at: now_secs(),
        info: info.cloned(),
    };
    if let Ok(json) = serde_json::to_string(&cached) {
        let _ = std::fs::write(path, json);
    }
}

/// Latest release, from cache when it is fresh enough. Blocking — call from a
/// worker thread. Returns `None` when `current` is already up to date.
pub fn check_for_update(current: &str) -> Option<UpdateInfo> {
    if let Some(cached) = read_cache()
        && now_secs().saturating_sub(cached.checked_at) < CHECK_INTERVAL.as_secs()
    {
        return cached.info.filter(|i| is_newer(&i.latest_version, current));
    }

    let info = fetch_latest(current);
    write_cache(info.as_ref());
    info.filter(|i| is_newer(&i.latest_version, current))
}

/// The project's releases page; every asset the updater may install lives
/// under its `download/` path.
const RELEASES_URL: &str = "https://github.com/markovic-nikola/tuxflow/releases";

/// Whether `url` is one of this project's own release assets. The .deb it
/// names is installed as root, so nothing else is ever fetched — whatever
/// the API reply or the on-disk cache says.
fn is_release_asset(url: &str) -> bool {
    url.strip_prefix(RELEASES_URL)
        .and_then(|rest| rest.strip_prefix("/download/"))
        .is_some_and(|asset| !asset.is_empty() && !asset.contains(".."))
}

fn fetch_latest(current: &str) -> Option<UpdateInfo> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .build();
    let agent: ureq::Agent = config.into();

    let mut response = agent
        .get("https://api.github.com/repos/markovic-nikola/tuxflow/releases/latest")
        .header("Accept", "application/vnd.github.v3+json")
        .header("User-Agent", &format!("tuxflow/{current}"))
        .call()
        .ok()?;

    let body: serde_json::Value = response.body_mut().read_json().ok()?;
    let tag = body.get("tag_name")?.as_str()?;
    let latest = tag.strip_prefix('v').unwrap_or(tag);
    let url = body
        .get("html_url")
        .and_then(|v: &serde_json::Value| v.as_str())
        .unwrap_or(RELEASES_URL)
        .to_string();
    let notes = body
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let deb_url = body
        .get("assets")
        .and_then(|a| a.as_array())
        .and_then(|assets| {
            assets.iter().find_map(|a| {
                let name = a.get("name")?.as_str()?;
                name.ends_with("_amd64.deb")
                    .then(|| a.get("browser_download_url")?.as_str().map(String::from))
                    .flatten()
            })
        });

    Some(UpdateInfo {
        latest_version: latest.to_string(),
        release_url: url,
        notes,
        deb_url,
    })
}

/// Numeric-only comparison. A component that isn't a plain number (a `-rc1`
/// suffix, say) makes the whole comparison bail rather than silently dropping
/// the component — `0.2.0-rc1` parsed as `[0, 2]` used to outrank `0.1.54`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let parse = |v: &str| -> Option<Vec<u32>> { v.split('.').map(|s| s.parse().ok()).collect() };
    match (parse(latest), parse(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// Where the running binary came from, which decides how we can update it.
pub enum InstallKind {
    /// Owned by dpkg — replaceable in place with apt.
    Deb,
    /// Tarball, `cargo run`, or anything else: hand off to the browser.
    Other,
}

pub fn install_kind() -> InstallKind {
    // Same path cleaning as the relaunch: after an in-place upgrade the raw
    // /proc/self/exe carries a " (deleted)" marker, and asking dpkg about that
    // path fails — which used to hide the install button from then on.
    let Ok(exe) = relaunch_path() else {
        return InstallKind::Other;
    };
    let owned = std::process::Command::new("dpkg")
        .arg("-S")
        .arg(&exe)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if owned {
        InstallKind::Deb
    } else {
        InstallKind::Other
    }
}

/// Download the .deb to a temp path. Blocking. `current` only names the
/// running version in the User-Agent.
///
/// The file is about to be installed as root from a directory every user
/// of the machine can write to, so it is created exclusively under a name
/// nobody could have prepared: a file another user put there first (and
/// could rewrite between our download and apt reading it) is refused
/// rather than written into, and the sticky bit keeps ours from being
/// swapped afterwards.
pub fn download_deb(current: &str, url: &str) -> Result<PathBuf, String> {
    if !is_release_asset(url) {
        return Err(format!("Refusing to install from {url}"));
    }
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .build();
    let agent: ureq::Agent = config.into();

    let mut response = agent
        .get(url)
        .header("User-Agent", &format!("tuxflow/{current}"))
        .call()
        .map_err(|e| format!("Download failed: {e}"))?;

    let mut bytes = Vec::new();
    std::io::copy(&mut response.body_mut().as_reader(), &mut bytes)
        .map_err(|e| format!("Download failed: {e}"))?;

    write_exclusive(&std::env::temp_dir(), &bytes)
}

/// Write `bytes` to a new file in `dir` that this call alone created
/// (`O_EXCL`), readable by apt's sandbox user and writable by us only.
fn write_exclusive(dir: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default();
    let path = dir.join(format!(
        "tuxflow-update-{}-{}-{nanos:09}.deb",
        now_secs(),
        std::process::id()
    ));
    let failed = |e: std::io::Error| format!("Could not write {}: {e}", path.display());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&path)
        .map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    Ok(path)
}

/// Install a .deb with one polkit prompt. `apt-get install` (not `dpkg -i`)
/// so dependencies resolve — a plain dpkg install fails on a machine missing
/// libvte/libadwaita. Blocking.
pub fn install_deb(path: &Path) -> Result<(), String> {
    // Absolute path: pkexec runs with a sanitised environment, and this branch
    // is only reached on a dpkg-owned install, so apt-get is where it always is.
    let output = std::process::Command::new("pkexec")
        .arg("/usr/bin/apt-get")
        .arg("install")
        .arg("-y")
        .arg("--allow-downgrades")
        .arg(path)
        .output()
        .map_err(|e| format!("Could not run pkexec: {e}"))?;

    if output.status.success() {
        return Ok(());
    }
    // 126/127 are polkit's "dismissed" and "not authorised".
    match output.status.code() {
        Some(126) | Some(127) => Err("Authentication cancelled".to_string()),
        _ => {
            let err = String::from_utf8_lossy(&output.stderr);
            Err(err.lines().last().unwrap_or("Install failed").to_string())
        }
    }
}

/// What the kernel appends to `/proc/self/exe` once the inode we are running
/// has lost its last name on disk.
const DELETED_MARKER: &str = " (deleted)";

/// Strip the `" (deleted)"` marker the kernel appends to `/proc/self/exe`
/// once the package upgrade has replaced the binary under us. Rust hands the
/// link target back verbatim, so the path it returns does not exist and
/// spawning it fails — the whole point of restarting is that the file changed.
fn clean_exe_path(raw: &str) -> &str {
    raw.strip_suffix(DELETED_MARKER).unwrap_or(raw)
}

/// True once the binary this process was exec'd from has been replaced or
/// removed — an apt/dpkg upgrade landing under a running window, typically
/// from the system's software manager.
///
/// dpkg unpacks to `<path>.dpkg-new` and renames over the original, so our
/// inode loses its last name and the kernel starts marking the link deleted.
/// The old code stays mapped and the window keeps working, which is exactly
/// the problem: without this there is nothing to tell the user that the
/// version on disk has moved on. A `readlink` per call, so it is fine to poll.
pub fn binary_replaced() -> bool {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().ends_with(DELETED_MARKER))
        .unwrap_or(false)
}

/// Absolute path of the binary to relaunch.
fn relaunch_path() -> Result<PathBuf, String> {
    let raw = std::env::current_exe().map_err(|e| format!("{e}"))?;
    let cleaned = PathBuf::from(clean_exe_path(&raw.to_string_lossy()));
    if cleaned.is_file() {
        return Ok(cleaned);
    }
    // Upgraded to a different location, or an exotic /proc: fall back to PATH.
    let name = cleaned.file_name().unwrap_or_default().to_owned();
    std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .map(|d| d.join(&name))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
        .into_iter()
        .find(|c| c.is_file())
        .ok_or_else(|| format!("Could not find {} to relaunch", cleaned.display()))
}

/// How long the relauncher waits for this process to exit on its own before
/// it stops trusting that it will.
///
/// The wait is not decoration: the closing window still saves its geometry
/// and tears down the mic bridge and the MCP sockets, and none of that has
/// finished the instant the button is clicked. But 0.2.3 closed its window
/// and then never exited (a blocking accept pinned the runtime), so a
/// relauncher waiting on the PID alone sat in a loop for hours and "Restart
/// now" read as doing nothing — with the new version installed the whole
/// time. Past this the old process is a leak, not a shutdown in progress.
pub const RELAUNCH_GRACE: Duration = Duration::from_secs(15);

/// The shell the relauncher runs: wait for `pid` to go, TERM it once
/// `grace` is up, KILL it if TERM is ignored, and exec `exe` when it has gone
/// or, 5 s after the KILL, regardless. Sleeping in fifths of a second keeps
/// the ordinary restart snappy; the counter is in those ticks.
///
/// "Gone" includes a zombie. A process that has exited stays one until its
/// parent reaps it, and Cinnamon, which starts the app from its menu, did
/// not: `kill -0` kept succeeding on the corpse, TERM and KILL do nothing to
/// one, and 0.2.53's relauncher spun forever while the window was long
/// closed (2026-12-18). So the state letter is read from /proc/<pid>/stat;
/// the greedy `.*)` steps over a command name holding parentheses.
fn relaunch_script(pid: u32, exe: &Path, grace: Duration) -> String {
    let ticks = (grace.as_millis() / 200).max(1);
    let exe = crate::remote::sh_quote(&exe.to_string_lossy());
    format!(
        r#"n=0; while s=$(sed -n 's/^.*) \(.\).*/\1/p' /proc/{pid}/stat 2>/dev/null) && [ -n "$s" ] && [ "$s" != Z ]; do \
         n=$((n+1)); \
         if [ $n -eq {ticks} ]; then kill -TERM {pid} 2>/dev/null; fi; \
         if [ $n -eq {kill_at} ]; then kill -KILL {pid} 2>/dev/null; fi; \
         if [ $n -ge {give_up} ]; then break; fi; \
         sleep 0.2; done; exec {exe}"#,
        kill_at = ticks + 25,
        give_up = ticks + 50,
    )
}

/// Relaunch after this process exits. The caller quits once this returns
/// `Ok`; the hand-off is what makes that quit a restart.
///
/// The GTK app is single-instance (GtkApplication holds a D-Bus name), so a
/// process started while we are still alive just activates *us* and exits —
/// which looked exactly like the restart button doing nothing. Hand off to a
/// detached shell that waits for our PID to disappear and then execs the new
/// binary. The iced shell has no such lock, but the wait costs nothing and
/// keeps the two windows from ever overlapping. The wait is bounded by
/// `RELAUNCH_GRACE`, after which the relauncher ends us itself.
pub fn restart() -> Result<(), String> {
    use std::os::unix::process::CommandExt;

    let exe = relaunch_path()?;
    let script = relaunch_script(std::process::id(), &exe, RELAUNCH_GRACE);

    std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        // Inherited, this makes stack detection treat every project as
        // TuxFlow itself (see detect::detector).
        .env_remove("TUXFLOW_CHILD")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        // Own process group, so tearing this one down cannot take the
        // relauncher with it.
        .process_group(0)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not restart: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_the_deleted_marker_from_a_replaced_binary() {
        // What /proc/self/exe reads back after apt swaps the file underneath.
        assert_eq!(
            clean_exe_path("/usr/bin/tuxflow (deleted)"),
            "/usr/bin/tuxflow"
        );
        assert_eq!(clean_exe_path("/usr/bin/tuxflow"), "/usr/bin/tuxflow");
        // Only a trailing marker counts; a real path may contain the word.
        assert_eq!(
            clean_exe_path("/home/me/my (deleted) app/tuxflow"),
            "/home/me/my (deleted) app/tuxflow"
        );
    }

    #[test]
    fn an_intact_binary_is_not_reported_as_replaced() {
        // The test runner's own exe is still linked, so nothing to flag.
        assert!(!binary_replaced());
    }

    #[test]
    fn relaunch_path_resolves_to_a_real_file() {
        let p = relaunch_path().expect("test binary must resolve");
        assert!(p.is_file(), "{} is not a file", p.display());
    }

    /// Run the relauncher against `child`, reaping the child on a thread the
    /// way a session manager would (a zombie counts as gone too; see
    /// `relauncher_starts_after_an_exit_nobody_reaped`).
    fn run_relauncher(
        mut child: std::process::Child,
        grace: Duration,
    ) -> (std::process::ExitStatus, std::process::ExitStatus) {
        let script = relaunch_script(child.id(), Path::new("/bin/true"), grace);
        let reaper = std::thread::spawn(move || child.wait().expect("reap child"));
        let relauncher = std::process::Command::new("sh")
            .arg("-c")
            .arg(&script)
            .status()
            .expect("run relauncher");
        (relauncher, reaper.join().expect("reaper thread"))
    }

    /// A process that closes its window but never exits (0.2.3) must not
    /// park the relauncher forever: after the grace it is ended and the new
    /// binary still starts.
    #[test]
    fn relauncher_ends_a_process_that_will_not_exit() {
        let stuck = std::process::Command::new("sleep")
            .arg("600")
            .spawn()
            .expect("spawn sleep");
        let started = std::time::Instant::now();
        let (relauncher, stuck) = run_relauncher(stuck, Duration::from_millis(400));
        // `exec /bin/true` ran: the relauncher's exit status is true's.
        assert!(relauncher.success(), "relauncher: {relauncher}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "took {:?}",
            started.elapsed()
        );
        assert!(
            !stuck.success(),
            "the stuck process should have been signalled"
        );
    }

    /// The old window exited, but its parent never reaped it (Cinnamon, from
    /// its menu): the zombie must not hold the new version back.
    #[test]
    fn relauncher_starts_after_an_exit_nobody_reaped() {
        use std::io::BufRead;
        // `sleep 0` exits at once; its parent then becomes `sleep 5`, which
        // never waits for children, so it stays a zombie.
        let mut parent = std::process::Command::new("sh")
            .arg("-c")
            .arg("sleep 0 & echo $!; exec sleep 5")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn parent");
        let mut line = String::new();
        std::io::BufReader::new(parent.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let zombie: u32 = line.trim().parse().unwrap();
        let state = || std::fs::read_to_string(format!("/proc/{zombie}/stat")).unwrap_or_default();
        for _ in 0..50 {
            if state().contains(") Z ") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(state().contains(") Z "), "a zombie to wait on: {}", state());
        let started = std::time::Instant::now();
        let relauncher = std::process::Command::new("sh")
            .arg("-c")
            .arg(relaunch_script(
                zombie,
                Path::new("/bin/true"),
                Duration::from_secs(15),
            ))
            .status()
            .expect("run relauncher");
        assert!(relauncher.success(), "relauncher: {relauncher}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "waited {:?} on a process that had already exited",
            started.elapsed()
        );
        let _ = parent.kill();
        let _ = parent.wait();
    }

    #[test]
    fn relauncher_does_not_signal_a_process_that_exits_in_time() {
        let quick = std::process::Command::new("sleep")
            .arg("0.3")
            .spawn()
            .expect("spawn sleep");
        let (relauncher, quick) = run_relauncher(quick, Duration::from_secs(15));
        assert!(relauncher.success());
        assert!(quick.success(), "exited on its own, untouched");
    }

    #[test]
    fn only_this_projects_release_assets_are_installable() {
        let ok = format!("{RELEASES_URL}/download/v0.2.40/tuxflow_0.2.40-1_amd64.deb");
        assert!(is_release_asset(&ok));
        for bad in [
            "https://github.com/someone-else/tuxflow/releases/download/v9/tuxflow_9_amd64.deb",
            "https://github.com/markovic-nikola/tuxflow/releases-evil/download/x.deb",
            "https://github.com/markovic-nikola/tuxflow/releases/download/../../../x/y.deb",
            "https://github.com/markovic-nikola/tuxflow/releases/download/",
            "http://github.com/markovic-nikola/tuxflow/releases/download/v1/a.deb",
            "file:///tmp/evil.deb",
            "",
        ] {
            assert!(!is_release_asset(bad), "{bad}");
        }
        assert!(download_deb("0.0.0", "file:///tmp/evil.deb").is_err());
    }

    #[test]
    fn the_download_lands_in_a_file_nobody_else_made() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let first = write_exclusive(dir.path(), b"deb").unwrap();
        let second = write_exclusive(dir.path(), b"deb").unwrap();
        assert_ne!(first, second, "names never repeat");
        assert_eq!(std::fs::read(&first).unwrap(), b"deb");
        let mode = std::fs::metadata(&first).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o022, 0, "writable by its owner alone");
        // A name someone got to first is an error, never written into.
        let taken = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&first);
        assert!(taken.is_err());
    }

    #[test]
    fn test_is_newer() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        // Numeric ordering, not lexicographic.
        assert!(is_newer("0.1.100", "0.1.99"));
    }

    #[test]
    fn pre_release_tags_do_not_outrank_stable() {
        // Used to parse as [0, 2] and beat 0.1.54.
        assert!(!is_newer("0.2.0-rc1", "0.1.54"));
        assert!(!is_newer("v0.2.0", "0.1.54"));
        assert!(!is_newer("nightly", "0.1.54"));
    }
}
