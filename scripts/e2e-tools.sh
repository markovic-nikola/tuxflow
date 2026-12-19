#!/usr/bin/env bash
# The remote e2e scenarios need sshd and tmux. Where they are not installed
# (and there is no root to install them), this unpacks Ubuntu's packages
# into target/e2e-tools without installing anything; the harness looks
# there after the system paths. CI installs the packages instead.
set -euo pipefail
cd "$(dirname "$0")/.."
dest="$PWD/target/e2e-tools"
mkdir -p "$dest/debs"
cd "$dest/debs"
apt-get download openssh-server openssh-sftp-server tmux libevent-core-2.1-7t64
for deb in *.deb; do dpkg -x "$deb" "$dest"; done
echo "unpacked into $dest: $(ls "$dest"/usr/sbin/sshd "$dest"/usr/bin/tmux)"
