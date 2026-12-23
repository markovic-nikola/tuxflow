//! What a Claude Code hook says about its agent's turn: finished, waiting
//! on work of its own, waiting on the user, or stopped short by an error.
//!
//! Two readers, one set of rules. The desktop gets each hook's input over
//! the project's MCP socket (core `mcp/agent_hooks.rs`, which ships the
//! hook). On a host the same hook also keeps it in [`TURNS_DIR`], where
//! `tuxflow-host agents` reads it for the phone ([`recorded`]), with no
//! desktop running.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

/// Where the hook keeps each agent's last reports, under the host's
/// `$HOME`: one file per tmux session and event, `<session>.<event>`, so
/// an event that changes nothing never replaces one that did.
pub const TURNS_DIR: &str = ".local/state/tuxflow/agents/turns";

/// What a hook says about its agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// The turn ended. `running` says what it left going in the background
    /// ("1 shell still running") — see [`left_running`].
    Finished { running: Option<String> },
    /// The turn ended only until a background task reports back
    /// ([`awaits_background`]): nothing for the user to do yet.
    Paused,
    /// A permission dialog or a question is waiting; `reason` is Claude's
    /// own wording when it gave one.
    NeedsInput { reason: Option<String> },
    /// The turn ended on an API error ("Connection lost mid-response"):
    /// the agent stopped short and waits for a prompt to go on. `reason`
    /// is [`failure_reason`]'s cut of Claude's error line; `retryable`
    /// says whether prompting it again could get anywhere
    /// ([`failure_retryable`]).
    Failed { reason: String, retryable: bool },
    /// The user answered — from this terminal or any other.
    Resumed,
}

/// The event in a hook's input. `None` for one that changes nothing (an
/// `idle_prompt` after the `Stop` that already marked the turn).
pub fn read(hook: &Value) -> Option<AgentEvent> {
    let field = |k: &str| hook.get(k).and_then(|v| v.as_str());
    match field("hook_event_name")? {
        "Stop" => match field("last_assistant_message").and_then(closing_ask) {
            Some(ask) => Some(AgentEvent::NeedsInput { reason: Some(ask) }),
            None if awaits_background(hook) => Some(AgentEvent::Paused),
            None => Some(AgentEvent::Finished {
                running: left_running(hook),
            }),
        },
        "StopFailure" => Some(AgentEvent::Failed {
            reason: failure_reason(field("last_assistant_message"), field("error")),
            retryable: failure_retryable(field("last_assistant_message"), field("error")),
        }),
        "PermissionRequest" => Some(AgentEvent::NeedsInput {
            reason: field("tool_name").map(|t| format!("wants to use {t}")),
        }),
        "Notification" => match field("notification_type") {
            Some("permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog") => {
                Some(AgentEvent::NeedsInput {
                    reason: field("message").map(String::from),
                })
            }
            _ => None,
        },
        "UserPromptSubmit" => Some(AgentEvent::Resumed),
        _ => None,
    }
}

/// Whether Claude's own file about its session (`sessions/<pid>.json`, named
/// in a report as `session_file`) says nothing is left running. Needed
/// because a task the user stops from Claude's `/tasks` ends without any
/// hook, where one that ends by itself starts a turn (2.1.355): its `status`
/// goes from "shell" to "idle" and nothing else tells. Undocumented, so
/// anything but that word means "still going".
pub fn session_idle(file: &str) -> bool {
    serde_json::from_str::<Value>(file)
        .is_ok_and(|v| v.get("status").and_then(Value::as_str) == Some("idle"))
}

/// An agent's turn as the phone reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Turn {
    /// `finished`, `paused` (it goes on by itself), `needs_you` or `failed`.
    pub state: &'static str,
    /// What a finished turn left going ("1 shell still running").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running: Option<String>,
    /// What it asks, or what stopped it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// A dialog holds the agent up until it is answered. No hook tells of
    /// the answer, so this one is over as soon as the agent prints again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
}

/// The last thing an agent's hooks reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub session: String,
    /// When, in epoch seconds.
    pub at: u64,
    pub turn: Turn,
}

/// The turns the hook has kept under `home`, by session. An agent whose
/// last report was the user's answer has none.
pub fn recorded(home: &Path) -> Vec<Recorded> {
    let mut reports: BTreeMap<String, Vec<(SystemTime, Value)>> = BTreeMap::new();
    let files = std::fs::read_dir(home.join(TURNS_DIR));
    for file in files.into_iter().flatten().flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        // A file still being written has a second extension.
        let Some((session, event)) = name.split_once('.') else {
            continue;
        };
        let report = (!event.contains('.'))
            .then(|| std::fs::read_to_string(file.path()).ok())
            .flatten()
            .and_then(|text| serde_json::from_str(&text).ok());
        let at = file.metadata().and_then(|m| m.modified());
        if let (Some(report), Ok(at)) = (report, at) {
            reports
                .entry(session.into())
                .or_default()
                .push((at, report));
        }
    }
    reports
        .into_iter()
        .filter_map(|(session, mut reports)| {
            reports.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
            let (at, hook, event) = reports
                .iter()
                .find_map(|(at, hook)| read(hook).map(|event| (at, hook, event)))?;
            Some(Recorded {
                session,
                at: at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
                turn: turn(event, hook)?,
            })
        })
        .collect()
}

fn turn(event: AgentEvent, hook: &Value) -> Option<Turn> {
    let field = |k: &str| hook.get(k).and_then(|v| v.as_str());
    let over = || {
        field("session_file")
            .and_then(|path| std::fs::read_to_string(path).ok())
            .is_some_and(|text| session_idle(&text))
    };
    let plain = |state| Turn {
        state,
        running: None,
        reason: None,
        blocked: false,
    };
    Some(match event {
        AgentEvent::Finished { running } => Turn {
            running: running.filter(|_| !over()),
            ..plain("finished")
        },
        AgentEvent::Paused if over() => plain("finished"),
        AgentEvent::Paused => plain("paused"),
        AgentEvent::NeedsInput { reason } => Turn {
            reason,
            blocked: field("hook_event_name") != Some("Stop"),
            ..plain("needs_you")
        },
        AgentEvent::Failed { reason, .. } => Turn {
            reason: Some(reason),
            ..plain("failed")
        },
        AgentEvent::Resumed => return None,
    })
}

/// Background task types that END on their own and wake the agent when
/// they do. A `shell` is left out on purpose: a dev server or a `tail -f`
/// started in the background never ends, and counting it would hold back
/// "finished" for the rest of the session — it is named in the banner
/// instead ([`left_running`]). A `monitor` exists to wake the agent, when
/// it runs a command ([`running_tasks`]).
const WAKING_TASKS: &[&str] = &["subagent", "workflow", "teammate", "monitor"];

/// The other types that are work of the agent's own, named in the banner.
/// A type in neither list is not counted: what Claude keeps open for a
/// whole session would otherwise leave the row's ring on for good.
const BESIDE_TASKS: &[&str] = &["shell", "cloud session", "mcp task"];

/// Statuses of a task that will not wake anyone any more, should Claude
/// ever list one — an unknown status counts as still running.
const ENDED_STATUSES: &[&str] = &[
    "completed",
    "failed",
    "killed",
    "cancelled",
    "canceled",
    "stopped",
];

/// A `Stop` that is a PAUSE, not the end: the agent sent subagents to the
/// background and its turn "ended" only until one reports back (Claude
/// Code's `background_tasks`, one entry per in-flight task). Each report
/// starts a short turn with a `Stop` of its own, so N subagents made N+1
/// "finished" banners, all but the last one false. An ask still gets
/// through — [`parse_event_line`] checks for it first.
fn awaits_background(hook: &serde_json::Value) -> bool {
    running_tasks(hook)
        .iter()
        .any(|t| WAKING_TASKS.contains(&t.as_str()))
}

/// What a finished turn left running, for its banner: "1 shell still
/// running". Whether it is a test run or a dev server can't be told apart,
/// so the user hears "finished" and what goes on beside it.
fn left_running(hook: &serde_json::Value) -> Option<String> {
    let tasks = running_tasks(hook);
    let noun = if tasks.iter().all(|t| t == "shell") {
        "shell"
    } else {
        "background task"
    };
    match tasks.len() {
        0 => None,
        1 => Some(format!("1 {noun} still running")),
        n => Some(format!("{n} {noun}s still running")),
    }
}

/// The types of the background tasks still in flight at a `Stop`.
///
/// Subscriptions are not among them. Watching an artifact for comments is
/// listed as a running `monitor` too (seen in 2.1.347 and 2.1.355), and it
/// lasts for hours with nothing being done: agents that had published one
/// never "finished" and wore the ring until their next prompt. What tells
/// it from a monitor the agent waits on is that it runs no `command`.
fn running_tasks(hook: &serde_json::Value) -> Vec<String> {
    let field = |task: &serde_json::Value, k: &str| {
        task.get(k).and_then(|v| v.as_str()).map(str::to_lowercase)
    };
    hook.get("background_tasks")
        .and_then(|t| t.as_array())
        .into_iter()
        .flatten()
        .filter(|task| field(task, "status").is_none_or(|s| !ENDED_STATUSES.contains(&s.as_str())))
        .filter_map(|task| {
            let ty = field(task, "type")?;
            let counts = match ty.as_str() {
                "monitor" => task.get("runs_command").and_then(|v| v.as_bool()) == Some(true),
                ty => WAKING_TASKS.contains(&ty) || BESIDE_TASKS.contains(&ty),
            };
            counts.then_some(ty)
        })
        .collect()
}

/// The longest ask (or failure) quoted in a notification.
const ASK_MAX_CHARS: usize = 120;

/// What stopped a failed turn, from the error message Claude printed in
/// the transcript (`API Error: Connection lost mid-response. The response
/// above may be incomplete.`, verified against 2.1.281): its first
/// sentence, prefix and full stop dropped — "Connection lost
/// mid-response". The advice after it ("may be incomplete", "Try again")
/// is the same for every failure and says nothing about which one this
/// was. With no message, the hook's error code ("server_error" → "server
/// error").
pub fn failure_reason(message: Option<&str>, error: Option<&str>) -> String {
    let line = message
        .and_then(|m| m.lines().map(str::trim).find(|l| !l.is_empty()))
        .map(|l| l.strip_prefix("API Error:").unwrap_or(l).trim());
    let first = line
        .and_then(|l| sentences(l).first().copied())
        .map(|s| s.trim_end_matches('.'))
        .filter(|s| !s.is_empty());
    match first {
        Some(sentence) => clip(sentence),
        None => error.map_or_else(|| String::from("API error"), |e| e.replace('_', " ")),
    }
}

/// `StopFailure` error codes (Claude Code 2.1.322) that only the user can
/// clear — a login, a plan, a request the API refuses as it stands — or
/// that only the clock can: a usage limit (`rate_limit`) holds until its
/// reset time, and Claude Code resumes by itself then ("continuing
/// automatically at 7:30pm"). Sending the same conversation again fails
/// the same way; against a limit it also stacked three "continue"
/// prompts for the reset to answer (0.2.31).
const NEEDS_THE_USER: &[&str] = &[
    "rate_limit",
    "authentication_failed",
    "oauth_org_not_allowed",
    "account_on_hold",
    "verification_required",
    "billing_error",
    "invalid_request",
    "model_not_found",
    "cloud_credential_error",
];

/// How Claude words a usage limit in the transcript ("You've hit your
/// 5-hour limit · resets 7:30pm", "Usage limit reached"), lowercase — the
/// second gate, for a limit that arrives under another code or none.
const LIMIT_PHRASES: &[&str] = &["hit your", "usage limit", "limit reached"];

/// Could a "continue" get a failed turn going again? Yes for whatever the
/// network or the API's load did (a dropped stream, a server error) and
/// for a code this list has never seen; no for the ones in
/// [`NEEDS_THE_USER`], nor for a `message` that reads as a usage limit.
pub fn failure_retryable(message: Option<&str>, error: Option<&str>) -> bool {
    let limited = message.is_some_and(|m| {
        let m = m.to_lowercase();
        LIMIT_PHRASES.iter().any(|phrase| m.contains(phrase))
    });
    !limited && error.is_none_or(|code| !NEEDS_THE_USER.contains(&code))
}

/// Openings of a closing paragraph that hand the next step to the user.
/// Kept to requests that wait on a reply or an action — a parting "let me
/// know if…" or "try it now" is a finished turn, not a question.
const ASK_OPENINGS: &[&str] = &[
    "paste ",
    "send me",
    "share ",
    "tell me",
    "reply ",
    "confirm ",
    "choose ",
    "pick ",
    "please ",
    "run this",
    "run these",
    "run the ",
    "can you ",
    "could you ",
    "would you ",
    "should i ",
    "do you want",
    "want me to",
    "which ",
];

/// A turn that ENDED by asking the user something: to Claude that is a
/// plain `Stop` — only a blocking dialog fires `PermissionRequest` — but
/// to the user it is the same "needs you" as a permission prompt. Read off
/// the last message's closing paragraph (code blocks dropped, so "Run this
/// on the server:" above a fenced command still counts; a closing list
/// reads with the line that introduced it), and `Some(the ask)` when it is
/// a question, a request from [`ASK_OPENINGS`], or the message carries a
/// `! command` line — Claude's form for a command the user must run in
/// the prompt. A guess from wording, deliberately narrow: a missed ask
/// still gets the finished dot, a false one would cry wolf on every turn.
pub fn closing_ask(message: &str) -> Option<String> {
    let mut paragraphs: Vec<Vec<&str>> = vec![Vec::new()];
    let mut in_fence = false;
    let mut bang_command = false;
    for line in message.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            paragraphs.push(Vec::new());
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.starts_with("! ") {
            bang_command = true;
        }
        match trimmed {
            "" => paragraphs.push(Vec::new()),
            _ => paragraphs.last_mut().expect("never empty").push(trimmed),
        }
    }
    paragraphs.retain(|p| !p.is_empty());
    let is_list = |p: &[&str]| p.iter().all(|l| is_list_item(l));
    let last = paragraphs.pop()?;
    let mut closing = Vec::new();
    if is_list(&last) {
        closing.extend(paragraphs.pop().filter(|p| !is_list(p)));
    }
    closing.push(last);
    let asks = closing.iter().any(|p| {
        let first = p[0].trim_start_matches(['*', '_', '>', ' ']);
        sentences(&plain(p)).iter().any(|s| s.ends_with('?')) || opens_ask(first)
    }) || bang_command;
    asks.then(|| ask_excerpt(&closing))
}

fn is_list_item(line: &str) -> bool {
    line.starts_with("- ")
        || line.starts_with("* ")
        || line
            .split_once(". ")
            .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn opens_ask(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    ASK_OPENINGS.iter().any(|o| lower.starts_with(o))
}

/// A paragraph's lines as one line of text, emphasis and code marks gone.
fn plain(paragraph: &[&str]) -> String {
    paragraph.join(" ").replace(['*', '_', '`'], "")
}

/// `text` cut after each `.`, `?` or `!` that ends a sentence.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        if matches!(c, '.' | '?' | '!') && (end == text.len() || text[end..].starts_with(' ')) {
            out.push(text[start..end].trim());
            start = end;
        }
    }
    out.push(text[start..].trim());
    out.retain(|s| !s.is_empty());
    out
}

/// The sentence that asks — the closing paragraph's last question, else
/// its sentence that opens with a request, else its last sentence (the
/// introducing line stands for a closing list of options) — cut to
/// [`ASK_MAX_CHARS`].
fn ask_excerpt(closing: &[Vec<&str>]) -> String {
    let text = plain(&closing[0]);
    let sentences = sentences(&text);
    let sentence = sentences
        .iter()
        .rev()
        .find(|s| s.ends_with('?'))
        .or_else(|| sentences.iter().find(|s| opens_ask(s)))
        .or(sentences.last())
        .copied()
        .unwrap_or_default();
    clip(sentence)
}

/// `sentence` cut to [`ASK_MAX_CHARS`].
fn clip(sentence: &str) -> String {
    match sentence.char_indices().nth(ASK_MAX_CHARS) {
        Some((cut, _)) => format!("{}…", sentence[..cut].trim_end()),
        None => sentence.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The turn that ends on an API error: `StopFailure`, never `Stop`,
    /// with the transcript's error line as its last message.
    #[test]
    fn a_turn_ending_on_an_api_error_failed() {
        let fail = |hook| match read(&hook) {
            Some(AgentEvent::Failed { reason, .. }) => reason,
            other => panic!("not a failure: {other:?}"),
        };
        assert_eq!(
            fail(serde_json::json!({
                "hook_event_name": "StopFailure",
                "error": "server_error",
                "last_assistant_message": "API Error: Connection lost mid-response. The response above may be incomplete.",
            })),
            "Connection lost mid-response"
        );
        assert_eq!(
            fail(serde_json::json!({
                "hook_event_name": "StopFailure",
                "last_assistant_message": "API Error: Your computer went to sleep before a response was produced. Try again.",
            })),
            "Your computer went to sleep before a response was produced"
        );
        // A status and the server's body: one long "sentence", clipped.
        let body = format!(
            "API Error: 500 {{\"type\":\"error\",\"message\":\"{}\"}}",
            "x".repeat(200)
        );
        let reason = fail(
            serde_json::json!({"hook_event_name": "StopFailure", "last_assistant_message": body}),
        );
        assert!(
            reason.starts_with("500 {") && reason.ends_with('…'),
            "{reason}"
        );
        // No message: the hook's own code.
        assert_eq!(
            fail(serde_json::json!({"hook_event_name": "StopFailure", "error": "rate_limit"})),
            "rate limit"
        );
        assert_eq!(
            fail(serde_json::json!({"hook_event_name": "StopFailure"})),
            "API error"
        );
    }

    /// A dropped stream is worth another prompt; a login or a plan is not.
    #[test]
    fn only_what_a_retry_can_fix_is_retryable() {
        let lost =
            Some("API Error: Connection lost mid-response. The response above may be incomplete.");
        assert!(failure_retryable(lost, Some("server_error")));
        assert!(failure_retryable(lost, Some("a_code_from_the_future")));
        assert!(failure_retryable(lost, None));
        assert!(failure_retryable(None, None));
        assert!(!failure_retryable(None, Some("authentication_failed")));
        assert!(!failure_retryable(None, Some("billing_error")));
        assert!(!failure_retryable(None, Some("invalid_request")));
        // A usage limit waits for its reset, by its code or by its words.
        let limit = Some("You've hit your 5-hour limit \u{00b7} resets 7:30pm (Europe/Berlin)");
        assert!(!failure_retryable(limit, Some("rate_limit")));
        assert!(!failure_retryable(None, Some("rate_limit")));
        assert!(!failure_retryable(limit, None));
        assert!(!failure_retryable(
            Some("Usage limit reached"),
            Some("unknown")
        ));
    }

    /// A turn that ends by asking is "needs you", quoting the ask; a plain
    /// summary stays "finished".
    #[test]
    fn a_turn_ending_in_an_ask_needs_the_user() {
        let stop = |msg: &str| {
            read(&serde_json::json!({
                "hook_event_name": "Stop",
                "last_assistant_message": msg,
            }))
        };
        let needs = |reason: &str| {
            Some(AgentEvent::NeedsInput {
                reason: Some(reason.into()),
            })
        };
        // The report that started this: a `!` command, then a request.
        assert_eq!(
            stop(
                "That command was my mistake. Here's the real one:\n\n! ssh host 'sqlite3 -readonly db'\nselect 1;\n\nThe first result answers it.\n\nPaste the output here and I'll read it."
            ),
            needs("Paste the output here and I'll read it.")
        );
        assert_eq!(
            stop("Both are ready. Want me to commit this? It builds clean."),
            needs("Want me to commit this?")
        );
        // A question introducing a closing list of options.
        assert_eq!(
            stop(
                "Two ways to go.\n\nWhich do you prefer?\n- **Exact.** Halo only for blocks.\n- **Guess.** Read the wording."
            ),
            needs("Which do you prefer?")
        );
        // A request above a fenced command.
        assert_eq!(
            stop("Run this on the server:\n\n```bash\nsystemctl status caddy\n```"),
            needs("Run this on the server:")
        );
        assert_eq!(
            stop("Fixed the badge.\n\n**Could you check it on the VPS?**"),
            needs("Could you check it on the VPS?")
        );
        // Summaries — including a question earlier on, a parting offer and
        // a code block with a `?` inside — are finished turns.
        assert_eq!(
            stop("Why did it fail? The socket was stale.\n\nRemoved it; the forward is back up."),
            Some(AgentEvent::Finished { running: None })
        );
        assert_eq!(
            stop("Done — tests pass. Let me know if you want the light theme too."),
            Some(AgentEvent::Finished { running: None })
        );
        assert_eq!(
            stop("Here's the change:\n\n```rust\nlet x = y?;\n```"),
            Some(AgentEvent::Finished { running: None })
        );
        assert_eq!(stop(""), Some(AgentEvent::Finished { running: None }));
        // An older plugin's line, without the message.
        assert_eq!(
            read(&serde_json::json!({"hook_event_name": "Stop"})),
            Some(AgentEvent::Finished { running: None })
        );
    }

    /// A turn that "ends" with subagents or a monitor still out is a pause
    /// until the last one is back. A background shell never holds it, but
    /// the banner names it.
    #[test]
    fn a_stop_with_subagents_still_running_is_not_finished() {
        let stop = |msg: &str, tasks: serde_json::Value| {
            read(&serde_json::json!({
                "hook_event_name": "Stop",
                "last_assistant_message": msg,
                "background_tasks": tasks,
            }))
        };
        let task = |ty: &str, status: &str| {
            serde_json::json!({
                "type": ty,
                "status": status,
                "runs_command": matches!(ty, "shell" | "monitor"),
            })
        };
        let done = "Launched three reviewers; I'll report when they are back.";
        for ty in WAKING_TASKS {
            assert_eq!(
                stop(done, serde_json::json!([task(ty, "running")])),
                Some(AgentEvent::Paused),
                "{ty}"
            );
        }
        assert_eq!(
            stop(done, serde_json::json!([{"type": "subagent"}])),
            Some(AgentEvent::Paused)
        );
        // The last report's turn: nothing in flight, or only what may never end.
        let finished = Some(AgentEvent::Finished { running: None });
        let beside = |running: &str| {
            Some(AgentEvent::Finished {
                running: Some(running.into()),
            })
        };
        assert_eq!(stop(done, serde_json::json!([])), finished);
        assert_eq!(
            stop(done, serde_json::json!([task("shell", "running")])),
            beside("1 shell still running")
        );
        assert_eq!(
            stop(
                done,
                serde_json::json!([task("shell", "running"), task("shell", "running")])
            ),
            beside("2 shells still running")
        );
        assert_eq!(
            stop(
                done,
                serde_json::json!([task("shell", "running"), task("mcp task", "running")])
            ),
            beside("2 background tasks still running")
        );
        assert_eq!(
            stop(done, serde_json::json!([task("subagent", "completed")])),
            finished
        );
        // An artifact's comment watch, and whatever else Claude may list one
        // day: open for the whole session, so it neither holds "finished"
        // back nor counts as left running.
        let watch =
            serde_json::json!({"type": "monitor", "status": "running", "runs_command": false});
        assert_eq!(stop(done, serde_json::json!([watch])), finished);
        assert_eq!(
            stop(done, serde_json::json!([task("new kind", "running")])),
            finished
        );
        assert_eq!(
            stop(done, serde_json::json!([watch, task("shell", "running")])),
            beside("1 shell still running")
        );
        // A question is waiting on the user whatever else is running.
        assert_eq!(
            stop(
                "Two are still out. Want me to commit the first fix?",
                serde_json::json!([task("subagent", "running")])
            ),
            Some(AgentEvent::NeedsInput {
                reason: Some("Want me to commit the first fix?".into())
            })
        );
    }

    /// What the phone is told: the newest report that says anything, unless
    /// the user has answered since, and background work only while Claude's
    /// own session file has it going.
    #[test]
    fn the_newest_report_that_says_something_is_the_turn() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(TURNS_DIR);
        assert_eq!(recorded(home.path()), []);
        std::fs::create_dir_all(&dir).unwrap();
        let claude = home.path().join("7.json");
        let status = |s: &str| std::fs::write(&claude, format!("{{\"status\":\"{s}\"}}")).unwrap();
        let report = |event: &str, at: u64, mut hook: Value| {
            hook["hook_event_name"] = event.into();
            let path = dir.join(format!("tf-claude-1.{event}"));
            std::fs::write(&path, hook.to_string()).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(at))
                .unwrap();
        };
        let now = || {
            let all = recorded(home.path());
            assert!(all.len() <= 1, "{all:?}");
            all.first()
                .map(|r| (r.at, serde_json::to_string(&r.turn).unwrap()))
        };
        let is = |at: u64, json: &str| Some((at, json.to_string()));

        status("shell");
        let shell = serde_json::json!([{"type": "shell", "status": "running"}]);
        let left = serde_json::json!({"background_tasks": shell, "session_file": claude});
        report("Stop", 10, left);
        let running = r#"{"state":"finished","running":"1 shell still running"}"#;
        assert_eq!(now(), is(10, running));
        // The reminder a minute later changes nothing.
        report(
            "Notification",
            70,
            serde_json::json!({"notification_type": "idle_prompt"}),
        );
        assert_eq!(now(), is(10, running));
        // Stopped from /tasks: no hook, only Claude's file.
        status("idle");
        assert_eq!(now(), is(10, r#"{"state":"finished"}"#));

        report("UserPromptSubmit", 80, serde_json::json!({}));
        assert_eq!(now(), None);
        report(
            "PermissionRequest",
            90,
            serde_json::json!({"tool_name": "Bash"}),
        );
        assert_eq!(
            now(),
            is(
                90,
                r#"{"state":"needs_you","reason":"wants to use Bash","blocked":true}"#
            )
        );
        report(
            "StopFailure",
            95,
            serde_json::json!({"error": "server_error"}),
        );
        assert_eq!(
            now(),
            is(95, r#"{"state":"failed","reason":"server error"}"#)
        );

        // Subagents out: it goes on by itself, until nothing is left.
        status("busy");
        let out = serde_json::json!([{"type": "subagent", "status": "running"}]);
        let paused = serde_json::json!({"background_tasks": out, "session_file": claude});
        report("Stop", 100, paused);
        assert_eq!(now(), is(100, r#"{"state":"paused"}"#));
        report(
            "Stop",
            110,
            serde_json::json!({"last_assistant_message": "Commit it?"}),
        );
        assert_eq!(
            now(),
            is(110, r#"{"state":"needs_you","reason":"Commit it?"}"#)
        );

        // Half written, or not a report: passed over.
        std::fs::write(dir.join("tf-claude-1.Stop.77.tmp"), "{").unwrap();
        std::fs::write(dir.join("tf-other-2.Stop"), "{").unwrap();
        assert!(now().is_some());
    }

    #[test]
    fn only_a_session_that_says_idle_has_nothing_running() {
        assert!(session_idle(r#"{"pid":7,"status":"idle"}"#));
        for text in [
            r#"{"status":"shell"}"#,
            r#"{"status":"busy"}"#,
            "{}",
            "",
            "[1]",
        ] {
            assert!(!session_idle(text), "{text}");
        }
    }
}
