//! How much of each agent subscription's limit is used: the numbers behind
//! the header's usage ring.
//!
//! Nothing here talks to a provider. Each agent CLI already learns its own
//! limits as it works and leaves them on the machine it runs on, so one
//! small shell script ([`READ_SCRIPT`]) collects those files — run with
//! `sh -c` here, or over the shared ssh connection on a host — and
//! [`parse_reading`] turns its output into [`AccountUsage`] values:
//!
//! - **Codex** writes a `rate_limits` block into its session rollout files
//!   (`~/.codex/sessions/…/rollout-*.jsonl`) with every token count.
//! - **Claude Code** hands the same numbers to its status line command;
//!   [`CLAUDE_STATUSLINE`] is one that saves them where the script looks.
//!
//! A limit belongs to an ACCOUNT, not to a machine or an agent row: the
//! same login on the desktop and on a host is one entry, and
//! [`merge`] keeps whichever machine heard from the provider last.

use std::time::Duration;

use super::agents::AgentKind;

/// One rate-limit window as the provider last reported it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// 0–100, as reported.
    pub used_percent: f32,
    /// Unix seconds at which the window starts over, when known.
    pub resets_at: Option<u64>,
}

impl Window {
    /// The share in use at `now` (Unix seconds): a window whose reset has
    /// passed is empty, whatever the stale sample says. This is what lets
    /// the ring fall back by itself while every agent is idle.
    pub fn used_at(&self, now: u64) -> f32 {
        match self.resets_at {
            Some(reset) if reset <= now => 0.0,
            _ => self.used_percent.clamp(0.0, 100.0),
        }
    }
}

/// One account's limits, as last seen on some machine.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountUsage {
    pub provider: AgentKind,
    /// The provider's own account id; empty when the machine did not say,
    /// in which case the machine itself stands in (see [`AccountUsage::key`]).
    pub account: String,
    /// Something a person recognises the account by (an email), if any.
    pub label: Option<String>,
    /// Where it was read: `None` for this machine, else the ssh host.
    pub host: Option<String>,
    pub five_hour: Option<Window>,
    pub week: Option<Window>,
    /// Unix seconds at which the provider reported these numbers.
    pub sampled_at: u64,
    /// An agent is running under this account on some machine that was
    /// read. Also `true` wherever that cannot be told: Codex, and a
    /// machine on which no Claude Code process was found at all.
    pub in_use: bool,
}

impl AccountUsage {
    /// What makes two readings the same account.
    pub fn key(&self) -> (u8, String) {
        let account = if self.account.is_empty() {
            format!("@{}", self.host.as_deref().unwrap_or(""))
        } else {
            self.account.clone()
        };
        (provider_rank(self.provider), account)
    }

    /// Nothing left to say at `now`: every window it reported has since
    /// started over. An account's file outlives its use (a login switched
    /// away from, a CLI not opened for months), and what remains would
    /// read as "0 % used" forever.
    pub fn expired(&self, now: u64) -> bool {
        let mut windows = self.five_hour.iter().chain(self.week.iter()).peekable();
        windows.peek().is_some() && windows.all(|w| w.resets_at.is_some_and(|at| at <= now))
    }

    /// How old the sample is at `now`, once that is worth saying
    /// ([`AGED_AFTER`]); `None` for a fresh one or an unknown time.
    pub fn aged(&self, now: u64) -> Option<u64> {
        let age = now.checked_sub(self.sampled_at)?;
        (self.sampled_at > 0 && age >= AGED_AFTER.as_secs()).then_some(age)
    }

    /// The fuller of the two windows at `now`: the one that will stop the
    /// user first, and so the one worth drawing.
    pub fn tightest(&self, now: u64) -> Option<(WindowKind, f32)> {
        let five = self
            .five_hour
            .map(|w| (WindowKind::FiveHour, w.used_at(now)));
        let week = self.week.map(|w| (WindowKind::Week, w.used_at(now)));
        match (five, week) {
            (Some(a), Some(b)) => Some(if b.1 > a.1 { b } else { a }),
            (a, b) => a.or(b),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    FiveHour,
    Week,
}

/// Display order of providers, and the stable half of an account's key.
fn provider_rank(kind: AgentKind) -> u8 {
    match kind {
        AgentKind::Claude => 0,
        AgentKind::Codex => 1,
        AgentKind::Gemini => 2,
        AgentKind::OpenCode => 3,
        AgentKind::Unknown => 4,
    }
}

/// Does this agent leave limits behind that [`READ_SCRIPT`] can collect?
/// Gemini and OpenCode do not: OpenCode fronts whichever provider it was
/// configured with, so it has spend but no single limit.
pub fn reports_usage(kind: AgentKind) -> bool {
    matches!(kind, AgentKind::Claude | AgentKind::Codex)
}

pub fn provider_name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "Claude",
        AgentKind::Codex => "Codex",
        AgentKind::Gemini => "Gemini",
        AgentKind::OpenCode => "OpenCode",
        AgentKind::Unknown => "Agent",
    }
}

/// The share at which a window is drawn as a warning. One constant for the
/// ring and the card, so they cannot disagree about what "nearly out" is.
pub const WARN_PERCENT: f32 = 60.0;

/// The share at which it is drawn as nearly spent.
pub const CRIT_PERCENT: f32 = 90.0;

/// A sample older than this is shown with its age. Limits move with use
/// from anywhere (the provider's own apps included) while an idle agent's
/// file stands still, and an agent without the status line never writes.
pub const AGED_AFTER: Duration = Duration::from_secs(15 * 60);

/// A length of time for a person: "under a minute", "12 min", "1 h 12 min",
/// "3 d 4 h". Relative on purpose — a reset shown as a clock time would
/// need the viewer's time zone, and "in how long" is the question anyway.
pub fn span(seconds: u64) -> String {
    let (d, h, m) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
    );
    match (d, h, m) {
        (0, 0, 0) => "under a minute".into(),
        (0, 0, m) => format!("{m} min"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

/// How long after an agent goes quiet its machine is read: the CLI writes
/// its numbers as the turn ends, so reading on the same tick would be one
/// turn behind.
pub const AFTER_TURN: Duration = Duration::from_secs(3);

/// The fallback cadence while some reporting agent runs. Covers what no
/// local turn announces: the same account used from a phone or another
/// machine.
pub const POLL_INTERVAL: Duration = Duration::from_secs(300);

/// A reading older than this is not asked for again by a turn ending —
/// several agents finishing together share one read per machine.
pub const MIN_GAP: Duration = Duration::from_secs(10);

/// Where Claude Code's status line saves what it was handed, relative to
/// `$HOME`: one file per ACCOUNT, `claude-<account id>.usage`. A macro so
/// the writer and the reader below are built from the same literal.
macro_rules! usage_dir {
    () => {
        ".cache/tuxflow/usage"
    };
}

/// Shell that names the login behind the `.claude.json` at `$j`: its
/// account id into `$a`, its email into `$e`, both as grep cut them out
/// ([`grepped_value`] reads them). Shared by the writer and the reader.
macro_rules! claude_who {
    () => {
        r#"a=$(grep -o '"accountUuid"[^,}]*' "$j" 2>/dev/null | head -n 1); e=$(grep -o '"emailAddress"[^,}]*' "$j" 2>/dev/null | head -n 1)"#
    };
}

/// A `statusLine` command for Claude Code that prints nothing and saves
/// the JSON it is handed, which is the only place Claude Code exposes a
/// subscriber's limits. Inline shell, so there is nothing to install on a
/// host.
///
/// The file is the account's, named and stamped by the command itself:
/// it runs in the agent's environment, so `CLAUDE_CONFIG_DIR` says which
/// login this agent is (`claude` beside a `cc` alias pointing at a second
/// config directory is two accounts on one machine), and that directory's
/// `.claude.json` names the account. Until 0.2.41 there was one file per
/// machine and the reader guessed the account from the default directory:
/// two logins overwrote each other, under the wrong name. What it writes
/// are [`parse_reading`]'s own record lines. An update without
/// `rate_limits` (every one before a session's first reply) is dropped
/// rather than saved over a good reading, and the file is renamed into
/// place so a reader never sees half of it.
pub const CLAUDE_STATUSLINE: &str = concat!(
    r#"d="$HOME/"#,
    usage_dir!(),
    r#""; j="${CLAUDE_CONFIG_DIR:-$HOME}/.claude.json"; "#,
    claude_who!(),
    r#"; n=$(printf %s "$a" | tr -cd 'a-zA-Z0-9-'); f="$d/claude-${n#accountUuid}.usage"; mkdir -p "$d"; { echo "claude-account $a"; echo "claude-email $e"; printf 'claude '; tr -d '\n'; echo; } > "$f.$$"; if grep -q '"rate_limits"' "$f.$$"; then mv "$f.$$" "$f"; else rm -f "$f.$$"; fi"#
);

/// Collects every usage file on a machine in one go. Output is one record
/// per line, `<tag> <payload>`, parsed by [`parse_reading`]; a machine with
/// no agent installed prints nothing and still exits 0 — a failure means
/// "could not ask" to [`read`]. POSIX sh, no jq — hosts are not ours to
/// install things on.
///
/// Codex: the newest rollout that carries limits, and in it the last line
/// with a real window (a rollout also logs limit blocks for other meters,
/// with `"primary":null`). Only the newest few files are searched, so a
/// machine with years of sessions costs the same as a new one.
///
/// Claude: every account's file, each preceded by its age, then 0.2.40's
/// one-per-machine `claude.json` if it is there. Agents on a host outlive
/// the app (tmux), so one started by 0.2.40 keeps writing that file — and
/// only that file — until it is restarted, however new the app reading it
/// is; without this its account showed a reading from before the upgrade
/// as if it were current. The update names its transcript, which lies in
/// the agent's config directory, and that says whose it is: the
/// directory's own `.claude.json` when it has one (it does whenever the
/// agent was started with `CLAUDE_CONFIG_DIR`, even one naming the default
/// `~/.claude`), else `~/.claude.json` — which may hold a third login
/// entirely, and 0.2.42 showed that one's name over this file. The same
/// account's own file, when newer, wins in [`merge`]. Last, the login of
/// every Claude Code process running there (`claude-active`), read from
/// the process's own environment: a machine keeps a file for every
/// account ever used on it, and only those at work belong in the card
/// ([`AccountUsage::in_use`]). A status line
/// of the user's own is looked for in every `~/.claude*` directory — the
/// reader cannot know which config directory an agent will be started
/// with, so one anywhere keeps TuxFlow's off the whole machine.
pub const READ_SCRIPT: &str = concat!(
    r#"c="${CODEX_HOME:-$HOME/.codex}"
if [ -d "$c/sessions" ]; then
  a=$(grep -o '"account_id"[^,}]*' "$c/auth.json" 2>/dev/null | head -n 1)
  [ -n "$a" ] && echo "codex-account $a"
  for f in $(ls -t "$c"/sessions/*/*/*/*.jsonl 2>/dev/null | head -n 8); do
    l=$(grep '"rate_limits"' "$f" | grep '"primary":{' | tail -n 1)
    if [ -n "$l" ]; then echo "codex $l"; break; fi
  done
fi
if grep -q '"statusLine"' "$HOME"/.claude*/settings.json 2>/dev/null; then
  echo "claude-statusline own"
fi
for f in "$HOME/"#,
    usage_dir!(),
    r#""/claude-*.usage; do
  [ -f "$f" ] || continue
  echo "claude-at $(stat -c %Y "$f" 2>/dev/null)"
  cat "$f"
done
f="$HOME/"#,
    usage_dir!(),
    r#"/claude.json"
if [ -f "$f" ]; then
  d=$(grep -o '"transcript_path":"[^"]*' "$f" | head -n 1)
  d=${d#*:\"}; d=${d%%/projects/*}
  if [ -f "$d/.claude.json" ]; then j="$d/.claude.json"; else j="$HOME/.claude.json"; fi
  "#,
    claude_who!(),
    r#"
  echo "claude-at $(stat -c %Y "$f" 2>/dev/null)"
  echo "claude-account $a"
  echo "claude-email $e"
  printf 'claude '; tr -d '\n' < "$f"; echo
fi
for p in $(pgrep -u "$(id -u)" -x claude 2>/dev/null); do
  v=$(tr '\000' '\n' < "/proc/$p/environ" 2>/dev/null)
  d=$(printf '%s\n' "$v" | sed -n 's/^CLAUDE_CONFIG_DIR=//p' | head -n 1)
  h=$(printf '%s\n' "$v" | sed -n 's/^HOME=//p' | head -n 1)
  j="${d:-${h:-$HOME}}/.claude.json"
  "#,
    claude_who!(),
    r#"
  [ -n "$a" ] && echo "claude-active $a"
done
exit 0
"#
);

/// What one machine answered.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub accounts: Vec<AccountUsage>,
    /// The user has a `statusLine` of their own in one of Claude Code's
    /// settings files there. Claude Code runs ONE status line, so TuxFlow's must not be
    /// passed to agents on that machine ([`with_status_line`]).
    pub own_status_line: bool,
}

/// `command` with [`CLAUDE_STATUSLINE`] passed to it for this one run
/// (`--settings`, which Claude Code layers over the user's files without
/// touching them), when it is a plain Claude Code invocation. Anything
/// else comes back as it was: another agent, or a command line with shell
/// plumbing in it, where an argument appended at the end would land on
/// whatever the line ends with.
pub fn with_status_line(command: &str) -> String {
    if crate::util::agents::has_shell_plumbing(command)
        || AgentKind::from_command(command) != AgentKind::Claude
    {
        return command.to_string();
    }
    let settings = serde_json::json!({
        "statusLine": { "type": "command", "command": CLAUDE_STATUSLINE }
    });
    format!(
        "{} --settings {}",
        command.trim_end(),
        crate::remote::sh_quote(&settings.to_string())
    )
}

/// Run [`READ_SCRIPT`] on this machine (`host` = `None`) or on an ssh host
/// over the shared connection. **Blocking — worker threads only.** Empty on
/// `None` when the machine could not be asked, so the caller keeps what it
/// knew; `Some(empty)` is a machine that answered and has nothing.
pub fn read(host: Option<&str>) -> Option<Reading> {
    const LIMIT: Duration = Duration::from_secs(20);
    let out = match host {
        None => {
            let mut cmd = std::process::Command::new("sh");
            cmd.arg("-c").arg(READ_SCRIPT);
            crate::remote::git::output_within(cmd, LIMIT)
        }
        Some(host) => {
            let _permit = crate::remote::ssh_permit();
            let mut cmd = std::process::Command::new("ssh");
            cmd.args(crate::remote::ssh_mux_options())
                .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
                .arg(host)
                .arg("--")
                // Under `sh`, by name: ssh hands the line to the LOGIN
                // shell, and zsh aborts on a pattern that matches nothing
                // (no usage file yet). That exit made a zsh host one that
                // "could not be asked", so it never got a status line, so
                // it never had a file (0.2.41, caught before release).
                .arg(format!("sh -c {}", crate::remote::sh_quote(READ_SCRIPT)));
            crate::remote::git::output_within(cmd, LIMIT)
        }
    };
    let out = out.ok().filter(|o| o.status.success())?;
    Some(parse_reading(&String::from_utf8_lossy(&out.stdout), host))
}

/// `"key": "value"` as grep cut it out of a JSON file → `value`.
fn grepped_value(fragment: &str) -> Option<String> {
    let (_, value) = fragment.split_once(':')?;
    let value = value.trim().trim_matches('"');
    (!value.is_empty() && value != "null").then(|| value.to_string())
}

/// [`READ_SCRIPT`]'s output → the accounts that machine knows about.
pub fn parse_reading(output: &str, host: Option<&str>) -> Reading {
    let mut codex_account = None;
    // A Claude file's header lines describe the `claude` record after them.
    let (mut claude_account, mut claude_email, mut claude_at) = (None, None, 0);
    let mut own_status_line = false;
    let mut active = Vec::new();
    let mut found = Vec::new();
    for line in output.lines() {
        let Some((tag, payload)) = line.split_once(' ') else {
            continue;
        };
        match tag {
            "codex-account" => codex_account = grepped_value(payload),
            "claude-account" => claude_account = grepped_value(payload),
            "claude-email" => claude_email = grepped_value(payload),
            "claude-statusline" => own_status_line = true,
            "claude-active" => active.extend(grepped_value(payload)),
            "claude-at" => claude_at = payload.trim().parse().unwrap_or(0),
            "codex" => found.extend(parse_codex(payload)),
            "claude" => {
                let header = (claude_account.take(), claude_email.take());
                let at = std::mem::take(&mut claude_at);
                if let Some(mut usage) = parse_claude(payload) {
                    usage.account = header.0.unwrap_or_default();
                    usage.label = header.1;
                    usage.sampled_at = at;
                    found.push(usage);
                }
            }
            _ => {}
        }
    }
    for usage in &mut found {
        usage.host = host.map(String::from);
        if usage.provider == AgentKind::Codex {
            usage.account = codex_account.clone().unwrap_or_default();
        } else {
            usage.in_use = active.is_empty() || active.contains(&usage.account);
        }
    }
    Reading {
        accounts: found,
        own_status_line,
    }
}

fn blank(provider: AgentKind) -> AccountUsage {
    AccountUsage {
        provider,
        account: String::new(),
        label: None,
        host: None,
        five_hour: None,
        week: None,
        sampled_at: 0,
        in_use: true,
    }
}

/// A Codex window names its own length, so the two slots are filled by
/// what each window IS rather than by `primary`/`secondary` position.
fn codex_window(value: &serde_json::Value) -> Option<(WindowKind, Window)> {
    let used_percent = value.get("used_percent")?.as_f64()? as f32;
    let minutes = value.get("window_minutes")?.as_u64()?;
    let kind = if minutes <= 24 * 60 {
        WindowKind::FiveHour
    } else {
        WindowKind::Week
    };
    Some((
        kind,
        Window {
            used_percent,
            resets_at: value.get("resets_at").and_then(|v| v.as_u64()),
        },
    ))
}

/// One rollout line: `{"timestamp":…,"payload":{"rate_limits":{…}}}`.
fn parse_codex(line: &str) -> Option<AccountUsage> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let limits = value.get("payload")?.get("rate_limits")?;
    let mut usage = blank(AgentKind::Codex);
    for slot in ["primary", "secondary"] {
        match limits.get(slot).and_then(codex_window) {
            Some((WindowKind::FiveHour, w)) => usage.five_hour = Some(w),
            Some((WindowKind::Week, w)) => usage.week = Some(w),
            None => {}
        }
    }
    usage.sampled_at = value
        .get("timestamp")
        .and_then(|v| v.as_str())
        .and_then(rfc3339_to_unix)
        .unwrap_or(0);
    (usage.five_hour.is_some() || usage.week.is_some()).then_some(usage)
}

/// What Claude Code handed its status line: `rate_limits.five_hour` and
/// `.seven_day`, each `{used_percentage, resets_at}` and each optional.
fn parse_claude(json: &str) -> Option<AccountUsage> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let limits = value.get("rate_limits")?;
    let window = |name: &str| {
        let w = limits.get(name)?;
        Some(Window {
            used_percent: w.get("used_percentage")?.as_f64()? as f32,
            resets_at: w.get("resets_at").and_then(|v| v.as_u64()),
        })
    };
    let mut usage = blank(AgentKind::Claude);
    usage.five_hour = window("five_hour");
    usage.week = window("seven_day");
    (usage.five_hour.is_some() || usage.week.is_some()).then_some(usage)
}

/// `2026-04-27T20:57:46.301Z` → Unix seconds. UTC only, which is all Codex
/// writes; anything else is `None` rather than a wrong time.
fn rfc3339_to_unix(stamp: &str) -> Option<u64> {
    let (date, time) = stamp.strip_suffix('Z')?.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(':');
    let h: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let s: i64 = t.next()?.split('.').next()?.parse().ok()?;
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + min * 60 + s).ok()
}

/// Every account once: readings of the same account from several machines
/// collapse into the most recently sampled one. Ordered by provider, then
/// account, so the card's rows never shuffle between reads.
pub fn merge(readings: impl IntoIterator<Item = AccountUsage>) -> Vec<AccountUsage> {
    let mut by_key = std::collections::BTreeMap::new();
    for usage in readings {
        match by_key.entry(usage.key()) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(usage);
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                // In use anywhere is in use, whichever sample is kept.
                let in_use = usage.in_use || slot.get().in_use;
                if usage.sampled_at > slot.get().sampled_at {
                    slot.insert(usage);
                }
                slot.get_mut().in_use = in_use;
            }
        }
    }
    by_key.into_values().collect()
}

/// The account nearest a limit at `now`, with the window that puts it
/// there: what the header ring draws. `None` while nothing has been read.
pub fn nearest_limit<'a>(
    accounts: impl IntoIterator<Item = &'a AccountUsage>,
    now: u64,
) -> Option<(&'a AccountUsage, WindowKind, f32)> {
    accounts
        .into_iter()
        .filter_map(|a| a.tightest(now).map(|(kind, used)| (a, kind, used)))
        .max_by(|a, b| a.2.total_cmp(&b.2))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODEX_LINE: &str = r#"{"timestamp":"2026-04-27T20:57:46.301Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"codex","limit_name":null,"primary":{"used_percent":1.0,"window_minutes":300,"resets_at":1777341466},"secondary":{"used_percent":16.0,"window_minutes":10080,"resets_at":1777662269},"credits":null,"plan_type":"plus","rate_limit_reached_type":null}}}"#;

    fn reading() -> String {
        format!(
            "codex-account \"account_id\": \"acct-1\"\ncodex {CODEX_LINE}\n\
             claude-account \"accountUuid\":\"uuid-9\"\nclaude-email \"emailAddress\":\"dev@example.com\"\n\
             claude-at 1777330000\n\
             claude {{\"model\":{{}},\"rate_limits\":{{\"five_hour\":{{\"used_percentage\":62.5,\"resets_at\":1777340000}},\"seven_day\":{{\"used_percentage\":31,\"resets_at\":1777900000}}}}}}\n"
        )
    }

    #[test]
    fn a_reading_yields_both_providers_with_their_accounts() {
        let found = parse_reading(&reading(), Some("my-server")).accounts;
        assert_eq!(found.len(), 2);
        let codex = &found[0];
        assert_eq!(codex.provider, AgentKind::Codex);
        assert_eq!(codex.account, "acct-1");
        assert_eq!(codex.five_hour.unwrap().used_percent, 1.0);
        assert_eq!(codex.week.unwrap().resets_at, Some(1777662269));
        assert_eq!(codex.sampled_at, 1777323466);
        let claude = &found[1];
        assert_eq!(claude.account, "uuid-9");
        assert_eq!(claude.label.as_deref(), Some("dev@example.com"));
        assert_eq!(claude.five_hour.unwrap().used_percent, 62.5);
        assert_eq!(claude.week.unwrap().used_percent, 31.0);
        assert_eq!(claude.sampled_at, 1777330000);
        assert_eq!(claude.host.as_deref(), Some("my-server"));
    }

    #[test]
    fn nothing_installed_reads_as_nothing() {
        assert_eq!(parse_reading("", None), Reading::default());
        assert!(
            parse_reading("codex not json\nclaude {}\n", None)
                .accounts
                .is_empty()
        );
    }

    #[test]
    fn a_window_past_its_reset_is_empty() {
        let w = Window {
            used_percent: 90.0,
            resets_at: Some(100),
        };
        assert_eq!(w.used_at(99), 90.0);
        assert_eq!(w.used_at(100), 0.0);
    }

    #[test]
    fn the_same_account_on_two_machines_is_one_entry_the_newer() {
        let mut here = parse_reading(&reading(), None).accounts;
        let mut there = parse_reading(&reading(), Some("my-server")).accounts;
        there[1].sampled_at += 60;
        there[1].five_hour.as_mut().unwrap().used_percent = 70.0;
        here.append(&mut there);
        let merged = merge(here);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].provider, AgentKind::Claude);
        assert_eq!(merged[0].five_hour.unwrap().used_percent, 70.0);
        assert_eq!(merged[0].host.as_deref(), Some("my-server"));
    }

    #[test]
    fn two_logins_of_one_provider_stay_apart() {
        let here = parse_reading(&reading(), None).accounts;
        let other =
            parse_reading(&reading().replace("uuid-9", "uuid-2"), Some("my-server")).accounts;
        assert_eq!(merge(here.into_iter().chain(other)).len(), 3);
    }

    #[test]
    fn the_ring_takes_the_account_and_window_nearest_a_limit() {
        let mut accounts = merge(parse_reading(&reading(), None).accounts);
        let now = 1777330000;
        let (who, kind, used) = nearest_limit(&accounts, now).unwrap();
        assert_eq!(
            (who.provider, kind, used),
            (AgentKind::Claude, WindowKind::FiveHour, 62.5)
        );
        // Codex's week overtakes; then Claude's 5-hour window rolls over.
        accounts[1].week.as_mut().unwrap().used_percent = 84.0;
        let (who, kind, _) = nearest_limit(&accounts, now).unwrap();
        assert_eq!((who.provider, kind), (AgentKind::Codex, WindowKind::Week));
        assert!(nearest_limit(std::iter::empty(), now).is_none());
    }

    #[test]
    fn an_account_whose_windows_all_started_over_has_nothing_to_show() {
        let mut usage = parse_reading(&reading(), None).accounts.remove(1);
        let (five, week) = (1777340000, 1777900000);
        assert!(!usage.expired(five - 1));
        assert!(!usage.expired(five), "the week is still running");
        assert!(usage.expired(week));
        // No reset time known: never written off.
        usage.week.as_mut().unwrap().resets_at = None;
        assert!(!usage.expired(week));
    }

    #[test]
    fn only_an_old_sample_is_shown_with_its_age() {
        let usage = parse_reading(&reading(), None).accounts.remove(1);
        let at = usage.sampled_at;
        assert_eq!(usage.aged(at + 60), None);
        assert_eq!(usage.aged(at + 3600), Some(3600));
        // A host clock ahead of ours, or no time at all: nothing to say.
        assert_eq!(usage.aged(at - 5), None);
        assert_eq!(blank(AgentKind::Claude).aged(at), None);
    }

    #[test]
    fn an_account_no_agent_runs_under_is_not_in_use() {
        let two = "claude-account \"accountUuid\": \"a\"\nclaude {\"rate_limits\":{\"seven_day\":{\"used_percentage\":1}}}\n\
                   claude-account \"accountUuid\": \"b\"\nclaude {\"rate_limits\":{\"seven_day\":{\"used_percentage\":2}}}\n";
        let in_use = |out: &str| -> Vec<bool> {
            let accounts = parse_reading(out, None).accounts;
            accounts.iter().map(|a| a.in_use).collect()
        };
        // No process found at all: it cannot be told, so nothing is hidden.
        assert_eq!(in_use(two), [true, true]);
        let one = format!("{two}claude-active \"accountUuid\": \"b\"\n");
        assert_eq!(in_use(&one), [false, true]);
        // In use on one machine is in use, whichever sample is kept.
        let mut here = parse_reading(&one, None).accounts;
        let mut there = parse_reading(&one.replace("\"b\"\n", "\"a\"\n"), Some("h")).accounts;
        there[0].sampled_at = 5;
        here.append(&mut there);
        assert!(merge(here).iter().all(|a| a.in_use));
    }

    #[test]
    fn spans_read_like_a_person_says_them() {
        assert_eq!(span(40), "under a minute");
        assert_eq!(span(12 * 60), "12 min");
        assert_eq!(span(3600 + 12 * 60 + 5), "1 h 12 min");
        assert_eq!(span(3 * 86_400 + 4 * 3600), "3 d 4 h");
    }

    /// A machine with nothing on it has still ANSWERED: that answer is
    /// what lets its Claude agents be given the status line at all.
    #[test]
    fn an_empty_machine_answers_successfully() {
        let home = tempfile::tempdir().unwrap();
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(READ_SCRIPT)
            .env("HOME", home.path())
            .env_remove("CODEX_HOME")
            .output()
            .unwrap();
        assert!(out.status.success());
        // Not "prints nothing": agents of the developer's own running
        // here are named, whatever HOME the script was given.
        let reading = parse_reading(&String::from_utf8_lossy(&out.stdout), None);
        assert_eq!(reading.accounts, []);
        assert!(!reading.own_status_line);
    }

    /// Both halves must name the same file, or the ring reads nothing.
    #[test]
    fn the_status_line_writes_where_the_script_reads() {
        assert!(CLAUDE_STATUSLINE.contains(usage_dir!()));
        assert!(READ_SCRIPT.contains(usage_dir!()));
    }

    /// The scripts against real files: a scratch HOME with a Codex rollout
    /// and a status line update piped through the command itself.
    #[test]
    fn the_scripts_round_trip_through_a_scratch_home() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join(".codex/sessions/2026/04/27");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(
            day.join("rollout-a.jsonl"),
            format!(
                "{{\"type\":\"other\"}}\n{CODEX_LINE}\n{}\n",
                CODEX_LINE.replace(
                    r#""primary":{"used_percent":1.0,"window_minutes":300,"resets_at":1777341466}"#,
                    r#""primary":null"#
                )
            ),
        )
        .unwrap();
        std::fs::write(
            home.path().join(".codex/auth.json"),
            "{\n  \"tokens\": {\n    \"account_id\": \"acct-1\",\n    \"x\": 1\n  }\n}\n",
        )
        .unwrap();
        // `config`: the agent's CLAUDE_CONFIG_DIR, as a `cc` alias sets it.
        let sh_as = |script: &str, stdin: &str, config: Option<&str>| {
            use std::io::Write;
            let mut cmd = std::process::Command::new("sh");
            cmd.arg("-c")
                .arg(script)
                .env("HOME", home.path())
                .env_remove("CODEX_HOME")
                .env_remove("CLAUDE_CONFIG_DIR");
            if let Some(dir) = config {
                cmd.env("CLAUDE_CONFIG_DIR", home.path().join(dir));
            }
            let mut child = cmd
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(stdin.as_bytes())
                .unwrap();
            String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
        };
        let sh = |script: &str, stdin: &str| sh_as(script, stdin, None);
        let update =
            r#"{"rate_limits":{"five_hour":{"used_percentage":40,"resets_at":1777340000}}}"#;
        assert_eq!(sh(CLAUDE_STATUSLINE, update), "");
        // An update from before the first reply must not erase the reading.
        sh(CLAUDE_STATUSLINE, r#"{"model":{}}"#);
        let reading = parse_reading(&sh(READ_SCRIPT, ""), None);
        assert!(!reading.own_status_line);
        let found = reading.accounts;
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].account, "acct-1");
        assert_eq!(found[0].five_hour.unwrap().used_percent, 1.0);
        assert_eq!(found[1].five_hour.unwrap().used_percent, 40.0);
        assert!(found[1].week.is_none());
        assert!(found[1].sampled_at > 0);

        // Two logins on one machine, the second behind its own config
        // directory: each agent's status line files under ITS account, so
        // neither overwrites the other and both come back named.
        std::fs::write(
            home.path().join(".claude.json"),
            "{\n  \"oauthAccount\": {\n    \"accountUuid\": \"uuid-work\",\n    \"emailAddress\": \"work@example.com\"\n  }\n}\n",
        )
        .unwrap();
        std::fs::create_dir_all(home.path().join(".claude-private")).unwrap();
        std::fs::write(
            home.path().join(".claude-private/.claude.json"),
            r#"{"oauthAccount":{"accountUuid":"uuid-private","emailAddress":"me@example.com"}}"#,
        )
        .unwrap();
        sh(CLAUDE_STATUSLINE, update);
        let private = update.replace("40", "75");
        sh_as(CLAUDE_STATUSLINE, &private, Some(".claude-private"));
        // The default login's agent reporting again leaves the other alone.
        sh(CLAUDE_STATUSLINE, update);
        let mut claudes: Vec<_> = parse_reading(&sh(READ_SCRIPT, ""), None)
            .accounts
            .into_iter()
            .filter(|a| a.provider == AgentKind::Claude && !a.account.is_empty())
            .map(|a| (a.account, a.label, a.five_hour.unwrap().used_percent))
            .collect();
        claudes.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            claudes,
            [
                ("uuid-private".into(), Some("me@example.com".into()), 75.0),
                ("uuid-work".into(), Some("work@example.com".into()), 40.0),
            ]
        );

        // An agent 0.2.40 started is still writing that release's one
        // file per machine: read too, and filed under the login whose
        // config directory its transcript lies in.
        std::fs::write(
            home.path().join(usage_dir!()).join("claude.json"),
            format!(
                "{{\"transcript_path\":\"{}/.claude-private/projects/p/s.jsonl\",\"rate_limits\":{{\"seven_day\":{{\"used_percentage\":90,\"resets_at\":1777900000}}}}}}\n",
                home.path().display()
            ),
        )
        .unwrap();
        let legacy: Vec<_> = parse_reading(&sh(READ_SCRIPT, ""), None)
            .accounts
            .into_iter()
            .filter(|a| a.week.is_some_and(|w| w.used_percent == 90.0))
            .map(|a| (a.account, a.label, a.sampled_at > 0))
            .collect();
        assert_eq!(
            legacy,
            [("uuid-private".into(), Some("me@example.com".into()), true)]
        );

        // Only the login a running Claude Code belongs to is in use. The
        // stand-in is `sleep` under Claude's process name; real agents on
        // this machine have another HOME, so they name other accounts.
        let fake = home.path().join("claude");
        std::fs::copy("/bin/sleep", &fake).unwrap();
        let mut agent = std::process::Command::new(&fake)
            .arg("30")
            .env("CLAUDE_CONFIG_DIR", home.path().join(".claude-private"))
            .spawn()
            .unwrap();
        let reading = parse_reading(&sh(READ_SCRIPT, ""), None);
        agent.kill().unwrap();
        agent.wait().unwrap();
        let in_use = |id: &str| {
            let mut of = reading.accounts.iter().filter(|a| a.account == id);
            of.all(|a| a.in_use)
        };
        assert!(in_use("uuid-private"));
        assert!(!in_use("uuid-work"));

        // A status line of the user's own, in either config directory, is
        // reported, so ours stays out.
        std::fs::create_dir_all(home.path().join(".claude")).unwrap();
        std::fs::write(
            home.path().join(".claude-private/settings.json"),
            r#"{"statusLine": {"type": "command", "command": "mine.sh"}}"#,
        )
        .unwrap();
        assert!(parse_reading(&sh(READ_SCRIPT, ""), None).own_status_line);

        // What `with_status_line` appends survives a shell and is the JSON
        // Claude Code expects, carrying the command verbatim.
        let line = with_status_line("claude --model opus");
        let args = sh(&line.replacen("claude", "printf '%s\\n'", 1), "");
        let mut args = args.lines();
        assert_eq!(args.next(), Some("--model"));
        assert_eq!(args.next(), Some("opus"));
        assert_eq!(args.next(), Some("--settings"));
        let settings: serde_json::Value = serde_json::from_str(args.next().unwrap()).unwrap();
        assert_eq!(settings["statusLine"]["type"], "command");
        assert_eq!(settings["statusLine"]["command"], CLAUDE_STATUSLINE);
    }

    #[test]
    fn only_a_plain_claude_command_gets_the_status_line() {
        assert!(with_status_line("claude").starts_with("claude --settings '"));
        assert!(with_status_line("/opt/bin/cc --continue").contains(" --settings "));
        // A first message on the line is quoted, whatever it says.
        assert!(with_status_line("claude 'a; b\nc'").contains(" --settings "));
        for untouched in [
            "codex",
            "opencode",
            "claude -p hi | tee log",
            "claude; true",
            "",
        ] {
            assert_eq!(with_status_line(untouched), untouched);
        }
    }
}
