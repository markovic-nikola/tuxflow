use std::path::Path;

use crate::config::schema::{ProcessCategory, ProcessConfig};
use crate::remote::fs::{LocalFs, ProjectFs};

#[derive(Clone, Debug)]
pub struct DetectedStack {
    pub name: String,
    pub suggested_processes: Vec<ProcessConfig>,
}

struct StackRule {
    marker_file: &'static str,
    name: &'static str,
    detect: fn(&dyn ProjectFs, &str) -> Vec<ProcessConfig>,
}

const RULES: &[StackRule] = &[
    StackRule {
        marker_file: "package.json",
        name: "Node.js",
        detect: detect_nodejs,
    },
    StackRule {
        marker_file: "Cargo.toml",
        name: "Rust",
        detect: detect_rust,
    },
    StackRule {
        marker_file: "manage.py",
        name: "Django",
        detect: detect_django,
    },
    StackRule {
        marker_file: "go.mod",
        name: "Go",
        detect: detect_go,
    },
    StackRule {
        marker_file: "composer.json",
        name: "PHP",
        detect: detect_php,
    },
    StackRule {
        marker_file: "Gemfile",
        name: "Ruby",
        detect: detect_ruby,
    },
    StackRule {
        marker_file: "docker-compose.yml",
        name: "Docker Compose",
        detect: detect_docker,
    },
    StackRule {
        marker_file: "docker-compose.yaml",
        name: "Docker Compose",
        detect: detect_docker,
    },
    StackRule {
        marker_file: "Makefile",
        name: "Make",
        detect: detect_makefile,
    },
];

/// Which lockfile names the package manager, in `PackageManager::detect`'s
/// order.
const LOCKFILES: &[&str] = &["yarn.lock", "pnpm-lock.yaml", "bun.lockb", "bun.lock"];
/// Laravel's "vite config but no package.json" question, in `detect_php`'s
/// order.
const LARAVEL_VITE_CHECKS: &[&str] = &["vite.config.js", "vite.config.ts", "package.json"];
const RAILS_BIN: &str = "bin/rails";

/// Every path detection may ask a [`ProjectFs`] about, so a remote probe
/// can fetch them all in ONE round trip (`SshFs::snapshot`) instead of one
/// per question. Built from the same tables and constants the rules read,
/// and a path missing here still resolves — it just costs a round trip of
/// its own (`detection_over_a_snapshot_asks_the_host_nothing_more` pins
/// that none is).
pub struct ProbeManifest {
    /// Files whose content is read.
    pub reads: Vec<&'static str>,
    /// Paths only tested for existence.
    pub exists: Vec<&'static str>,
}

pub fn probe_manifest() -> ProbeManifest {
    let mut exists: Vec<&'static str> = LOCKFILES.to_vec();
    exists.extend(LARAVEL_VITE_CHECKS);
    exists.push(RAILS_BIN);
    ProbeManifest {
        reads: RULES.iter().map(|r| r.marker_file).collect(),
        exists,
    }
}

pub fn detect_stacks(project_dir: &Path) -> Vec<DetectedStack> {
    detect_stacks_fs(&LocalFs::new(project_dir))
}

pub fn detect_stacks_fs(fs: &dyn ProjectFs) -> Vec<DetectedStack> {
    let mut stacks = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // Single batched existence check — one ssh round trip for remote projects
    let markers: Vec<&str> = RULES.iter().map(|r| r.marker_file).collect();
    let present = fs.exists_many(&markers);

    for (rule, present) in RULES.iter().zip(present) {
        if present && seen.insert(rule.name) {
            let content = fs.read_to_string(rule.marker_file).unwrap_or_default();
            let processes = (rule.detect)(fs, &content);
            if !processes.is_empty() {
                stacks.push(DetectedStack {
                    name: rule.name.to_string(),
                    suggested_processes: processes,
                });
            }
        }
    }

    stacks
}

/// Conservative detection for loading previously-added projects at startup.
/// Returns the narrower set the selection dialog used before npm-script expansion —
/// avoids silently introducing commands the user has never seen for existing projects.
/// The full `detect_stacks` path remains in use for the "add new project" dialog.
pub fn detect_stacks_conservative(project_dir: &Path) -> Vec<DetectedStack> {
    detect_stacks_conservative_fs(&LocalFs::new(project_dir))
}

pub fn detect_stacks_conservative_fs(fs: &dyn ProjectFs) -> Vec<DetectedStack> {
    let mut stacks = detect_stacks_fs(fs);
    apply_conservative_filter(&mut stacks);
    stacks
}

/// Trim fully-detected stacks down to the conservative subset. Applied when
/// deciding what to ADD silently (startup); the full stacks stay available
/// for listing, so Edit Project can offer everything detection found.
pub fn apply_conservative_filter(stacks: &mut Vec<DetectedStack>) {
    for stack in stacks {
        if stack.name == "Node.js" {
            let has_dev = stack.suggested_processes.iter().any(|p| p.name == "dev");
            stack.suggested_processes.retain(|p| match p.name.as_str() {
                "dev" | "build" | "test" => true,
                "start" => !has_dev,
                _ => false,
            });
        }
        if stack.name == "PHP" {
            // Keep the pre-expansion Laravel set for existing projects —
            // dev/migrate/tinker only appear in the add-project dialog.
            stack.suggested_processes.retain(|p| {
                !matches!(
                    p.name.as_str(),
                    "artisan dev" | "artisan migrate" | "artisan tinker"
                )
            });
        }
    }
}

/// Names in the conservative subset of `stacks` — what the STARTUP loader
/// would re-detect on its own.
///
/// The add-project flow detects with the full `detect_stacks`, so a selection
/// outside this set has no source to come back from on the next launch and
/// must be persisted as a custom command instead. Shared by both shells so
/// that rule can't drift between them.
pub fn conservative_names(stacks: &[DetectedStack]) -> std::collections::HashSet<String> {
    let mut conservative = stacks.to_vec();
    apply_conservative_filter(&mut conservative);
    conservative
        .iter()
        .flat_map(|s| s.suggested_processes.iter().map(|p| p.name.clone()))
        .collect()
}

/// Does adding this project warrant the command-SELECTION step, rather than
/// just asking for a name?
///
/// A project with a `tuxflow.toml` has an authored process list — there is
/// nothing to choose. Otherwise anything detected is worth choosing from:
/// the step opens with NOTHING selected (the sidebar holds what the user
/// picked, not what detection could find), so skipping it for a short list
/// would add the project with every command hidden.
pub fn needs_command_selection(config_loaded: bool, stacks: &[DetectedStack]) -> bool {
    !config_loaded && stacks.iter().any(|s| !s.suggested_processes.is_empty())
}

fn make_process(name: &str, command: &str, _auto_start: bool) -> ProcessConfig {
    ProcessConfig {
        name: name.to_string(),
        command: command.to_string(),
        working_dir: None,
        start_with_project: false,
        auto_restart: false,
        open_in_browser: false,
        restart_when_changed: Vec::new(),
        env: std::collections::BTreeMap::new(),
        category: ProcessCategory::Command,
        auto_named: false,
        display_name: None,
    }
}

enum PackageManager {
    Npm,
    Yarn,
    Pnpm,
    Bun,
}

impl PackageManager {
    fn detect(fs: &dyn ProjectFs) -> Self {
        let present = fs.exists_many(LOCKFILES);
        if present[0] {
            Self::Yarn
        } else if present[1] {
            Self::Pnpm
        } else if present[2] || present[3] {
            Self::Bun
        } else {
            Self::Npm
        }
    }

    fn run_command(&self, script: &str) -> String {
        match self {
            // yarn/bun shorthand lifecycle scripts (dev, start, build, test) skip `run`;
            // everything else needs the explicit `run` form to survive colons etc.
            Self::Yarn => format!("yarn {script}"),
            Self::Bun => format!("bun run {script}"),
            Self::Pnpm => format!("pnpm {script}"),
            Self::Npm => match script {
                "start" => "npm start".to_string(),
                "test" => "npm test".to_string(),
                _ => format!("npm run {script}"),
            },
        }
    }
}

fn detect_nodejs(fs: &dyn ProjectFs, content: &str) -> Vec<ProcessConfig> {
    let mut procs = Vec::new();

    let Ok(pkg) = serde_json::from_str::<serde_json::Value>(content) else {
        return procs;
    };
    let Some(scripts) = pkg.get("scripts").and_then(|s| s.as_object()) else {
        return procs;
    };

    let pm = PackageManager::detect(fs);

    for key in scripts.keys() {
        procs.push(make_process(key, &pm.run_command(key), false));
    }

    procs
}

fn detect_rust(_fs: &dyn ProjectFs, content: &str) -> Vec<ProcessConfig> {
    let mut procs = Vec::new();

    // Skip "cargo run" if this project would re-launch TuxFlow itself
    let is_self = std::env::var("TUXFLOW_CHILD").is_ok() || content.contains("name = \"tuxflow\"");
    if !is_self {
        procs.push(make_process("cargo run", "cargo run", true));
    }
    procs.push(make_process("cargo test", "cargo test", false));

    procs
}

fn detect_django(_fs: &dyn ProjectFs, _content: &str) -> Vec<ProcessConfig> {
    vec![
        make_process("Django server", "python manage.py runserver", true),
        make_process("Django migrate", "python manage.py migrate", false),
    ]
}

fn detect_go(_fs: &dyn ProjectFs, _content: &str) -> Vec<ProcessConfig> {
    vec![
        make_process("go run", "go run .", true),
        make_process("go test", "go test ./...", false),
    ]
}

fn is_composer_lifecycle_hook(name: &str) -> bool {
    name.starts_with("pre-")
        || name.starts_with("post-")
        || name.starts_with("pre_")
        || name.starts_with("post_")
}

/// First Laravel major that ships `php artisan dev` (server, queue, logs and
/// Vite in one TUI). Earlier ones answer "Command dev is not defined".
const ARTISAN_DEV_SINCE: u32 = 13;

/// Can any alternative of this composer constraint (`^12.0|^13.0`, `>=13.2`,
/// `13.*`) resolve to a Laravel with `artisan dev`? Read off the leading
/// major of each alternative; a constraint with no number (`*`, `dev-main`)
/// says nothing, so the command is not offered.
fn laravel_has_artisan_dev(constraint: &str) -> bool {
    constraint.split('|').any(|alt| {
        let major: String = alt
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        major.parse::<u32>().is_ok_and(|m| m >= ARTISAN_DEV_SINCE)
    })
}

fn detect_php(fs: &dyn ProjectFs, content: &str) -> Vec<ProcessConfig> {
    let mut procs = Vec::new();

    if let Ok(composer) = serde_json::from_str::<serde_json::Value>(content) {
        let laravel = composer
            .get("require")
            .and_then(|r| r.get("laravel/framework"));

        if let Some(constraint) = laravel {
            procs.push(make_process("artisan serve", "php artisan serve", true));
            if constraint.as_str().is_some_and(laravel_has_artisan_dev) {
                procs.push(make_process("artisan dev", "php artisan dev", true));
            }
            // A vite frontend normally comes with package.json scripts, which
            // the Node.js rule already surfaces with the right package
            // manager (bun/pnpm/…) — suggesting it here too would duplicate
            // that with a hardcoded npm. Only step in when there's a vite
            // config but no package.json to detect from.
            let checks = fs.exists_many(LARAVEL_VITE_CHECKS);
            if (checks[0] || checks[1]) && !checks[2] {
                procs.push(make_process("vite dev", "npm run dev", true));
            }
            procs.push(make_process("queue", "php artisan queue:work", false));
            procs.push(make_process(
                "artisan migrate",
                "php artisan migrate",
                false,
            ));
            procs.push(make_process("artisan tinker", "php artisan tinker", false));
        } else {
            procs.push(make_process("PHP server", "php -S localhost:8000", true));
        }

        // Detect composer scripts (skip lifecycle hooks)
        if let Some(scripts) = composer.get("scripts").and_then(|s| s.as_object()) {
            for key in scripts.keys() {
                if is_composer_lifecycle_hook(key) {
                    continue;
                }
                let cmd = format!("composer {key}");
                procs.push(make_process(&cmd, &cmd, false));
            }
        }
    }

    procs
}

fn detect_ruby(fs: &dyn ProjectFs, _content: &str) -> Vec<ProcessConfig> {
    if fs.exists(RAILS_BIN) {
        vec![
            make_process("Rails server", "bin/rails server", true),
            make_process("Rails console", "bin/rails console", false),
        ]
    } else {
        vec![make_process("bundle exec", "bundle exec ruby app.rb", true)]
    }
}

fn detect_makefile(_fs: &dyn ProjectFs, content: &str) -> Vec<ProcessConfig> {
    let mut procs = Vec::new();

    for line in content.lines() {
        // Skip recipe lines, comments, and lines starting with whitespace or dots
        if line.starts_with('\t')
            || line.starts_with('#')
            || line.starts_with('.')
            || line.starts_with(' ')
            || line.is_empty()
        {
            continue;
        }
        // Skip variable assignments: lines containing = without a preceding :
        // (covers VAR = val, VAR := val, VAR ::= val, VAR ?= val, VAR += val)
        if let Some(eq_pos) = line.find('=') {
            let before_eq = &line[..eq_pos];
            if !before_eq.contains(':') || before_eq.ends_with(':') || before_eq.ends_with(':') {
                continue;
            }
        }
        // Must have a colon to be a target rule
        if let Some(colon_pos) = line.find(':') {
            let target = line[..colon_pos].trim();
            if target.is_empty()
                || target.contains('%')
                || target.contains('$')
                || target.contains('/')
            {
                continue;
            }
            // Only alphanumeric, hyphens, underscores in target names
            if target
                .chars()
                .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
            {
                let cmd = format!("make {target}");
                procs.push(make_process(&cmd, &cmd, false));
            }
        }
    }

    procs
}

fn detect_docker(_fs: &dyn ProjectFs, _content: &str) -> Vec<ProcessConfig> {
    vec![
        make_process("docker compose up", "docker compose up", true),
        make_process("docker compose logs", "docker compose logs -f", false),
    ]
}
