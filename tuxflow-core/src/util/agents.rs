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
