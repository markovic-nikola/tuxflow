#!/usr/bin/env bash
# End-to-end tests: build the release binaries, then drive them under a
# private Xvfb (e2e/src/lib.rs describes the harness). Arguments go to the
# test binary: `scripts/e2e.sh lifecycle`, `scripts/e2e.sh --nocapture`.
# Needs Xvfb; the remote scenarios also need sshd and tmux (skipped, with a
# note, when missing). Artifacts land in target/e2e/<test>/.
set -euo pipefail
cd "$(dirname "$0")/.."

# Idle priority: a cold release build is IO-bound and stalls a desktop.
low=()
command -v ionice >/dev/null && low=(ionice -c3)
low+=(nice -n 19)

# The app's binaries, and tuxflow-host: the binary the app installs on a
# remote host. The e2e "host" is this machine, so a native build serves
# (TUXFLOW_HOST_BIN in the tests); releases ship a static one.
"${low[@]}" cargo build --release --bins -p tuxflow -p tuxflow-host ${CARGO_JOBS:+-j "$CARGO_JOBS"}
"${low[@]}" cargo test -p tuxflow-e2e ${CARGO_JOBS:+-j "$CARGO_JOBS"} -- --ignored "$@"
