//! Remote project probing — read tuxflow.toml or run stack detection over
//! ssh, and list which tmux sessions from previous runs are still alive.
//! Shared by both shells (GTK adds icon fetching on top). Blocking — call
//! from a worker thread, never a UI thread.

use crate::config::loader;
use crate::config::schema::TuxFlowConfig;
use crate::detect::detector::{self, DetectedStack};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::SystemTime;

use super::LiveSession;

use crate::remote::fs::{ProjectFs, snapshot_many};

/// Unreachable is retryable (host down, network); Invalid is not (bad dir,
/// broken config) — the distinction drives background-retry policy.
#[derive(Debug, Clone)]
pub enum ProbeError {
    Unreachable(String),
    Invalid(String),
}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(msg) | Self::Invalid(msg) => f.write_str(msg),
        }
    }
}

pub struct RemoteProbe {
    pub config: Option<TuxFlowConfig>,
    pub stacks: Vec<DetectedStack>,
    /// tmux sessions of this TuxFlow's naming scheme still running on the
    /// host — processes to reattach instead of showing "stopped".
    pub live_sessions: Vec<LiveSession>,
    /// The host's own file (`host.toml`), when it has one: so a project
    /// loads with the definitions the host holds NOW, at no extra round
    /// trip.
    pub host_state: Option<crate::host::HostState>,
}

/// The name the probe's session listing travels under in its snapshot.
const SESSIONS: &str = "sessions";
/// … and the host's own file.
const HOST_STATE: &str = "host_state";

/// Most projects one round trip carries: bounds the answer (every marker
/// file of every project in it) and the command line.
const MAX_BATCH: usize = 64;

type ProbeResult = Result<RemoteProbe, ProbeError>;

struct Request {
    dir: String,
    conservative: bool,
    reply: mpsc::Sender<ProbeResult>,
}

#[derive(Default)]
struct HostQueue {
    waiting: Vec<Request>,
    /// Some caller is draining this queue right now.
    led: bool,
}

static QUEUES: LazyLock<Mutex<HashMap<String, HostQueue>>> = LazyLock::new(Default::default);

fn queues() -> std::sync::MutexGuard<'static, HashMap<String, HostQueue>> {
    QUEUES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Ends a leader's turn if it ends by unwinding. Requests still waiting
/// are dropped with the queue, which their callers read as unreachable — a
/// leader that panicked must not leave the host unprobeable for good.
struct Lead<'a> {
    host: &'a str,
    stepped_down: bool,
}

impl Drop for Lead<'_> {
    fn drop(&mut self) {
        if !self.stepped_down {
            queues().remove(self.host);
        }
    }
}

/// Probe one remote project. Blocking — worker threads only.
///
/// Probes of the same host that are waiting at the same moment travel in
/// ONE ssh round trip (`fs::snapshot_many`): a workspace load fires one
/// probe per project, and a round trip each — let alone the seven each it
/// used to be — is what made 49 projects take ten seconds to appear. The
/// first caller in leads: it serves whatever has queued, itself included,
/// batch after batch until the queue is empty; everyone else just waits
/// for their answer. So callers keep asking per project, retries included,
/// and the grouping needs no cooperation from them.
pub fn probe_remote(host: &str, dir: &str, conservative: bool) -> ProbeResult {
    let (reply, answer) = mpsc::channel();
    let lead = {
        let mut queues = queues();
        let queue = queues.entry(host.to_string()).or_default();
        queue.waiting.push(Request {
            dir: dir.to_string(),
            conservative,
            reply,
        });
        !std::mem::replace(&mut queue.led, true)
    };
    if lead {
        let mut lead = Lead {
            host,
            stepped_down: false,
        };
        loop {
            let batch: Vec<Request> = {
                let mut queues = queues();
                let waiting = queues.get_mut(host).map(|q| &mut q.waiting);
                match waiting {
                    Some(waiting) if !waiting.is_empty() => {
                        let take = waiting.len().min(MAX_BATCH);
                        waiting.drain(..take).collect()
                    }
                    // Stepping down under the same lock that found the
                    // queue empty: a request arriving after this finds no
                    // leader and takes over, never a queue nobody serves.
                    _ => {
                        queues.remove(host);
                        lead.stepped_down = true;
                        break;
                    }
                }
            };
            // The permit still caps what a workspace load opens against
            // the host's MaxSessions — one channel per host now.
            let _permit = crate::remote::ssh_permit();
            let results = probe_batch(host, &batch);
            for (request, result) in batch.into_iter().zip(results) {
                let _ = request.reply.send(result);
            }
        }
    }
    answer.recv().unwrap_or_else(|_| {
        Err(ProbeError::Unreachable(format!(
            "Probe of {host} was interrupted"
        )))
    })
}

/// One round trip for the whole batch: each directory's existence, the
/// host's session list, and per project tuxflow.toml plus everything
/// detection reads.
fn probe_batch(host: &str, batch: &[Request]) -> Vec<ProbeResult> {
    let manifest = detector::probe_manifest();
    let mut reads = vec![loader::CONFIG_FILE];
    reads.extend(&manifest.reads);
    let roots: Vec<&str> = batch.iter().map(|r| r.dir.as_str()).collect();
    let snapshot = match snapshot_many(
        host,
        &roots,
        &reads,
        &manifest.exists,
        &[
            (SESSIONS, &crate::remote::live_sessions_command()),
            (HOST_STATE, crate::host::READ_COMMAND),
        ],
    ) {
        Ok(snapshot) => snapshot,
        Err(msg) => {
            return batch
                .iter()
                .map(|_| Err(ProbeError::Unreachable(msg.clone())))
                .collect();
        }
    };
    let live_sessions = snapshot
        .extra
        .get(SESSIONS)
        .map(|out| crate::remote::parse_live_sessions(out, SystemTime::now()))
        .unwrap_or_default();
    let host_state = snapshot
        .extra
        .get(HOST_STATE)
        .map(|out| String::from_utf8_lossy(out).into_owned())
        .filter(|text| !text.trim().is_empty())
        .and_then(|text| {
            crate::host::parse(&text)
                .map_err(|e| log::warn!("host.toml on {host}: {e}"))
                .ok()
        });
    batch
        .iter()
        .zip(snapshot.roots)
        .map(|(request, fs)| match fs {
            Some(fs) => probe_one(host, &fs, request.conservative, live_sessions.clone()).map(
                |mut probe| {
                    probe.host_state.clone_from(&host_state);
                    probe
                },
            ),
            None => Err(ProbeError::Invalid(format!(
                "No such directory on {host}: {}",
                request.dir
            ))),
        })
        .collect()
}

fn probe_one(
    host: &str,
    fs: &dyn ProjectFs,
    conservative: bool,
    live_sessions: Vec<LiveSession>,
) -> ProbeResult {
    if let Ok(content) = fs.read_to_string(loader::CONFIG_FILE) {
        return match loader::load_config_str(&content) {
            Ok(config) => Ok(RemoteProbe {
                config: Some(config),
                stacks: Vec::new(),
                live_sessions,
                host_state: None,
            }),
            Err(e) => Err(ProbeError::Invalid(format!(
                "Failed to parse tuxflow.toml on {host}: {e}"
            ))),
        };
    }
    let stacks = if conservative {
        detector::detect_stacks_conservative_fs(fs)
    } else {
        detector::detect_stacks_fs(fs)
    };
    Ok(RemoteProbe {
        config: None,
        stacks,
        live_sessions,
        host_state: None,
    })
}
