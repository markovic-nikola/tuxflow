//! A user-mode sshd standing in for a remote host, so the remote pipeline
//! (probe, tmux-wrapped spawns, reattach, reconnect, tunnels, the MCP
//! forward) runs with no server and no root.
//!
//! The "host" is this machine seen through `ssh e2ehost`: sshd on a free
//! loopback port with its own host key, a sandbox user key, and — the
//! part that keeps the run off the user's account — `SetEnv` giving every
//! session a HOME of its own (`<root>/rh`), a private `TMUX_TMPDIR` (the
//! app's `tmux -L tuxflow` server is per sandbox, never the user's) and
//! the sandbox marker. sshd reads `~/.ssh/config` through passwd, not
//! `$HOME`, so the app reaches it through an `ssh` wrapper in the
//! sandbox's bin that adds `-F`.
//!
//! sshd and tmux come from the system, or from `target/e2e-tools`
//! (`scripts/e2e-tools.sh` unpacks them there). Missing → `Host::start`
//! returns `None` and the test skips with a note, unless
//! `TUXFLOW_E2E_REQUIRE_REMOTE` is set (CI), where that is a failure.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use crate::{E2e, wait_until, workspace, write};

pub const HOST: &str = "e2ehost";

pub struct Host {
    sshd: Child,
    pub home: PathBuf,
    tmux_tmpdir: PathBuf,
    path: String,
    tmux_lib: Option<PathBuf>,
}

fn tools() -> PathBuf {
    workspace().join("target/e2e-tools")
}

fn find_sshd() -> Option<PathBuf> {
    std::env::var_os("TUXFLOW_E2E_SSHD")
        .map(PathBuf::from)
        .into_iter()
        .chain([
            PathBuf::from("/usr/sbin/sshd"),
            tools().join("usr/sbin/sshd"),
        ])
        .find(|p| p.is_file())
}

fn system_tmux() -> bool {
    ["/usr/local/bin/tmux", "/usr/bin/tmux", "/bin/tmux"]
        .iter()
        .any(|p| Path::new(p).is_file())
}

fn keygen(path: &Path) {
    let ok = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(path)
        .status()
        .expect("ssh-keygen")
        .success();
    assert!(ok, "ssh-keygen failed");
}

impl Host {
    pub fn start(e: &E2e) -> Option<Host> {
        let required = std::env::var_os("TUXFLOW_E2E_REQUIRE_REMOTE").is_some();
        let skip = |why: &str| {
            assert!(!required, "remote e2e required but {why}");
            eprintln!(
                "SKIPPED {}: {why} (scripts/e2e-tools.sh unpacks sshd and tmux)",
                e.name
            );
            None
        };
        let Some(sshd) = find_sshd() else {
            return skip("no sshd");
        };
        let local_tmux = tools().join("usr/bin/tmux");
        let tmux_lib = if system_tmux() {
            None
        } else if local_tmux.is_file() {
            Some(tools().join("usr/lib/x86_64-linux-gnu"))
        } else {
            return skip("no tmux");
        };
        if !Path::new("/usr/bin/ssh").is_file() {
            return skip("no ssh client");
        }

        let root = &e.root;
        let home = root.join("rh");
        let tmux_tmpdir = root.join("t");
        let hostbin = root.join("hostbin");
        let dir = root.join("sshd");
        for d in [&home, &tmux_tmpdir, &hostbin, &dir, &e.home.join(".ssh")] {
            std::fs::create_dir_all(d).unwrap();
        }
        if let Some(lib) = &tmux_lib {
            let wrapper = hostbin.join("tmux");
            write(
                &wrapper,
                &format!(
                    "#!/bin/sh\nLD_LIBRARY_PATH={} exec {} \"$@\"\n",
                    lib.display(),
                    local_tmux.display()
                ),
            );
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = format!("{}:/usr/local/bin:/usr/bin:/bin", hostbin.display());

        // The host's dotfiles: PATH and TMUX_TMPDIR again for shells that
        // rebuild their environment (zsh's /etc files), a .zshrc so an
        // interactive zsh does not park in its new-user wizard, and no
        // sudo hint.
        let profile = format!(
            "export PATH={path}\nexport TMUX_TMPDIR={}\n",
            tmux_tmpdir.display()
        );
        for f in [".zshenv", ".profile", ".bashrc"] {
            write(&home.join(f), &profile);
        }
        for f in [".zshrc", ".hushlogin"] {
            write(&home.join(f), "");
        }

        keygen(&dir.join("host_key"));
        let key = e.home.join(".ssh/id_ed25519");
        keygen(&key);
        std::fs::copy(key.with_extension("pub"), dir.join("authorized_keys")).unwrap();

        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        write(
            &dir.join("sshd_config"),
            &format!(
                "Port {port}\nListenAddress 127.0.0.1\n\
                 HostKey {d}/host_key\nPidFile {d}/sshd.pid\n\
                 AuthorizedKeysFile {d}/authorized_keys\n\
                 StrictModes no\nUsePAM no\nPasswordAuthentication no\n\
                 KbdInteractiveAuthentication no\nPubkeyAuthentication yes\n\
                 AllowTcpForwarding yes\nAllowStreamLocalForwarding yes\n\
                 StreamLocalBindUnlink yes\nPrintMotd no\nLogLevel ERROR\n\
                 SetEnv HOME={h} TMUX_TMPDIR={t} PATH={path} TUXFLOW_E2E_SANDBOX={r}\n",
                d = dir.display(),
                h = home.display(),
                t = tmux_tmpdir.display(),
                r = root.display(),
            ),
        );
        let log = std::fs::File::create(e.artifacts.join("sshd.log")).unwrap();
        let child = Command::new(&sshd)
            .args(["-D", "-e", "-f"])
            .arg(dir.join("sshd_config"))
            .env_clear()
            .env("PATH", &path)
            .env("TUXFLOW_E2E_SANDBOX", root)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .expect("start sshd");
        wait_until("sshd to listen", Duration::from_secs(10), || {
            std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
        });

        let user = Command::new("id").arg("-un").output().expect("id -un");
        let user = String::from_utf8_lossy(&user.stdout).trim().to_string();
        // The host's own block, then the sandbox-wide options under
        // `Host *`: a connection by address (what picking the alias in the
        // Add SSH form makes) skips the host-key prompt too, and the app's
        // config parser skips wildcard blocks, so its picker lists the
        // alias alone.
        let config = e.home.join(".ssh/config");
        write(
            &config,
            &format!(
                "Host {HOST}\n  HostName 127.0.0.1\n  Port {port}\n  User {user}\n\
                 \x20 IdentityFile {}\n  IdentitiesOnly yes\n\
                 Host *\n  StrictHostKeyChecking no\n  UserKnownHostsFile /dev/null\n\
                 \x20 GlobalKnownHostsFile /dev/null\n  LogLevel ERROR\n",
                key.display()
            ),
        );
        e.script(
            "ssh",
            &format!("exec /usr/bin/ssh -F {} \"$@\"", config.display()),
        );

        let host = Host {
            sshd: child,
            home,
            tmux_tmpdir,
            path,
            tmux_lib,
        };
        // The session environment is what keeps the run off the user's
        // account: prove it before the app connects.
        let env = host.ssh(e, "echo $HOME $TMUX_TMPDIR");
        assert_eq!(
            env,
            format!("{} {}", host.home.display(), host.tmux_tmpdir.display()),
            "sshd's SetEnv did not reach the session"
        );
        Some(host)
    }

    /// Runs `command` on the host through the sandbox's ssh wrapper.
    pub fn ssh(&self, e: &E2e, command: &str) -> String {
        let out = crate::output(
            Command::new(e.root.join("bin/ssh"))
                .args(["-o", "BatchMode=yes", HOST, command])
                .env("TUXFLOW_E2E_SANDBOX", &e.root),
        )
        .expect("ssh");
        assert!(
            out.status.success(),
            "ssh {command:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// `tmux -L tuxflow …` against the app's server on the host.
    pub fn tmux(&self, args: &[&str]) -> Option<String> {
        let mut cmd = Command::new("tmux");
        cmd.args(["-L", "tuxflow"])
            .args(args)
            .env("PATH", &self.path)
            .env("TMUX_TMPDIR", &self.tmux_tmpdir);
        if let Some(lib) = &self.tmux_lib {
            cmd.env("LD_LIBRARY_PATH", lib);
        }
        let out = crate::output(&mut cmd).ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Drops every connection to the host at once — what a dead network
    /// link does — by killing sshd's per-connection processes: the
    /// listener's children (`sshd: user [priv]`) AND their sshd children
    /// (`sshd: user@pts/N`), which hold the socket and outlive a killed
    /// monitor, reparented to init, leaving the connection up. The
    /// sessions' own programs are left to notice the hang-up, as they
    /// would; the listener stays, so the app can reconnect.
    pub fn drop_connections(&self) -> usize {
        let mut procs = Vec::new();
        for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            // `pid (comm) state ppid …`; comm stays "sshd" (or
            // "sshd-session") under the retitled command line.
            let Some((head, rest)) = stat.rsplit_once(") ") else {
                continue;
            };
            let comm = head.split_once(" (").map_or("", |(_, c)| c).to_string();
            let ppid = rest
                .split_whitespace()
                .nth(1)
                .and_then(|p| p.parse::<u32>().ok());
            procs.push((pid, ppid, comm));
        }
        let monitors: Vec<u32> = procs
            .iter()
            .filter(|(_, ppid, _)| *ppid == Some(self.sshd.id()))
            .map(|(pid, ..)| *pid)
            .collect();
        let mut pids: Vec<String> = procs
            .iter()
            .filter(|(_, ppid, comm)| {
                ppid.is_some_and(|p| monitors.contains(&p)) && comm.starts_with("sshd")
            })
            .map(|(pid, ..)| pid.to_string())
            .collect();
        pids.extend(monitors.iter().map(u32::to_string));
        if !pids.is_empty() {
            let _ = Command::new("kill").arg("-KILL").args(&pids).status();
        }
        monitors.len()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.sshd.kill();
        let _ = self.sshd.wait();
    }
}
