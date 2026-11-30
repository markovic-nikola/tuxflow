//! Time the launch-time probe of every remote project, as a workspace load
//! runs it: one worker per project, throttled by the shared ssh permits.
//! Read-only on the host.
//!
//! ```sh
//! cargo run --release --example probe_check                  # projects.toml's remote projects
//! cargo run --release --example probe_check -- ssh://host/dir ...
//! ```

use std::time::Instant;

use tuxflow_core::config::projects::SavedProjects;
use tuxflow_core::remote::ProjectLocation;
use tuxflow_core::remote::probe::probe_remote;

fn main() {
    let mut keys: Vec<String> = std::env::args().skip(1).collect();
    if keys.is_empty() {
        keys = SavedProjects::load().directories;
    }
    let started = Instant::now();
    let workers: Vec<_> = keys
        .into_iter()
        .filter_map(|key| match ProjectLocation::parse(&key) {
            ProjectLocation::Ssh { host, dir } => Some((key, host, dir)),
            ProjectLocation::Local(_) => None,
        })
        .map(|(key, host, dir)| {
            std::thread::spawn(move || {
                let result = probe_remote(&host, &dir, false);
                (key, started.elapsed(), result)
            })
        })
        .collect();

    let total = workers.len();
    for worker in workers {
        let (key, at, result) = worker.join().expect("probe worker panicked");
        match result {
            Ok(probe) => {
                let names: Vec<String> = match &probe.config {
                    Some(config) => config.process.iter().map(|p| p.name.clone()).collect(),
                    None => probe
                        .stacks
                        .iter()
                        .flat_map(|s| s.suggested_processes.iter().map(|p| p.name.clone()))
                        .collect(),
                };
                println!(
                    "{:>6.2}s  {key}  [{}] live={}",
                    at.as_secs_f32(),
                    names.join(","),
                    probe.live_sessions.len()
                );
            }
            Err(e) => println!("{:>6.2}s  {key}  FAILED: {e}", at.as_secs_f32()),
        }
    }
    println!(
        "{total} remote projects probed in {:.2}s",
        started.elapsed().as_secs_f32()
    );
}
