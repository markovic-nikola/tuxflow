//! `tuxflow-host` — a host's TuxFlow data, for the clients that reach the
//! host over ssh: desktops (core `remote/host_store.rs`) and the phone
//! (through the picker). Installed by the desktop as
//! `~/.local/bin/tuxflow-host`, never by hand.
//!
//! ```text
//! tuxflow-host version               {"version":…,"format":…}
//! tuxflow-host get [--since <gen>]   the state; nothing if not newer than <gen>
//!                   [--prompts]      … with what handing each task to an agent types
//! tuxflow-host apply [--tasks-only]  {"ops":[…]} on stdin; prints the state.
//!                                    --tasks-only: refused unless every op is
//!                                    one a phone may send (`Op::for_phone`)
//! tuxflow-host import                the first state on stdin; prints it
//! tuxflow-host restore <file>        put a copy back (by hand: a backup from
//!                                    backups/ beside the file); prints it
//! tuxflow-host prompt <task id>      what starting an agent on the task types, as
//!                                    plain text
//! tuxflow-host agents                each agent's turn as its hooks left it, a
//!                                    line per tmux session, tab-separated:
//!                                    session, epoch seconds, the turn as JSON
//! ```
//!
//! Every other answer is one line of JSON on stdout; a refusal is a message on
//! stderr and exit status 1. The rules are `tuxflow_model::host`'s: this
//! file only reads arguments and moves JSON. The CLI and its JSON may only
//! GROW — the desktop never installs an older copy over a newer one, so an
//! older desktop talks to a newer binary.

use std::io::Read;
use std::process::ExitCode;

use tuxflow_model::agent_turn;
use tuxflow_model::config::schedule::agent_prompt;
use tuxflow_model::host::{self, ApplyRequest, HostState, Version};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(Some(line)) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("tuxflow-host: {why}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<Option<String>, String> {
    let dir = host::data_dir();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some((command, flags)) = args.split_first() else {
        return Err(USAGE.into());
    };
    match *command {
        "version" if flags.is_empty() => json(&Version {
            version: env!("CARGO_PKG_VERSION").to_string(),
            format: host::FORMAT,
        }),
        "get" => {
            let mut since = None;
            let mut prompts = false;
            let mut rest = flags.iter();
            while let Some(flag) = rest.next() {
                match *flag {
                    "--since" => {
                        let generation = rest.next().ok_or(USAGE)?;
                        since = Some(
                            generation
                                .parse::<u64>()
                                .map_err(|_| format!("not a generation: {generation}"))?,
                        );
                    }
                    "--prompts" => prompts = true,
                    _ => return Err(USAGE.into()),
                }
            }
            let snapshot = host::read(&dir)?;
            if since.is_some_and(|since| snapshot.exists && snapshot.state.generation <= since) {
                return Ok(None);
            }
            json(&if prompts {
                snapshot.with_prompts()
            } else {
                snapshot
            })
        }
        "apply" => {
            let tasks_only = match flags {
                [] => false,
                ["--tasks-only"] => true,
                _ => return Err(USAGE.into()),
            };
            let request: ApplyRequest = stdin_json()?;
            if tasks_only && let Some(op) = request.ops.iter().find(|op| !op.for_phone()) {
                return Err(format!("not a change this client may make: {op:?}"));
            }
            json(&host::apply(&dir, &request.ops)?)
        }
        "import" if flags.is_empty() => {
            let first: HostState = stdin_json()?;
            json(&host::import(&dir, &first)?)
        }
        "restore" => match flags {
            [from] => json(&host::restore(&dir, std::path::Path::new(from))?),
            _ => Err(USAGE.into()),
        },
        "prompt" => {
            let [id] = flags else {
                return Err(USAGE.into());
            };
            let snapshot = host::read(&dir)?;
            let task = snapshot.state.tasks.get(*id);
            let task = task.ok_or("that task is no longer on the schedule")?;
            Ok(Some(agent_prompt(id, task)))
        }
        "agents" if flags.is_empty() => {
            let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
            let mut lines = Vec::new();
            for r in agent_turn::recorded(std::path::Path::new(&home)) {
                let turn = json(&r.turn)?.unwrap_or_default();
                lines.push(format!("{}\t{}\t{turn}", r.session, r.at));
            }
            Ok((!lines.is_empty()).then(|| lines.join("\n")))
        }
        _ => Err(USAGE.into()),
    }
}

const USAGE: &str = "usage: tuxflow-host version | get [--since <gen>] [--prompts] \
                     | apply [--tasks-only] | import | restore <file> \
                     | prompt <task id> | agents";

fn stdin_json<T: serde::de::DeserializeOwned>() -> Result<T, String> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| format!("reading stdin: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("reading the request: {e}"))
}

fn json<T: serde::Serialize>(value: &T) -> Result<Option<String>, String> {
    serde_json::to_string(value)
        .map(Some)
        .map_err(|e| format!("writing the answer: {e}"))
}
