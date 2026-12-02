//! One usage read by hand, as the header ring would make it:
//! `cargo run -p tuxflow-core --example usage_check [host]`. No host reads
//! this machine. Prints what each agent CLI has left behind; nothing
//! printed for a provider means its file is not there (Claude Code writes
//! its numbers only through the status line command in `util/usage.rs`).

use std::time::{SystemTime, UNIX_EPOCH};

use tuxflow_core::util::usage;

fn main() {
    let host = std::env::args().nth(1);
    let started = std::time::Instant::now();
    let Some(reading) = usage::read(host.as_deref()) else {
        eprintln!(
            "could not ask {}",
            host.as_deref().unwrap_or("this machine")
        );
        std::process::exit(1);
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    println!("read in {} ms", started.elapsed().as_millis());
    println!(
        "Claude Code status line of the user's own: {}",
        if reading.own_status_line { "yes" } else { "no" }
    );
    // As the app holds them: one entry per account.
    let accounts = usage::merge(reading.accounts);
    for account in &accounts {
        println!(
            "{} {} (account known: {}), sampled {} ago, {}",
            usage::provider_name(account.provider),
            account.label.as_deref().unwrap_or("-"),
            !account.account.is_empty(),
            usage::span(now.saturating_sub(account.sampled_at)),
            if account.in_use {
                "in use"
            } else {
                "no agent running"
            },
        );
        for (name, window) in [("5 hours", account.five_hour), ("week", account.week)] {
            if let Some(w) = window {
                println!(
                    "  {name}: {:.0}% as reported, {:.0}% now",
                    w.used_percent,
                    w.used_at(now)
                );
            }
        }
    }
    if let Some((account, _, used)) = usage::nearest_limit(&accounts, now) {
        println!(
            "ring: {} at {used:.0}%",
            usage::provider_name(account.provider)
        );
    }
}
