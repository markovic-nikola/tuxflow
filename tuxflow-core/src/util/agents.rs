//! Recognizing the built-in AI agents from a process command, and their
//! CLI affordances. Extracted from the GTK app's notifications module so
//! both shells share one agent table (context menus, notification rules).

/// Identifies a built-in AI agent so notifications can apply per-agent
/// preferences (e.g. a different sound for Claude vs. Codex) or suppression
/// rules (OpenCode emits its own desktop notifications, so TuxFlow stays
/// silent for it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentKind {
    Claude,
    Codex,
    Gemini,
    OpenCode,
    Unknown,
}

impl AgentKind {
    /// Derived from the first whitespace-separated token of `ProcessConfig.command`.
    /// Matches the agent labels set by `new_agent:<kind>` in the command
    /// palette (see the GTK app's `src/ui/window.rs`).
    pub fn from_command(command: &str) -> Self {
        // Take the executable name (basename of first whitespace-separated token,
        // lowercased) so paths and shell aliases both resolve. Common aliases
        // like `cc` for Claude Code are recognized.
        let token = command.split_whitespace().next().unwrap_or("");
        let exe = token.rsplit('/').next().unwrap_or(token).to_lowercase();
        match exe.as_str() {
            "claude" | "claude-code" | "cc" => Self::Claude,
            "codex" => Self::Codex,
            "gemini" => Self::Gemini,
            "opencode" => Self::OpenCode,
            _ => Self::Unknown,
        }
    }
}

/// One entry in the "which agent?" list both shells offer when adding an
/// agent process.
///
/// Deliberately NOT keyed on [`AgentKind`]. That enum earns its variants by
/// having behaviour attached — a per-agent notification sound, a resume
/// affordance, OpenCode's own-notifications suppression — and a settings
/// field behind each. This table is only "what do people run", so it can
/// carry an agent the app has no special handling for; that one gets
/// `AgentKind::Unknown`'s defaults, which is honest rather than a
/// half-wired variant.
pub struct AgentPreset {
    /// Menu label.
    pub label: &'static str,
    /// Stem for the generated process name, and the `new_agent:<slug>`
    /// palette action id in the GTK app.
    pub slug: &'static str,
    /// What actually gets run. Editable after picking — a preset is a
    /// starting point, not a constraint.
    pub command: &'static str,
}

pub const AGENT_PRESETS: &[AgentPreset] = &[
    AgentPreset {
        label: "Claude Code",
        slug: "claude",
        command: "claude",
    },
    AgentPreset {
        label: "Codex",
        slug: "codex",
        command: "codex",
    },
    AgentPreset {
        label: "Gemini CLI",
        slug: "gemini",
        command: "gemini",
    },
    AgentPreset {
        label: "OpenCode",
        slug: "opencode",
        command: "opencode",
    },
    AgentPreset {
        label: "Aider",
        slug: "aider",
        command: "aider",
    },
];

/// A process name that doesn't collide with `taken`: the slug itself, then
/// `slug-2`, `slug-3`… Agents get added several at a time to one project
/// (two Claudes on different parts of a task is the normal case), and GTK's
/// `claude-a1b2c3d4` uuid suffix is unreadable in a sidebar row.
pub fn unique_agent_name(taken: &[String], slug: &str) -> String {
    if !taken.iter().any(|n| n == slug) {
        return slug.to_string();
    }
    (2..)
        .map(|n| format!("{slug}-{n}"))
        .find(|candidate| !taken.iter().any(|n| n == candidate))
        .unwrap_or_else(|| slug.to_string())
}

/// Which earlier conversation a resumed agent opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// The most recent one in the project directory, no questions asked.
    Last,
    /// The agent's own chooser over its recorded conversations.
    Pick,
}

/// The agent invocation that resumes an earlier conversation instead of
/// starting a new one. `None` when the agent has no CLI affordance for it
/// (Gemini restores from inside the app, OpenCode has no chooser flag) or
/// the command is not a known agent.
///
/// The user's executable and arguments are kept for Claude and OpenCode,
/// where resuming is a top-level flag: an agent configured with a model or
/// permission flag must come back with it. Codex's `resume` is a subcommand
/// with its own option set, so its arguments are dropped.
///
/// The one table behind the desktop's "Resume Session" and the phone
/// picker's continue/pick (`remote::launch` publishes these per agent).
pub fn resume_command(command: &str, how: Resume) -> Option<String> {
    let command = command.trim();
    let token = command.split_whitespace().next()?;
    let args = command[token.len()..].trim_start();
    let flag = match (AgentKind::from_command(command), how) {
        (AgentKind::Claude | AgentKind::OpenCode, Resume::Last) => "--continue",
        (AgentKind::Claude, Resume::Pick) => "--resume",
        (AgentKind::Codex, Resume::Last) => return Some(format!("{token} resume --last")),
        (AgentKind::Codex, Resume::Pick) => return Some(format!("{token} resume")),
        (AgentKind::OpenCode, Resume::Pick) | (AgentKind::Gemini | AgentKind::Unknown, _) => {
            return None;
        }
    };
    Some(if args.is_empty() {
        format!("{token} {flag}")
    } else {
        format!("{token} {flag} {args}")
    })
}

/// [`resume_command`] for the most recent conversation.
pub fn resume_command_for(command: &str) -> Option<String> {
    resume_command(command, Resume::Last)
}

/// The longest first message [`initial_prompt_command`] puts on a command
/// line. A remote start carries the line through two layers of quoting
/// into a tmux command, whose message to the server is capped at 16 KiB in
/// all; a task is a title and a few lines of notes, so this is generous.
pub const PROMPT_ARG_MAX: usize = 4096;

/// Whether `command` does more than run one program: a `|`, `;`, `&`, `<`,
/// `>` or a line break outside single quotes. On such a line an argument
/// added at either end lands on whichever program sits there, so both
/// [`initial_prompt_command`] and the status line leave it alone. Quoted
/// text is skipped, since a quoted prompt is just one argument whatever
/// it says.
pub fn has_shell_plumbing(command: &str) -> bool {
    let mut quoted = false;
    let mut escaped = false;
    for c in command.chars() {
        match c {
            _ if escaped => escaped = false,
            '\'' => quoted = !quoted,
            _ if quoted => {}
            '\\' => escaped = true,
            '|' | ';' | '&' | '<' | '>' | '\n' => return true,
            _ => {}
        }
    }
    false
}

/// The agent invocation that starts a new conversation with `prompt` as
/// its first message, then stays interactive: how a scheduled task reaches
/// an agent that is not running. Typing into an agent that is still
/// drawing its first screen loses the keys, so the prompt rides the command
/// line instead.
///
/// The prompt goes right after the executable, ahead of the user's own
/// arguments: an option there that takes several values would swallow a
/// prompt placed after it. `None` for agents with no flag that keeps the
/// session open (Aider's `--message` exits after answering), for command
/// lines with shell plumbing, and for prompts over [`PROMPT_ARG_MAX`].
pub fn initial_prompt_command(command: &str, prompt: &str) -> Option<String> {
    if prompt.trim().is_empty() || prompt.len() > PROMPT_ARG_MAX {
        return None;
    }
    with_first_message(command, &crate::remote::sh_quote(prompt))
}

/// [`initial_prompt_command`] with the message read from `path` when the
/// agent starts, for a launch written before anyone knows the message (the
/// host's launch lists). `path` goes into the line as it is, so that a `~`
/// expands on the machine that runs it: no spaces or quotes. What a command
/// substitution yields inside double quotes is one argument, never read
/// again as shell, whatever the file says.
pub fn prompt_file_command(command: &str, path: &str) -> Option<String> {
    with_first_message(command, &format!("\"$(cat {path})\""))
}

/// `message`, already one shell word, where each agent takes its first one.
fn with_first_message(command: &str, message: &str) -> Option<String> {
    let command = command.trim();
    if has_shell_plumbing(command) {
        return None;
    }
    let token = command.split_whitespace().next()?;
    let args = command[token.len()..].trim_start();
    let flag = match AgentKind::from_command(command) {
        AgentKind::Claude | AgentKind::Codex => "",
        AgentKind::Gemini => "-i ",
        AgentKind::OpenCode => "--prompt ",
        AgentKind::Unknown => return None,
    };
    Some(if args.is_empty() {
        format!("{token} {flag}{message}")
    } else {
        format!("{token} {flag}{message} {args}")
    })
}

/// Whether [`initial_prompt_command`] can start this agent with a task —
/// asked of every agent row while the task card is up, before any prompt
/// exists (only its length could still refuse one).
pub fn takes_initial_prompt(command: &str) -> bool {
    initial_prompt_command(command, ".").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every preset's command must resolve back through `from_command`, or a
    /// picked agent would lose its resume item and notification sound the
    /// moment it was created. Presets with no integrated kind are allowed —
    /// they just have to be a deliberate choice, which this pins.
    #[test]
    fn presets_map_to_the_kind_they_claim() {
        for preset in AGENT_PRESETS {
            let kind = AgentKind::from_command(preset.command);
            let expected = match preset.slug {
                "claude" => AgentKind::Claude,
                "codex" => AgentKind::Codex,
                "gemini" => AgentKind::Gemini,
                "opencode" => AgentKind::OpenCode,
                // Aider has no per-agent sound or resume flag wired up.
                "aider" => AgentKind::Unknown,
                other => panic!("preset {other} has no expected kind"),
            };
            assert_eq!(kind, expected, "preset {}", preset.label);
        }
    }

    #[test]
    fn resuming_keeps_the_executable_and_where_it_can_the_arguments() {
        let last = |c| resume_command(c, Resume::Last);
        let pick = |c| resume_command(c, Resume::Pick);
        assert_eq!(last("claude").as_deref(), Some("claude --continue"));
        assert_eq!(pick("claude").as_deref(), Some("claude --resume"));
        assert_eq!(
            last("/opt/bin/cc --model opus  --verbose").as_deref(),
            Some("/opt/bin/cc --continue --model opus  --verbose"),
            "a configured flag must survive the resume"
        );
        assert_eq!(
            pick("cc --model opus").as_deref(),
            Some("cc --resume --model opus")
        );
        // `resume` is a subcommand with its own options.
        assert_eq!(last("codex -m o3").as_deref(), Some("codex resume --last"));
        assert_eq!(pick("codex -m o3").as_deref(), Some("codex resume"));
        assert_eq!(
            last("opencode --port 1").as_deref(),
            Some("opencode --continue --port 1")
        );
        assert_eq!(pick("opencode"), None, "no chooser flag");
        for none in ["gemini", "aider", "npm run dev", ""] {
            assert_eq!(last(none), None, "{none:?}");
            assert_eq!(pick(none), None, "{none:?}");
        }
        assert_eq!(resume_command_for("claude"), last("claude"));
    }

    /// Run `line` through sh with its program swapped for `printf`, and
    /// read back the arguments the program would have been given.
    fn args_of(line: &str, program: &str) -> Vec<String> {
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(line.replacen(program, "printf '%s\\0'", 1))
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .split_terminator('\0')
            .map(String::from)
            .collect()
    }

    #[test]
    fn a_first_message_reaches_the_agent_as_one_argument_ahead_of_its_own() {
        let prompt = "Fix the 'login' bug; see notes\nline two | & > $HOME `x`";
        let line = initial_prompt_command("claude --model opus", prompt).unwrap();
        assert_eq!(args_of(&line, "claude"), [prompt, "--model", "opus"]);
        let line = initial_prompt_command("codex", prompt).unwrap();
        assert_eq!(args_of(&line, "codex"), [prompt]);
        let line = initial_prompt_command("gemini -m pro", prompt).unwrap();
        assert_eq!(args_of(&line, "gemini"), ["-i", prompt, "-m", "pro"]);
        let line = initial_prompt_command("opencode", prompt).unwrap();
        assert_eq!(args_of(&line, "opencode"), ["--prompt", prompt]);

        for none in [
            "aider",
            "npm run dev",
            "",
            "claude | tee log",
            "cd x && claude",
        ] {
            assert_eq!(initial_prompt_command(none, prompt), None, "{none:?}");
        }
        assert_eq!(initial_prompt_command("claude", "  "), None);
        assert!(takes_initial_prompt("cc --model opus"));
        assert!(!takes_initial_prompt("aider"));
        let long = "x".repeat(PROMPT_ARG_MAX + 1);
        assert_eq!(initial_prompt_command("claude", &long), None);
    }

    #[test]
    fn a_first_message_can_come_from_a_file_read_at_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("task");
        // Longer than a command line written ahead could carry.
        let prompt = format!(
            "Fix the 'login' \"bug\"; `x` $(exit 1) $HOME\n\n- {}",
            "notes; ".repeat(2000)
        );
        let prompt = prompt.trim_end();
        std::fs::write(&path, format!("{prompt}\n")).unwrap();
        let path = path.to_str().unwrap();
        let line = prompt_file_command("claude --model opus", path).unwrap();
        assert!(
            !has_shell_plumbing(&line),
            "the status line can still be added"
        );
        assert_eq!(args_of(&line, "claude"), [prompt, "--model", "opus"]);
        let line = prompt_file_command("gemini", path).unwrap();
        assert_eq!(args_of(&line, "gemini"), ["-i", prompt]);
        for none in ["aider", "", "claude | tee log"] {
            assert_eq!(prompt_file_command(none, path), None, "{none:?}");
        }
    }

    #[test]
    fn plumbing_is_read_outside_quotes_only() {
        for plain in [
            "claude",
            "claude 'a; b | c && d\ne'",
            "claude 'it'\\''s > fine'",
            "claude a\\;b",
        ] {
            assert!(!has_shell_plumbing(plain), "{plain:?}");
        }
        for plumbed in ["claude | tee", "a; b", "a && b", "a > f", "a\nb", "'x' ; y"] {
            assert!(has_shell_plumbing(plumbed), "{plumbed:?}");
        }
    }

    /// Adding a second Claude to a project must not collide with the first —
    /// the iced form refuses a duplicate name outright, so a colliding
    /// suggestion would read as a dead "add" button.
    #[test]
    fn names_step_around_what_is_taken() {
        assert_eq!(unique_agent_name(&[], "claude"), "claude");
        let taken = vec!["claude".to_string()];
        assert_eq!(unique_agent_name(&taken, "claude"), "claude-2");
        let taken = vec!["claude".to_string(), "claude-2".to_string()];
        assert_eq!(unique_agent_name(&taken, "claude"), "claude-3");
        // An unrelated name never pushes the stem along.
        let taken = vec!["web".to_string(), "codex".to_string()];
        assert_eq!(unique_agent_name(&taken, "claude"), "claude");
    }
}
