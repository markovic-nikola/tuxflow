//! TuxFlow's data model: the config and schedule types, the files they
//! live in, and the calendar rules — everything a host-side tool needs to
//! read and change a project's data, without the rest of `tuxflow-core`.
//!
//! `tuxflow-core` re-exports these modules at the same paths
//! (`config::schedule`, `util::due`, …), so the app's imports never
//! mention this crate. Keep its dependencies to plain Rust: it is meant to
//! build as a small static binary for any host (design/host-owned-state.md).

pub mod agent_turn;

pub mod config {
    pub mod persist;
    pub mod projects;
    pub mod schedule;
    pub mod schema;
}

pub mod host;

pub mod util {
    pub mod due;
}
