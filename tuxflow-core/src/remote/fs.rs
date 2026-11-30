use std::path::PathBuf;
use std::process::Command;

use super::{sh_quote, ssh_mux_options};

/// Read cap for remote files — marker files (package.json, tuxflow.toml, …)
/// are small; this guards against `cat`-ing something huge over the wire.
const REMOTE_READ_CAP: &str = "262144";

/// Minimal project-filesystem abstraction: exactly what config loading and
/// stack detection need. Paths are relative to the project root.
pub trait ProjectFs: Send + Sync {
    fn read_to_string(&self, rel: &str) -> std::io::Result<String>;
    fn exists(&self, rel: &str) -> bool;
    /// Batched existence check — one round trip over ssh for detection's marker files.
    fn exists_many(&self, rels: &[&str]) -> Vec<bool> {
        rels.iter().map(|r| self.exists(r)).collect()
    }
    /// Like `exists_many`, but only counts non-empty regular files. Icon
    /// detection needs this — Laravel ships a 0-byte favicon.ico
    /// placeholder that would otherwise win the candidate scan and render
    /// nothing.
    fn exists_many_nonempty(&self, rels: &[&str]) -> Vec<bool> {
        self.exists_many(rels)
    }
}

/// Check a directory exists on `host`, distinguishing "no such dir"
/// (Ok(false)) from connection/auth failure (Err). ssh exits 255 on its own
/// errors; the remote `test` exits 0/1. BatchMode so this never hangs on a
/// password prompt — callers surface Err as "authenticate first".
pub fn remote_dir_exists(host: &str, dir: &str) -> Result<bool, String> {
    let out = Command::new("ssh")
        .args(ssh_mux_options())
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .arg(host)
        .arg("--")
        .arg(format!("test -d {}", sh_quote(dir)))
        .output()
        .map_err(|e| format!("Failed to run ssh: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(format!(
            "Could not connect to {host}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )),
    }
}

/// The login directory on `host` — where an `ssh host` lands — or `None`
/// when the host can't be reached. For prefilling the add-remote path
/// field, so a project is one completion away. Call from a worker thread.
pub fn remote_home(host: &str) -> Option<String> {
    let out = Command::new("ssh")
        .args(ssh_mux_options())
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .arg(host)
        .arg("--")
        .arg("pwd")
        .output()
        .ok()?;
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && dir.starts_with('/')).then_some(dir)
}

/// Raw `ls -1dp` over ssh for `prefix*`: absolute paths, dirs marked with a
/// trailing '/'. `remote_filter` is a grep -iE pattern applied on the host
/// BEFORE the result cap — filtering after `head` would let unwanted
/// entries eat the whole budget (a project root full of .md/.json files
/// would starve out the directories). Call from a worker thread only.
fn list_remote_raw(
    host: &str,
    prefix: &str,
    remote_filter: Option<&str>,
    limit: u32,
) -> Vec<String> {
    // Quote the typed prefix but leave the glob star outside the quotes so
    // the remote shell expands it. -d: don't descend, -p: mark dirs with
    // '/', -L: mark a symlink by its TARGET's type — without it `-d` lstats
    // and a symlink to a directory loses its '/', so the grep drops it while
    // the local twin (whose `is_dir()` follows links) offers it. The sort is
    // explicit and C-collated because the ORDER here is the remote shell's
    // glob expansion under the host's locale, which en_US-sorts case-
    // insensitively; with more matches than `limit`, a collation mismatch
    // against the local twin's byte-order sort keeps a different SET, not
    // just a different order.
    let filter = remote_filter
        .map(|pat| format!(" | grep -iE {}", sh_quote(pat)))
        .unwrap_or_default();
    let cmd = format!(
        "ls -1dpL -- {}* 2>/dev/null{filter} | LC_ALL=C sort | head -n {limit}",
        sh_quote(prefix)
    );
    let out = Command::new("ssh")
        .args(ssh_mux_options())
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .arg(host)
        .arg("--")
        .arg(cmd)
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|l| l.starts_with('/'))
            // Typing a trailing dot globs `.*`, and the shell expands that
            // to `.` and `..` as well — real completions locally never
            // contain either (read_dir yields neither), so parity says
            // drop them here too.
            .filter(|l| !l.ends_with("/./") && !l.ends_with("/../"))
            .map(str::to_string)
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// List remote directories whose absolute path starts with `prefix` (which
/// may end mid-name). Used by the add-remote-project path autocompletion.
pub fn list_remote_dirs(host: &str, prefix: &str) -> Vec<String> {
    list_remote_raw(host, prefix, Some("/$"), DIR_SUGGESTION_LIMIT)
}

/// How many completions a path field offers. Shared by both halves so a
/// local project's dropdown is never a different length than a remote one's.
const DIR_SUGGESTION_LIMIT: u32 = 10;

/// Local twin of [`list_remote_dirs`], with a deliberately identical
/// contract: absolute paths, a trailing `/` on every entry, prefix matched
/// mid-name, sorted, capped.
///
/// This mirrors `ls -1dp -- <prefix>*` rather than doing anything cleverer,
/// so one completion widget can drive both halves of the add-project dialog
/// without caring which side of an ssh connection the path lives on. That
/// includes glob's dotfile rule — a bare `*` does not match `.config`, so
/// hidden directories surface only once the user types the leading dot.
pub fn list_local_dirs(prefix: &str) -> Vec<String> {
    list_local_raw(prefix, None, DIR_SUGGESTION_LIMIT)
}

/// The shared local walk behind [`list_local_dirs`] and
/// [`list_local_icon_paths`]: directories always survive (marked with the
/// trailing '/'); plain files only when `keep_file` accepts their name.
fn list_local_raw(
    prefix: &str,
    keep_file: Option<&dyn Fn(&str) -> bool>,
    limit: u32,
) -> Vec<String> {
    // Split at the last '/': everything through it is the directory to read,
    // the tail is the partial name being completed.
    let split = match prefix.rfind('/') {
        Some(i) => i + 1,
        None => return Vec::new(), // only absolute paths complete
    };
    let (parent, partial) = prefix.split_at(split);

    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with(partial) {
                return None;
            }
            if partial.is_empty() && name.starts_with('.') {
                return None;
            }
            // `is_dir()` follows symlinks, matching the remote command's
            // `-L`: a symlink to a directory is a directory on both halves.
            if e.path().is_dir() {
                return Some(format!("{parent}{name}/"));
            }
            match keep_file {
                Some(keep) if keep(&name) => Some(format!("{parent}{name}")),
                _ => None,
            }
        })
        .collect();
    out.sort();
    out.truncate(limit as usize);
    out
}

/// Directory completions for either half of the add-project dialog:
/// `host` present means the path lives on the other end of an ssh
/// connection. Blocking either way — worker threads only.
pub fn list_dirs(host: Option<&str>, prefix: &str) -> Vec<String> {
    match host {
        Some(host) => list_remote_dirs(host, prefix),
        None => list_local_dirs(prefix),
    }
}

/// Directories (for descending) plus image files — the completion set for
/// the icon pickers. The cap is generous because those pickers scroll
/// rather than dropping down: a cap tuned to what fits on screen would
/// hide entries in any directory bigger than the viewport.
const ICON_SUGGESTION_LIMIT: u32 = 100;

/// The extensions the icon pickers offer, case-insensitively — must stay in
/// step with the remote grep in [`list_remote_icon_paths`].
fn is_image_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["svg", "png", "webp", "ico", "jpg", "jpeg"]
        .iter()
        .any(|ext| {
            lower
                .strip_suffix(ext)
                .is_some_and(|stem| stem.ends_with('.'))
        })
}

/// See [`ICON_SUGGESTION_LIMIT`] for the cap's rationale.
pub fn list_remote_icon_paths(host: &str, prefix: &str) -> Vec<String> {
    list_remote_raw(
        host,
        prefix,
        Some(r"(/|\.(svg|png|webp|ico|jpe?g))$"),
        ICON_SUGGESTION_LIMIT,
    )
}

/// Local twin of [`list_remote_icon_paths`], with the same deliberately
/// identical contract the dirs pair keeps: absolute paths, trailing '/' on
/// directories, mid-name prefix match, glob's dotfile rule, byte-order
/// sort, one shared cap — so one completion widget drives both halves.
pub fn list_local_icon_paths(prefix: &str) -> Vec<String> {
    list_local_raw(prefix, Some(&is_image_name), ICON_SUGGESTION_LIMIT)
}

/// Icon-picker completions for either half, like [`list_dirs`]: directories
/// to descend into plus image files to pick. Blocking — worker threads only.
pub fn list_icon_paths(host: Option<&str>, prefix: &str) -> Vec<String> {
    match host {
        Some(host) => list_remote_icon_paths(host, prefix),
        None => list_local_icon_paths(prefix),
    }
}

/// Fetch a remote file's bytes (capped at `max_bytes`) over the shared
/// connection. None on any failure or an empty file. Blocking — worker
/// threads only. Used to pull small assets (project icons) to a local cache.
pub fn fetch_remote_file(host: &str, abs_path: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let out = Command::new("ssh")
        .args(ssh_mux_options())
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .arg(host)
        .arg("--")
        .arg(format!("head -c {} -- {}", max_bytes, sh_quote(abs_path)))
        .output()
        .ok()?;
    if out.status.success() && !out.stdout.is_empty() {
        Some(out.stdout)
    } else {
        None
    }
}

pub struct LocalFs {
    root: PathBuf,
}

impl LocalFs {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl ProjectFs for LocalFs {
    fn read_to_string(&self, rel: &str) -> std::io::Result<String> {
        std::fs::read_to_string(self.root.join(rel))
    }

    fn exists(&self, rel: &str) -> bool {
        self.root.join(rel).exists()
    }

    fn exists_many_nonempty(&self, rels: &[&str]) -> Vec<bool> {
        rels.iter()
            .map(|r| {
                std::fs::metadata(self.root.join(r))
                    .map(|m| m.is_file() && m.len() > 0)
                    .unwrap_or(false)
            })
            .collect()
    }
}

/// Project filesystem on an ssh host, one exec per operation over the
/// shared ControlMaster connection. BatchMode: probes must never hang on
/// an interactive auth prompt — the add-project flow authenticates first.
pub struct SshFs {
    host: String,
    root: String,
}

impl SshFs {
    pub fn new(host: impl Into<String>, root: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            root: root.into(),
        }
    }

    fn ssh_exec(&self, remote_cmd: &str) -> std::io::Result<std::process::Output> {
        Command::new("ssh")
            .args(ssh_mux_options())
            .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
            .arg(&self.host)
            .arg("--")
            .arg(remote_cmd)
            .output()
    }

    fn abs(&self, rel: &str) -> String {
        format!("{}/{}", self.root.trim_end_matches('/'), rel)
    }
}

impl ProjectFs for SshFs {
    fn read_to_string(&self, rel: &str) -> std::io::Result<String> {
        let cmd = format!(
            "head -c {} -- {}",
            REMOTE_READ_CAP,
            sh_quote(&self.abs(rel))
        );
        let out = self.ssh_exec(&cmd)?;
        if !out.status.success() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "ssh read {}:{} failed: {}",
                    self.host,
                    rel,
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            ));
        }
        String::from_utf8(out.stdout)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    fn exists(&self, rel: &str) -> bool {
        let cmd = format!("test -e {}", sh_quote(&self.abs(rel)));
        self.ssh_exec(&cmd)
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn exists_many(&self, rels: &[&str]) -> Vec<bool> {
        self.exists_batch(rels, "-e")
    }

    fn exists_many_nonempty(&self, rels: &[&str]) -> Vec<bool> {
        self.exists_batch(rels, "-s")
    }
}

impl SshFs {
    /// One round trip: `test <flag>` each path, report which passed.
    fn exists_batch(&self, rels: &[&str], test_flag: &str) -> Vec<bool> {
        if rels.is_empty() {
            return Vec::new();
        }
        let quoted: Vec<String> = rels.iter().map(|r| sh_quote(&self.abs(r))).collect();
        let cmd = format!(
            "for f in {}; do test {test_flag} \"$f\" && printf '%s\\n' \"$f\"; done; true",
            quoted.join(" ")
        );
        let Ok(out) = self.ssh_exec(&cmd) else {
            return vec![false; rels.len()];
        };
        let found: std::collections::HashSet<&str> = std::str::from_utf8(&out.stdout)
            .unwrap_or("")
            .lines()
            .collect();
        rels.iter()
            .map(|r| {
                let abs = self.abs(r);
                found.contains(abs.as_str())
            })
            .collect()
    }
}

#[derive(Debug)]
pub enum SnapshotError {
    /// The host answered: the project directory does not exist.
    NoDir,
    /// ssh failed, or the answer was cut short.
    Unreachable(String),
}

/// What [`SshFs::snapshot`] brought back.
pub struct Snapshot {
    pub fs: SnapshotFs,
    /// stdout of each extra command, by the name it was passed under.
    pub extra: std::collections::HashMap<String, Vec<u8>>,
}

/// What [`snapshot_many`] brought back.
pub struct SnapshotBatch {
    /// One per root asked, in order; `None` where the directory is not
    /// there.
    pub roots: Vec<Option<SnapshotFs>>,
    pub extra: std::collections::HashMap<String, Vec<u8>>,
}

/// A project's files as ONE ssh round trip saw them. Every path the
/// snapshot covered answers from memory; anything else asks the host, so a
/// caller that outgrows its manifest gets slower, never wrong.
pub struct SnapshotFs {
    live: SshFs,
    /// Absolute paths the snapshot asked about.
    known: std::collections::HashSet<String>,
    present: std::collections::HashSet<String>,
    contents: std::collections::HashMap<String, String>,
}

/// Fetch in one round trip, for EVERY project root in `roots` on `host`:
/// the content of each of `reads`, the existence of each of `reads` and
/// `exists` (all relative to the root) — plus the output of every `extra`
/// (name, shell command), run once.
///
/// A workspace load pays per round trip (~80 ms each over the mux), and
/// cannot buy its way out with parallelism: the shared connection carries
/// the user's terminals too, and past the host's `MaxSessions` each extra
/// channel is refused and falls back to a whole new connection (~0.8 s).
/// Asked one question at a time, 49 projects took ten seconds to appear;
/// asked together they take one answer.
///
/// The answers come back framed by a per-call boundary line; each section
/// opens with a newline of its own, so a file without a trailing newline
/// still reads back byte for byte. `Err` = ssh failed or the answer was
/// cut short, for all roots alike.
pub fn snapshot_many(
    host: &str,
    roots: &[&str],
    reads: &[&str],
    exists: &[&str],
    extra: &[(&str, &str)],
) -> Result<SnapshotBatch, String> {
    let boundary = format!(
        "--tuxflow-{:016x}-{:x}--",
        super::run_token(),
        super::next_seq()
    );
    let trimmed: Vec<&str> = roots.iter().map(|r| r.trim_end_matches('/')).collect();
    let out = SshFs::new(host, "")
        .ssh_exec(&snapshot_script(&boundary, &trimmed, reads, exists, extra))
        .map_err(|e| format!("Failed to run ssh: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "Could not connect to {host}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let sections = parse_sections(&out.stdout, &boundary);
    if sections.last().map(|(header, _)| *header) != Some("end") {
        return Err(format!("Incomplete answer from {host}"));
    }

    let mut missing = std::collections::HashSet::new();
    let mut present = std::collections::HashSet::new();
    let mut contents = std::collections::HashMap::new();
    let mut extras = std::collections::HashMap::new();
    for (header, body) in sections {
        let (kind, arg) = header.split_once(' ').unwrap_or((header, ""));
        match kind {
            "nodir" => {
                missing.insert(arg);
            }
            "exists" => {
                present.insert(arg);
            }
            // Invalid UTF-8 stays out: the path is known and has no
            // content, which reads as an error — what a live read of it
            // reports too.
            "file" => {
                if let Ok(text) = std::str::from_utf8(body) {
                    contents.insert(arg, text);
                }
            }
            "extra" => {
                extras.insert(arg.to_string(), body.to_vec());
            }
            _ => {}
        }
    }
    let roots = roots
        .iter()
        .zip(&trimmed)
        .map(|(root, trimmed)| {
            if missing.contains(trimmed) {
                return None;
            }
            let live = SshFs::new(host, *root);
            let known: std::collections::HashSet<String> =
                reads.iter().chain(exists).map(|r| live.abs(r)).collect();
            Some(SnapshotFs {
                present: known
                    .iter()
                    .filter(|abs| present.contains(abs.as_str()))
                    .cloned()
                    .collect(),
                contents: known
                    .iter()
                    .filter_map(|abs| Some((abs.clone(), contents.get(abs.as_str())?.to_string())))
                    .collect(),
                known,
                live,
            })
        })
        .collect();
    Ok(SnapshotBatch {
        roots,
        extra: extras,
    })
}

/// The remote half of [`snapshot_many`]. Plain `for`/`test`/`printf` only —
/// it runs under whatever the login shell is — and the roots are looped
/// over, not multiplied into the path lists: a workspace's worth of
/// absolute paths would outgrow what one command line may carry.
fn snapshot_script(
    boundary: &str,
    roots: &[&str],
    reads: &[&str],
    exists: &[&str],
    extra: &[(&str, &str)],
) -> String {
    let open = |kind: &str, arg: &str| {
        format!(
            "printf '\\n%s %s %s\\n' {} {kind} {arg}",
            sh_quote(boundary)
        )
    };
    let quoted = |items: &mut dyn Iterator<Item = &&str>| {
        items.map(|i| sh_quote(i)).collect::<Vec<_>>().join(" ")
    };
    let mut script = String::new();
    for (name, command) in extra {
        script.push_str(&format!("{}; {command}; ", open("extra", &sh_quote(name))));
    }
    if !roots.is_empty() {
        script.push_str(&format!(
            "for r in {}; do if test -d \"$r\"; then ",
            quoted(&mut roots.iter())
        ));
        if !reads.is_empty() || !exists.is_empty() {
            script.push_str(&format!(
                "for f in {}; do test -e \"$r/$f\" && {}; done; ",
                quoted(&mut reads.iter().chain(exists)),
                open("exists", "\"$r/$f\"")
            ));
        }
        if !reads.is_empty() {
            script.push_str(&format!(
                "for f in {}; do test -f \"$r/$f\" && test -r \"$r/$f\" && {{ {}; head -c {REMOTE_READ_CAP} -- \"$r/$f\"; }}; done; ",
                quoted(&mut reads.iter()),
                open("file", "\"$r/$f\"")
            ));
        }
        script.push_str(&format!(
            "true; else {}; fi; done; ",
            open("nodir", "\"$r\"")
        ));
    }
    script.push_str(&open("end", "''"));
    script
}

impl SshFs {
    /// [`snapshot_many`] for this one project.
    pub fn snapshot(
        &self,
        reads: &[&str],
        exists: &[&str],
        extra: &[(&str, &str)],
    ) -> Result<Snapshot, SnapshotError> {
        let batch = snapshot_many(&self.host, &[&self.root], reads, exists, extra)
            .map_err(SnapshotError::Unreachable)?;
        match batch.roots.into_iter().next().flatten() {
            Some(fs) => Ok(Snapshot {
                fs,
                extra: batch.extra,
            }),
            None => Err(SnapshotError::NoDir),
        }
    }
}

/// Split a framed answer into (header, body) pairs. A body ends where the
/// next section's own leading newline begins.
fn parse_sections<'a>(out: &'a [u8], boundary: &str) -> Vec<(&'a str, &'a [u8])> {
    let needle = format!("\n{boundary} ").into_bytes();
    let starts: Vec<usize> = out
        .windows(needle.len())
        .enumerate()
        .filter_map(|(i, w)| (w == needle.as_slice()).then_some(i))
        .collect();
    starts
        .iter()
        .enumerate()
        .filter_map(|(n, &start)| {
            let end = starts.get(n + 1).copied().unwrap_or(out.len());
            let section = &out[start + needle.len()..end];
            let header_len = section.iter().position(|&b| b == b'\n')?;
            let header = std::str::from_utf8(&section[..header_len]).ok()?;
            Some((header.trim_end(), &section[header_len + 1..]))
        })
        .collect()
}

impl ProjectFs for SnapshotFs {
    fn read_to_string(&self, rel: &str) -> std::io::Result<String> {
        let abs = self.live.abs(rel);
        match self.contents.get(&abs) {
            Some(text) => Ok(text.clone()),
            None if self.known.contains(&abs) => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{}:{rel} is not a readable text file", self.live.host),
            )),
            None => self.live.read_to_string(rel),
        }
    }

    fn exists(&self, rel: &str) -> bool {
        let abs = self.live.abs(rel);
        if self.known.contains(&abs) {
            self.present.contains(&abs)
        } else {
            self.live.exists(rel)
        }
    }

    fn exists_many(&self, rels: &[&str]) -> Vec<bool> {
        if rels.iter().all(|r| self.known.contains(&self.live.abs(r))) {
            rels.iter().map(|r| self.exists(r)).collect()
        } else {
            self.live.exists_many(rels)
        }
    }

    fn exists_many_nonempty(&self, rels: &[&str]) -> Vec<bool> {
        self.live.exists_many_nonempty(rels)
    }
}

#[cfg(test)]
mod tests {
    use super::parse_sections;

    #[test]
    fn sections_keep_bodies_byte_for_byte() {
        let out = b"\n--b-- extra sessions\ntf-a\ntf-b\n\n--b-- exists /p/a.json\n\n--b-- file /p/a.json\n{\"no\": \"newline\"}\n--b-- file /p/b\nline\n\n--b-- end \n";
        let sections = parse_sections(out, "--b--");
        assert_eq!(
            sections,
            vec![
                ("extra sessions", &b"tf-a\ntf-b\n"[..]),
                ("exists /p/a.json", &b""[..]),
                ("file /p/a.json", &b"{\"no\": \"newline\"}"[..]),
                ("file /p/b", &b"line\n"[..]),
                ("end", &b""[..]),
            ]
        );
    }

    /// A connection that drops mid-answer leaves no `end`; the caller
    /// reads that as unreachable rather than as a project with no files.
    #[test]
    fn a_cut_answer_has_no_end_section() {
        let sections = parse_sections(b"\n--b-- exists /p/a\n\n--b-- file /p/a\nhal", "--b--");
        assert_ne!(sections.last().map(|s| s.0), Some("end"));
    }
}
