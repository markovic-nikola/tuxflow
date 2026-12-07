//! Files handed to the user: the path an agent names (`send_file` over
//! MCP) resolved on the machine the project lives on, and a remote one
//! fetched into a local folder under a name that overwrites nothing.
//!
//! The opposite direction of `upload_file`: an agent on a host produced a
//! PDF and the user sits somewhere else.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{git::output_within, sh_quote, ssh_mux_options, ssh_permit};

/// The largest file `fetch_file` takes. The file crosses in memory.
pub const MAX_BYTES: u64 = 100 * 1024 * 1024;

/// How long one fetch may run before it is killed.
const FETCH_TIMEOUT: Duration = Duration::from_secs(300);

/// `path` as the agent gave it, made unambiguous: absolute and `~/…` stay,
/// anything else is relative to the project — the one directory the app
/// and the agent both know, since an agent's own cwd never reaches us.
pub fn resolve(project_dir: &str, path: &str) -> String {
    let path = path.trim();
    if path.starts_with('/') || path == "~" || path.starts_with("~/") {
        path.to_string()
    } else {
        format!("{}/{path}", project_dir.trim_end_matches('/'))
    }
}

/// A resolved path on THIS machine (`~` expanded).
pub fn local_path(resolved: &str) -> PathBuf {
    match resolved.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(resolved),
    }
}

/// A resolved path as a word in a host's shell: quoted whole, except a
/// leading `~/`, which quoting would stop the shell from expanding.
fn shell_word(resolved: &str) -> String {
    match resolved.strip_prefix("~/") {
        Some(rest) => format!("\"$HOME\"/{}", sh_quote(rest)),
        None => sh_quote(resolved),
    }
}

/// The script that prints the file, refusing anything but a regular file
/// within the size limit — with the reason on stderr, which is what the
/// agent is told.
fn fetch_script(resolved: &str, limit: u64) -> String {
    format!(
        "f={f}; [ -f \"$f\" ] || {{ echo \"not a file: $f\" >&2; exit 2; }}; \
         s=$(wc -c < \"$f\") || exit 2; \
         [ \"$s\" -le {limit} ] || {{ echo \"$f is $s bytes; the limit is {limit}\" >&2; exit 3; }}; \
         cat -- \"$f\"",
        f = shell_word(resolved)
    )
}

/// The file's own name, safe as a local file name.
fn file_name(resolved: &str) -> String {
    let name: String = resolved
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_control() { '_' } else { c })
        .collect();
    if name.is_empty() || name == "." || name == ".." || name == "~" {
        "file".into()
    } else {
        name
    }
}

/// `name`, then `stem (1).ext`, `stem (2).ext`… — what a browser does.
fn candidate(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_string();
    }
    // A leading dot is part of the name, not an extension separator.
    match name.rfind('.').filter(|&i| i > 0) {
        Some(dot) => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        None => format!("{name} ({n})"),
    }
}

/// Write `bytes` into `dir` under the first free name. `create_new` makes
/// the claim atomic, so two files arriving together cannot share a name
/// and nothing that already exists is replaced.
pub fn save_unique(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for n in 0..10_000 {
        let path = dir.join(candidate(name, n));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                return file.write_all(bytes).map(|()| path.clone()).map_err(|e| {
                    let _ = std::fs::remove_file(&path);
                    format!("{}: {e}", path.display())
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err(format!("no free name for {name} in {}", dir.display()))
}

/// Copy the local file `path` into `dir` under a free name, within the
/// same size limit a fetch has.
pub fn copy_unique(path: &Path, dir: &Path) -> Result<PathBuf, String> {
    let size = std::fs::metadata(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    if size > MAX_BYTES {
        return Err(format!(
            "{} is {size} bytes; the limit is {MAX_BYTES}",
            path.display()
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    save_unique(dir, &file_name(&path.to_string_lossy()), &bytes)
}

/// Fetch the file at `resolved` (see [`resolve`]) from `host` into `dir`;
/// returns where it landed. Blocking — call from a worker thread.
pub fn fetch_file(host: &str, resolved: &str, dir: &Path) -> Result<PathBuf, String> {
    let _permit = ssh_permit();
    let mut cmd = std::process::Command::new("ssh");
    cmd.args(ssh_mux_options())
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .arg(host)
        .arg("--")
        .arg(fetch_script(resolved, MAX_BYTES));
    let out = output_within(cmd, FETCH_TIMEOUT).map_err(|e| format!("ssh failed: {e}"))?;
    if !out.status.success() {
        let reason = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if reason.is_empty() {
            format!("could not read {resolved} on {host}")
        } else {
            reason
        });
    }
    save_unique(dir, &file_name(resolved), &out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_resolve_against_the_project_and_others_stay() {
        assert_eq!(
            resolve("/srv/app", "out/report.pdf"),
            "/srv/app/out/report.pdf"
        );
        assert_eq!(resolve("/srv/app/", "report.pdf"), "/srv/app/report.pdf");
        assert_eq!(resolve("/srv/app", "/tmp/a b.pdf"), "/tmp/a b.pdf");
        assert_eq!(resolve("/srv/app", " ~/x.pdf\n"), "~/x.pdf");
    }

    #[test]
    fn a_home_path_stays_expandable_and_everything_else_is_quoted() {
        assert_eq!(shell_word("~/it's.pdf"), r#""$HOME"/'it'\''s.pdf'"#);
        assert_eq!(shell_word("/tmp/$(id).pdf"), "'/tmp/$(id).pdf'");
        // A `~` that is not the home prefix is an ordinary character.
        assert_eq!(shell_word("/tmp/~/x"), "'/tmp/~/x'");
    }

    #[test]
    fn names_count_up_before_the_extension() {
        assert_eq!(candidate("report.pdf", 0), "report.pdf");
        assert_eq!(candidate("report.pdf", 2), "report (2).pdf");
        assert_eq!(candidate("a.tar.gz", 1), "a.tar (1).gz");
        assert_eq!(candidate("Makefile", 1), "Makefile (1)");
        assert_eq!(candidate(".env", 1), ".env (1)");
        assert_eq!(file_name("/srv/app/out/report.pdf"), "report.pdf");
        assert_eq!(file_name("/"), "file");
    }

    #[test]
    fn an_existing_download_is_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("tuxflow-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = save_unique(&dir, "report.pdf", b"one").unwrap();
        let second = save_unique(&dir, "report.pdf", b"two").unwrap();
        assert_eq!(first, dir.join("report.pdf"));
        assert_eq!(second, dir.join("report (1).pdf"));
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        let third = copy_unique(&first, &dir).unwrap();
        assert_eq!(third, dir.join("report (2).pdf"));
        assert_eq!(std::fs::read(&third).unwrap(), b"one");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The host script, run by a local `sh`: it is what decides what a
    /// fetch refuses.
    #[test]
    fn the_script_prints_a_file_and_refuses_directories_and_oversize() {
        let dir = std::env::temp_dir().join(format!("tuxflow-dls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("it's a file.txt");
        std::fs::write(&file, b"hello\0world").unwrap();
        let run = |path: &str, limit: u64| {
            std::process::Command::new("sh")
                .args(["-c", &fetch_script(path, limit)])
                .output()
                .unwrap()
        };
        let ok = run(file.to_str().unwrap(), MAX_BYTES);
        assert!(ok.status.success());
        assert_eq!(ok.stdout, b"hello\0world");
        let big = run(file.to_str().unwrap(), 4);
        assert_eq!(big.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&big.stderr).contains("limit is 4"));
        let not_file = run(dir.to_str().unwrap(), MAX_BYTES);
        assert_eq!(not_file.status.code(), Some(2));
        assert!(not_file.stdout.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
