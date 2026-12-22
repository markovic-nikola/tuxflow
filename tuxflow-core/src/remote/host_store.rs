//! The desktop's half of a host that keeps its own TuxFlow data
//! (`tuxflow_model::host`, design/host-owned-state.md): finding the
//! `tuxflow-host` binary this install ships, putting it on a host, and the
//! calls a desktop makes to it. Every function here is BLOCKING ssh —
//! worker threads only.
//!
//! What the answers mean for the screen is the schedule's business
//! (`Schedule::adopt_host` and friends); this module only moves them.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tuxflow_model::host::{ApplyRequest, HostState, Op, Snapshot, Version};

use super::{ssh_permit, ssh_stream_stdin};
use crate::config::persist::{config_file, read_toml, write_toml};
use crate::util::update;

/// Overrides where the binary to install is taken from (e2e, development).
pub const BIN_ENV: &str = "TUXFLOW_HOST_BIN";

/// The one architecture shipped for now (decided 2026-12-20).
const ARCH: &str = "x86_64";

/// The installed binary, as a host's shell finds it.
const REMOTE: &str = "\"$HOME\"/.local/bin/tuxflow-host";

/// The binary to install on hosts, if this install has one: beside a
/// packaged app (`/usr/lib/tuxflow/host/x86_64/`, also what install.sh
/// writes under its prefix), beside an unpacked release tarball, or in a
/// checkout's musl build (`make host`). None = hosts keep their data on
/// the desktop, as before.
pub fn local_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(BIN_ENV) {
        return Some(PathBuf::from(path)).filter(|p| p.is_file());
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [
        dir.join("../lib/tuxflow/host")
            .join(ARCH)
            .join("tuxflow-host"),
        dir.join(format!("tuxflow-host-{ARCH}")),
        dir.join("../x86_64-unknown-linux-musl/release/tuxflow-host"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// How a connect ended.
#[derive(Debug, Clone)]
pub enum Connected {
    /// The host keeps its own data; this is what it holds now.
    Owned(HostState),
    /// It cannot (another architecture, no binary in this install): its
    /// data stays on the desktop, as before. The reason, for the log.
    Unsupported(String),
}

/// Make `host` keep its own data: install or update `tuxflow-host` there
/// (never over a newer one — an older desktop talks to a newer binary,
/// whose CLI only grows), then read its state, starting it from `first`
/// when it has none yet. `version` is this app's, which is the bundled
/// binary's: the workspace has one version.
pub fn connect(host: &str, version: &str, first: &HostState) -> Result<Connected, String> {
    let _permit = ssh_permit();
    let out = ssh_stream_stdin(
        host,
        &format!("uname -m; {REMOTE} version 2>/dev/null || true"),
        b"",
    )?;
    let mut lines = out.lines();
    let arch = lines.next().unwrap_or_default().trim();
    if arch != ARCH {
        return Ok(Connected::Unsupported(format!("a {arch} host")));
    }
    let installed = lines
        .next()
        .and_then(|line| serde_json::from_str::<Version>(line).ok());
    // A build without the binary (a checkout's `cargo run`) still uses one
    // a release put there: the host's data is the host's either way.
    match (local_binary(), &installed) {
        (None, None) => {
            return Ok(Connected::Unsupported(
                "no tuxflow-host in this install or on the host".into(),
            ));
        }
        (Some(binary), None) => install(host, &binary)?,
        (Some(binary), Some(have)) if update::is_newer(version, &have.version) => {
            install(host, &binary)?
        }
        _ => {}
    }
    let snapshot = get(host)?;
    if snapshot.exists {
        return Ok(Connected::Owned(snapshot.state));
    }
    match call(
        host,
        "import",
        &serde_json::to_vec(first).map_err(|e| e.to_string())?,
    ) {
        Ok(made) => Ok(Connected::Owned(made.state)),
        // Another desktop imported in the meantime: take what it made.
        Err(_) => Ok(Connected::Owned(get(host)?.state)),
    }
}

/// Apply a batch; the host's state after it.
pub fn apply(host: &str, ops: Vec<Op>) -> Result<HostState, String> {
    let request = serde_json::to_vec(&ApplyRequest { ops }).map_err(|e| e.to_string())?;
    let _permit = ssh_permit();
    Ok(call(host, "apply", &request)?.state)
}

/// The host's state if it moved past `generation`; None when it did not.
pub fn refresh(host: &str, generation: u64) -> Result<Option<HostState>, String> {
    let _permit = ssh_permit();
    let out = ssh_stream_stdin(host, &format!("{REMOTE} get --since {generation}"), b"")?;
    if out.is_empty() {
        return Ok(None);
    }
    let snapshot = parse(&out)?;
    Ok(snapshot.exists.then_some(snapshot.state))
}

fn get(host: &str) -> Result<Snapshot, String> {
    parse(&ssh_stream_stdin(host, &format!("{REMOTE} get"), b"")?)
}

fn call(host: &str, command: &str, stdin: &[u8]) -> Result<Snapshot, String> {
    parse(&ssh_stream_stdin(
        host,
        &format!("{REMOTE} {command}"),
        stdin,
    )?)
}

fn parse(out: &str) -> Result<Snapshot, String> {
    serde_json::from_str(out).map_err(|e| format!("tuxflow-host answered {out:?}: {e}"))
}

/// Upload `binary` as `~/.local/bin/tuxflow-host`, written aside and
/// renamed over the old one, so a client running the old copy finishes
/// with it.
fn install(host: &str, binary: &Path) -> Result<(), String> {
    let bytes = std::fs::read(binary).map_err(|e| format!("{}: {e}", binary.display()))?;
    let script = "set -e; d=\"$HOME\"/.local/bin; mkdir -p \"$d\"; \
                  t=\"$d/tuxflow-host.tmp.$$\"; cat > \"$t\"; chmod 755 \"$t\"; \
                  mv -f \"$t\" \"$d/tuxflow-host\"";
    ssh_stream_stdin(host, script, &bytes)?;
    log::info!("host store: installed tuxflow-host on {host}");
    Ok(())
}

/// The last state each host confirmed, kept on this desktop so its tasks
/// still show while it is out of reach (and as the one other copy of them).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Cached {
    host: String,
    state: HostState,
}

fn state_dir() -> PathBuf {
    dirs::state_dir()
        .unwrap_or_else(|| PathBuf::from(".local/state"))
        .join("tuxflow")
}

fn cache_dir() -> PathBuf {
    state_dir().join("hosts")
}

/// A file name for `host`, whatever its alias holds.
fn file_name(host: &str) -> String {
    host.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.@".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn cache_file(host: &str) -> PathBuf {
    cache_dir().join(format!("{}.toml", file_name(host)))
}

/// Keep projects.toml and schedule.toml as they are, once per host, before
/// this desktop's copies of what `host` keeps now leave them: a second
/// alias's tasks, or those of a desktop that connected after another had
/// started the host's file, were never imported and exist only there.
/// Never written over. Returns where they are.
pub fn keep_originals(host: &str) -> std::io::Result<PathBuf> {
    let dir = state_dir().join("before-host-move").join(file_name(host));
    std::fs::create_dir_all(&dir)?;
    for name in ["projects.toml", "schedule.toml"] {
        let (from, to) = (config_file(name), dir.join(name));
        if from.exists() && !to.exists() {
            // Aside first: a copy cut short must not pass for the kept one.
            let tmp = dir.join(format!("{name}.tmp"));
            std::fs::copy(&from, &tmp)?;
            std::fs::rename(&tmp, &to)?;
        }
    }
    Ok(dir)
}

/// Every host's cached state, for the start of a run.
pub fn load_cached() -> Vec<(String, HostState)> {
    let Ok(entries) = std::fs::read_dir(cache_dir()) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
        .filter_map(|e| read_toml::<Cached>(&e.path(), "host cache"))
        .filter(|c| !c.host.is_empty())
        .map(|c| (c.host, c.state))
        .collect()
}

pub fn save_cached(host: &str, state: &HostState) {
    let cached = Cached {
        host: host.to_string(),
        state: state.clone(),
    };
    write_toml(&cached, &cache_file(host), "host cache");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_files_are_named_safely() {
        assert!(cache_file("deploy@vps.example").ends_with("deploy@vps.example.toml"));
        assert!(cache_file("../x y").ends_with(".._x_y.toml"));
    }
}
