//! `tuxflow-host` — a host's TuxFlow data, for the clients that reach the
//! host over ssh: desktops (core `remote/host_store.rs`) and the phone
//! (through the picker). Installed by the desktop as
//! `~/.local/bin/tuxflow-host`, never by hand.
//!
//! ```text
//! tuxflow-host version               {"version":…,"format":…}
//! tuxflow-host get [--since <gen>]   the state; nothing if not newer than <gen>
//! tuxflow-host apply                 {"ops":[…]} on stdin; prints the state
//! tuxflow-host import                the first state on stdin; prints it
//! ```
//!
//! Every answer is one line of JSON on stdout; a refusal is a message on
//! stderr and exit status 1. The rules are `tuxflow_model::host`'s: this
//! file only reads arguments and moves JSON. The CLI and its JSON may only
//! GROW — the desktop never installs an older copy over a newer one, so an
//! older desktop talks to a newer binary.

use std::io::Read;
use std::process::ExitCode;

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
    match args.as_slice() {
        ["version"] => json(&Version {
            version: env!("CARGO_PKG_VERSION").to_string(),
            format: host::FORMAT,
        }),
        ["get"] => json(&host::read(&dir)?),
        ["get", "--since", generation] => {
            let since: u64 = generation
                .parse()
                .map_err(|_| format!("not a generation: {generation}"))?;
            let snapshot = host::read(&dir)?;
            if snapshot.exists && snapshot.state.generation <= since {
                return Ok(None);
            }
            json(&snapshot)
        }
        ["apply"] => {
            let request: ApplyRequest = stdin_json()?;
            json(&host::apply(&dir, &request.ops)?)
        }
        ["import"] => {
            let first: HostState = stdin_json()?;
            json(&host::import(&dir, &first)?)
        }
        _ => Err("usage: tuxflow-host version | get [--since <gen>] | apply | import".into()),
    }
}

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
