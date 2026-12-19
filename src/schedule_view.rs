//! The Schedule — every project's dated tasks as one agenda, a full-pane
//! view like Git Changes and Settings.
//!
//! The tasks and every date rule live in core (`config::schedule`,
//! `util::due`); this module owns only the widgets and the little state
//! around them. Effects — saving, closing — stay in main.rs.

use std::path::Path;

use iced::widget::{
    button, checkbox, column, container, pick_list, row, scrollable, text, text_editor, text_input,
};
use iced::{Element, Length};

use tuxflow_core::config::schedule::{Schedule, Task};
use tuxflow_core::util::due::{self, Bucket, NaiveDate, NaiveDateTime, NaiveTime};

use crate::theme::{self, CRASHED, bold, pal};
use crate::widgets;

/// What the view needs to know of an open project. Built per frame by the
/// caller from its own project list, so nothing is copied into this state.
pub struct Project<'a> {
    /// `ProjectLocation::key()` — what a task's `project` holds.
    pub key: String,
    pub name: &'a str,
    pub icon: Option<&'a Path>,
    pub remote: bool,
    /// Loaded and reachable: its agents can be started or written to.
    pub ready: bool,
    /// Its agent rows, in sidebar order — whom a task can be handed to.
    pub agents: Vec<Agent<'a>>,
}

/// An agent row of an open project, as the task card offers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent<'a> {
    /// The process name: stable, what the hand-off names.
    pub name: &'a str,
    /// What the sidebar shows for it.
    pub label: &'a str,
    pub state: AgentState,
    /// It can start with a first message (core `initial_prompt_command`):
    /// Aider, or a command line with shell plumbing, cannot.
    pub takes_prompt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Stopped,
    Idle,
    Working,
}

/// The agent a task goes to when the user has not picked one: an idle
/// running one first (it can take the task now), then a busy one, then
/// whichever is listed first. The handler asks the same question, so the
/// card and the hand-off cannot disagree.
pub fn chosen_agent<'b, 'a>(
    agents: &'b [Agent<'a>],
    picked: Option<&str>,
) -> Option<&'b Agent<'a>> {
    picked
        .and_then(|name| agents.iter().find(|agent| agent.name == name))
        .or_else(|| agents.iter().find(|a| a.state == AgentState::Idle))
        .or_else(|| agents.iter().find(|a| a.state == AgentState::Working))
        .or_else(|| agents.first())
}

#[derive(Debug, Default)]
pub struct State {
    /// Show one project's tasks only (its key).
    pub filter: Option<String>,
    /// The add/edit card, when it is up.
    pub editor: Option<Editor>,
}

/// The card that adds a task or changes one. Date and time are kept AS
/// TYPED: what they mean is asked of core's parser when it matters, so the
/// line under the field and Save can never disagree.
#[derive(Debug, Clone)]
pub struct Editor {
    /// The task being changed; `None` adds a new one.
    pub id: Option<String>,
    pub title: String,
    pub notes: text_editor::Content,
    /// The chosen project's key.
    pub project: String,
    pub date: String,
    pub time: String,
    /// Why the last Save was refused.
    pub error: Option<&'static str>,
    /// The agent picked to hand the task to (its process name); `None`
    /// takes [`chosen_agent`]'s pick.
    pub agent: Option<String>,
    /// A hand-off is waiting on the host's answer: is the agent's session
    /// still alive there? The buttons rest until it comes.
    pub checking: bool,
    /// Said under the agent row after a hand-off that could not finish in
    /// one step (a session found running on the host).
    pub note: Option<&'static str>,
}

impl Editor {
    pub fn new(project: String) -> Self {
        Self {
            id: None,
            title: String::new(),
            notes: text_editor::Content::new(),
            project,
            date: String::new(),
            time: String::new(),
            error: None,
            agent: None,
            checking: false,
            note: None,
        }
    }

    pub fn of(id: &str, task: &Task) -> Self {
        Self {
            id: Some(id.to_string()),
            title: task.title.clone(),
            notes: text_editor::Content::with_text(task.notes.as_deref().unwrap_or_default()),
            project: task.project.clone(),
            date: task
                .day()
                .map_or_else(|| task.date.clone(), due::editable_date),
            time: task.time.clone().unwrap_or_default(),
            error: None,
            agent: None,
            checking: false,
            note: None,
        }
    }

    /// Apply a field's change. Anything else is the caller's.
    pub fn edit(&mut self, msg: Msg, today: NaiveDate) {
        match msg {
            Msg::Title(value) => self.title = value,
            Msg::Notes(action) => {
                // Moving the cursor through the notes changes nothing a
                // refusal was about.
                let typed = action.is_edit();
                self.notes.perform(action);
                if !typed {
                    return;
                }
            }
            Msg::Project(choice) => {
                self.project = choice.key;
                self.agent = None;
                self.note = None;
            }
            Msg::Agent(choice) => {
                self.agent = Some(choice.name);
                self.note = None;
            }
            Msg::Date(value) => self.date = value,
            Msg::Time(value) => self.time = value,
            Msg::Quick(days) => {
                self.date = due::editable_date(due::days_ahead(today, days));
            }
            _ => return,
        }
        self.error = None;
    }

    /// What Save would store, or why it cannot.
    pub fn checked(
        &self,
        today: NaiveDate,
    ) -> Result<(NaiveDate, Option<NaiveTime>), &'static str> {
        if self.title.trim().is_empty() {
            return Err("A title is required.");
        }
        if self.date.trim().is_empty() {
            return Err("A date is required.");
        }
        let date = due::parse_date(&self.date, today)
            .ok_or("That date is not understood. Try 18.12, fri, tomorrow or +3d.")?;
        let time = match self.time.trim() {
            "" => None,
            typed => Some(
                due::parse_time(typed).ok_or("That time is not understood. Try 16:00 or 4pm.")?,
            ),
        };
        Ok((date, time))
    }
}

/// A project as the editor's picker lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub key: String,
    name: String,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

/// The title field, so opening the card can put the cursor in it.
pub fn title_input() -> iced::widget::Id {
    iced::widget::Id::new("schedule-title")
}

#[derive(Debug, Clone)]
pub enum Msg {
    Close,
    Filter(Option<String>),
    /// Tick a task off (`true`) or open it again.
    SetDone(String, bool),
    /// Raise the card for a new task, or for the task with this id.
    New,
    Edit(String),
    Title(String),
    Notes(text_editor::Action),
    Project(Choice),
    Date(String),
    Time(String),
    /// The date shortcuts: today plus this many days.
    Quick(u32),
    Submit,
    Delete,
    CancelEdit,
    /// Pick the agent the task goes to.
    Agent(AgentChoice),
    /// Save, then hand the task to the chosen agent: into its running
    /// conversation, or as the first message of a run it starts.
    Hand,
    /// Save, then start the chosen agent over with the task as its first
    /// message, ending the conversation it has.
    HandFresh,
    /// The project has no agent: save, then raise the form that adds one,
    /// which starts it with the task.
    AddAgent,
}

/// An agent as the card's picker lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentChoice {
    pub name: String,
    shown: String,
}

impl std::fmt::Display for AgentChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.shown)
    }
}

impl AgentChoice {
    fn of(agent: &Agent) -> Self {
        let state = match agent.state {
            AgentState::Stopped => "stopped",
            AgentState::Idle => "idle",
            AgentState::Working => "working",
        };
        Self {
            name: agent.name.to_string(),
            shown: format!("{} \u{b7} {state}", agent.label),
        }
    }
}

const WHEN_W: f32 = 128.0;
const PROJECT_W: f32 = 176.0;
/// Rows stop growing here: past it the title and the "in 3 days" at the
/// far end drift too far apart to read as one line.
const MAX_W: f32 = 980.0;
/// A project's avatar on its filter pill.
const PILL_ICON: f32 = 18.0;
/// The notes field: four lines, then it scrolls. Fixed, so the card under
/// the cursor does not grow while typing.
const NOTES_H: f32 = 86.0;

/// "1 overdue · 2 due today" — the header's line, and the header
/// button's tooltip.
pub fn summary((late, today): (usize, usize)) -> String {
    match (late, today) {
        (0, 0) => String::from("Nothing due today"),
        (late, 0) => format!("{late} overdue"),
        (0, today) => format!("{today} due today"),
        (late, today) => format!("{late} overdue \u{b7} {today} due today"),
    }
}

/// A project that is not open on this machine still has a name worth
/// showing: the schedule syncs, the project list need not match.
pub fn name_from_key(key: &str) -> &str {
    key.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(key)
}

pub fn view<'a>(
    state: &'a State,
    schedule: &'a Schedule,
    projects: Vec<Project<'a>>,
    now: NaiveDateTime,
) -> Element<'a, Msg> {
    let listed = schedule.listed();
    let header = row![
        text("Schedule").size(16).font(bold()),
        text(summary(schedule.counts(now)))
            .size(12)
            .color(pal().text_secondary),
        iced::widget::space::horizontal(),
        // Every task belongs to a project, so with none open there is
        // nothing to add one to; the Disabled style says so.
        button(text("New task").size(12).font(bold()))
            .padding([5, 14])
            .style(theme::primary(theme::accent_for(false)))
            .on_press_maybe((!projects.is_empty()).then_some(Msg::New)),
        widgets::close_pill(Msg::Close),
    ]
    .spacing(10)
    .align_y(iced::Alignment::Center);

    let shown: Vec<(&str, &Task)> = listed
        .iter()
        .copied()
        .filter(|(_, task)| state.filter.as_ref().is_none_or(|key| *key == task.project))
        .collect();

    let body: Element<'a, Msg> = if shown.is_empty() {
        let what = match &state.filter {
            Some(key) => format!("Nothing scheduled for {}", project_name(&projects, key)),
            None => String::from("Nothing scheduled"),
        };
        container(text(what).size(15).color(pal().dim))
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .into()
    } else {
        let mut groups = column![].padding([4, 6]);
        for bucket in Bucket::ALL {
            let rows: Vec<&(&str, &Task)> = shown
                .iter()
                .filter(|(_, task)| {
                    task.day().map(|day| due::bucket(day, now.date())) == Some(bucket)
                })
                .collect();
            if rows.is_empty() {
                continue;
            }
            let open = rows.iter().filter(|(_, task)| !task.is_done()).count();
            groups = groups.push(caption(bucket, open, now));
            for (id, task) in rows {
                groups = groups.push(task_row(id, task, &projects, now));
            }
        }
        scrollable(groups)
            .style(theme::overlay_scrollbar)
            .height(Length::Fill)
            .into()
    };

    let agenda = column![
        filter_pills(state, &listed, &projects),
        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::settings_card),
    ]
    .spacing(10)
    .max_width(MAX_W);

    // The frame Settings and the forms have — same ground, same inset,
    // header across the whole pane — so the title and Close stay put when
    // one full-pane view gives way to another. Only the agenda is held to
    // a reading width.
    let page = container(
        column![
            header,
            container(agenda)
                .center_x(Length::Fill)
                .height(Length::Fill),
        ]
        .spacing(16),
    )
    .padding(20)
    .width(Length::Fill)
    .height(Length::Fill)
    .style(theme::pane);

    // Always two layers, card or not: the agenda's scroll offset lives in
    // the widget tree, and a wrapper that comes and goes would reset it
    // each time the card opens.
    let card: Element<'a, Msg> = match &state.editor {
        Some(editor) => iced::widget::stack![
            widgets::backdrop(Msg::CancelEdit),
            container(iced::widget::opaque(editor_card(editor, &projects, now)))
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into(),
        None => iced::widget::Space::new().into(),
    };
    iced::widget::stack![page, card].into()
}

fn editor_card<'a>(
    editor: &'a Editor,
    projects: &[Project<'a>],
    now: NaiveDateTime,
) -> Element<'a, Msg> {
    let today = now.date();
    let mut choices: Vec<Choice> = projects
        .iter()
        .map(|project| Choice {
            key: project.key.clone(),
            name: project.name.to_string(),
        })
        .collect();
    // A task of a project that is not open here keeps it unless changed.
    if !choices.iter().any(|choice| choice.key == editor.project) {
        choices.push(Choice {
            key: editor.project.clone(),
            name: name_from_key(&editor.project).to_string(),
        });
    }
    let chosen = choices
        .iter()
        .find(|choice| choice.key == editor.project)
        .cloned();
    let remote = projects
        .iter()
        .find(|project| project.key == editor.project)
        .map_or_else(|| editor.project.starts_with("ssh://"), |p| p.remote);
    let accent = theme::accent_for(remote);

    let caption = |label: &'static str| {
        text(label)
            .size(11.5)
            .font(bold())
            .color(pal().text_secondary)
    };
    let field = |placeholder: &'static str, value: &'a str, on_input: fn(String) -> Msg| {
        text_input(placeholder, value)
            .on_input(on_input)
            .on_submit(Msg::Submit)
            .style(theme::input(accent))
            .padding([8, 14])
            .size(13)
    };
    let quick = |label: &'static str, days: u32| {
        button(text(label).size(11.5))
            .padding([4, 10])
            .style(theme::pill_button(accent))
            .on_press(Msg::Quick(days))
    };

    // What the typed date is taken to mean, said back before Save.
    let parsed_date = due::parse_date(&editor.date, today);
    let understood = match parsed_date {
        Some(date) => text(format!(
            "{} \u{b7} {}",
            due::day_label(date, today),
            due::relative_label(date, due::parse_time(&editor.time), now),
        ))
        .color(pal().text_secondary),
        // The placeholder already lists what can be typed.
        None if editor.date.trim().is_empty() => text(""),
        None => text("Not a date yet").color(pal().dim),
    }
    .size(11.5);

    let mut card = column![
        text(if editor.id.is_some() {
            "Edit task"
        } else {
            "New task"
        })
        .size(16)
        .font(bold()),
        column![
            caption("Title"),
            field("What needs doing", &editor.title, Msg::Title).id(title_input()),
        ]
        .spacing(6),
        column![
            caption("Notes (optional)"),
            text_editor(&editor.notes)
                .placeholder("A line or two on what it involves")
                .size(13)
                .height(NOTES_H)
                .padding([8, 14])
                .style(theme::editor(accent))
                // Enter is a new line here, so Ctrl+Enter saves, as it
                // commits from the commit box. iced offers every key
                // press to the binding, focused or not.
                .key_binding(|kp| match kp.key.as_ref() {
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter)
                        if kp.modifiers.control()
                            && matches!(kp.status, text_editor::Status::Focused { .. }) =>
                    {
                        Some(text_editor::Binding::Custom(Msg::Submit))
                    }
                    _ => text_editor::Binding::from_key_press(kp),
                })
                .on_action(Msg::Notes),
        ]
        .spacing(6),
        column![
            caption("Project"),
            pick_list(choices, chosen, Msg::Project)
                .text_size(13)
                .padding([7, 12])
                .width(Length::Fill),
        ]
        .spacing(6),
        column![
            caption("Date"),
            field("18.12, 18 dec, fri, tomorrow, +3d", &editor.date, Msg::Date),
            row![
                quick("Today", 0),
                quick("Tomorrow", 1),
                quick("+1 week", 7),
                iced::widget::space::horizontal(),
                understood,
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center),
        ]
        .spacing(6),
        column![
            caption("Time (optional)"),
            field("e.g. 16:00", &editor.time, Msg::Time),
            text("With a time, you are reminded when it is due.")
                .size(11.5)
                .color(pal().dim),
        ]
        .spacing(6),
    ]
    .spacing(14)
    .width(400);
    // Only a project open here has agents to hand the task to.
    if let Some(project) = projects.iter().find(|p| p.key == editor.project) {
        card = card.push(column![caption("Agent"), agent_row(editor, project, accent)].spacing(6));
    }
    if let Some(error) = editor.error {
        card = card.push(text(error).size(12).color(CRASHED));
    }
    let mut actions = row![].spacing(8).align_y(iced::Alignment::Center);
    if editor.id.is_some() {
        actions = actions.push(
            button(text("Delete").size(12))
                .padding([7, 16])
                .style(theme::pill_intent(CRASHED, CRASHED))
                .on_press(Msg::Delete),
        );
    }
    actions = actions
        .push(iced::widget::space::horizontal())
        .push(
            button(text("Cancel").size(12))
                .padding([7, 16])
                .style(theme::pill_button(pal().text_secondary))
                .on_press(Msg::CancelEdit),
        )
        .push(
            button(
                text(if editor.id.is_some() { "Save" } else { "Add" })
                    .size(12)
                    .font(bold()),
            )
            .padding([7, 16])
            .style(theme::primary(accent))
            .on_press(Msg::Submit),
        );
    container(card.push(actions))
        .padding(24)
        .style(theme::form_card)
        .into()
}

/// The card's "Agent" row: whom the task goes to and how, with a line
/// saying what the button will do — sending into a running conversation
/// and starting one read alike otherwise.
fn agent_row<'a>(
    editor: &'a Editor,
    project: &Project<'a>,
    accent: iced::Color,
) -> Element<'a, Msg> {
    let free = project.ready && !editor.checking;
    let hint = |line: &'static str| text(line).size(11.5).color(pal().dim);
    let action = |label: &'static str, msg: Option<Msg>| {
        button(text(label).size(12))
            .padding([7, 14])
            .style(theme::pill_button(accent))
            .on_press_maybe(msg)
    };
    let Some(agent) = chosen_agent(&project.agents, editor.agent.as_deref()) else {
        return row![
            hint("No agent in this project yet."),
            iced::widget::space::horizontal(),
            action("Add agent", free.then_some(Msg::AddAgent)),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
        .into();
    };
    let choices: Vec<AgentChoice> = project.agents.iter().map(AgentChoice::of).collect();
    let mut buttons = row![
        pick_list(choices, Some(AgentChoice::of(agent)), Msg::Agent)
            .text_size(13)
            .padding([7, 12])
            .width(Length::Fill),
    ]
    .spacing(8)
    .align_y(iced::Alignment::Center);
    let running = agent.state != AgentState::Stopped;
    if running {
        buttons = buttons.push(action(
            "New conversation",
            (free && agent.takes_prompt).then_some(Msg::HandFresh),
        ));
    }
    buttons = buttons.push(action(
        if running { "Send" } else { "Start with task" },
        (free && (running || agent.takes_prompt)).then_some(Msg::Hand),
    ));
    let line = match editor.note {
        Some(note) => note,
        None if editor.checking => "Asking the host whether it is already running\u{2026}",
        None if !project.ready => "The project is not connected.",
        None => match agent.state {
            AgentState::Stopped if !agent.takes_prompt => {
                "It cannot start with a task. Start it from the sidebar, then send."
            }
            AgentState::Stopped => "Starts it with the task as its first message.",
            AgentState::Idle => "Types the task into its conversation.",
            AgentState::Working => "It is working; the task joins its conversation.",
        },
    };
    column![buttons, hint(line)].spacing(6).into()
}

fn project_name<'a>(projects: &[Project<'a>], key: &'a str) -> &'a str {
    projects
        .iter()
        .find(|project| project.key == key)
        .map_or_else(|| name_from_key(key), |project| project.name)
}

/// "All" and one pill per project that has something listed — plus the
/// filtered one even when its last task just went, so the way back out of
/// an empty filter is still on screen. A project is its avatar and a count,
/// named on hover and while it is the one chosen: with every name shown the
/// row ran off the pane at six or seven projects.
fn filter_pills<'a>(
    state: &'a State,
    listed: &[(&'a str, &'a Task)],
    projects: &[Project<'a>],
) -> Element<'a, Msg> {
    let mut keys: Vec<&'a str> = Vec::new();
    for (_, task) in listed {
        if !keys.contains(&task.project.as_str()) {
            keys.push(&task.project);
        }
    }
    if let Some(key) = &state.filter
        && !keys.contains(&key.as_str())
    {
        keys.push(key);
    }
    // Workspace order, then the projects that are not open here.
    keys.sort_by_key(|key| {
        projects
            .iter()
            .position(|project| project.key == *key)
            .unwrap_or(usize::MAX)
    });

    let count = |open: usize| text(open.to_string()).size(11).color(pal().dim);
    let pill =
        |content: iced::widget::Row<'a, Msg>, padding: [u16; 2], accent, target: Option<String>| {
            let selected = state.filter == target;
            button(content.spacing(6).align_y(iced::Alignment::Center))
                .padding(padding)
                .style(theme::choice_pill(accent, selected))
                .on_press(Msg::Filter(target))
        };
    let open = |task: &&(&str, &Task)| !task.1.is_done();
    let mut pills = row![pill(
        row![
            text("All").size(12),
            count(listed.iter().filter(open).count())
        ],
        [4, 12],
        pal().text_secondary,
        None,
    )]
    .spacing(6)
    .align_y(iced::Alignment::Center);
    for key in keys {
        let project = projects.iter().find(|project| project.key == key);
        let remote = project.map_or_else(|| key.starts_with("ssh://"), |p| p.remote);
        let name = project.map_or_else(|| name_from_key(key), |p| p.name);
        let accent = theme::accent_for(remote);
        let tasks = listed
            .iter()
            .filter(open)
            .filter(|(_, task)| task.project == key)
            .count();
        let mut content = row![widgets::avatar(
            project.and_then(|p| p.icon),
            name,
            accent,
            remote,
            PILL_ICON
        )];
        // The chosen one is spelled out: a thin border among coloured
        // avatars is easy to miss, and one name costs little room.
        if state.filter.as_deref() == Some(key) {
            content = content.push(text(name).size(12));
        }
        pills = pills.push(widgets::tip(
            pill(
                content.push(count(tasks)),
                // The avatar is taller than a line of text: less padding
                // keeps these the height of "All".
                [3, 8],
                accent,
                Some(key.to_string()),
            )
            .into(),
            name.to_string(),
            iced::widget::tooltip::Position::Bottom,
        ));
    }
    scrollable(pills)
        .direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::new().width(0).scroller_width(0),
        ))
        .into()
}

/// A group's caption and whether it is drawn as late. A group counts its
/// OPEN tasks: one ticked today is still listed, but a task due yesterday and
/// done is not overdue, so with nothing open that group is only "Earlier".
fn heading(bucket: Bucket, open: usize, today: NaiveDate) -> (String, bool) {
    match (bucket, open) {
        (Bucket::Overdue, 0) => (String::from("Earlier"), false),
        _ => (bucket.title(today), bucket == Bucket::Overdue),
    }
}

fn caption<'a>(bucket: Bucket, open: usize, now: NaiveDateTime) -> Element<'a, Msg> {
    let (title, late) = heading(bucket, open, now.date());
    let ink = if late { CRASHED } else { pal().text_secondary };
    // Always there, empty at zero: a row that comes and goes is tree shape.
    let count = if open == 0 {
        String::new()
    } else {
        open.to_string()
    };
    container(
        row![
            text(title.to_uppercase())
                .size(10.5)
                .font(bold())
                .color(ink),
            text(count).size(10.5).color(pal().dim),
        ]
        .spacing(8),
    )
    .padding(iced::Padding {
        top: 12.0,
        right: 10.0,
        bottom: 4.0,
        left: 10.0,
    })
    .into()
}

/// A cell of fixed width that cuts its text at the edge instead of
/// wrapping or pushing the next column.
fn cell<'a>(label: iced::widget::Text<'a>, width: impl Into<Length>) -> Element<'a, Msg> {
    container(label.wrapping(text::Wrapping::None))
        .width(width)
        .clip(true)
        .into()
}

fn task_row<'a>(
    id: &'a str,
    task: &'a Task,
    projects: &[Project<'a>],
    now: NaiveDateTime,
) -> Element<'a, Msg> {
    let project = projects.iter().find(|project| project.key == task.project);
    let remote = project.map_or_else(|| task.project.starts_with("ssh://"), |p| p.remote);
    let name = project.map_or_else(|| name_from_key(&task.project), |p| p.name);
    let accent = theme::accent_for(remote);
    let done = task.is_done();
    let late = task.is_late(now);
    let day = task.day().unwrap_or(now.date());
    let ink = if done { pal().dim } else { pal().text };

    let title: Element<'a, Msg> = if done {
        container(
            iced::widget::rich_text([iced::widget::span::<(), _>(task.title.as_str())
                .strikethrough(true)
                .color(pal().dim)])
            .size(13)
            .wrapping(text::Wrapping::None),
        )
        .width(Length::Fill)
        .clip(true)
        .into()
    } else {
        cell(text(task.title.as_str()).size(13).color(ink), Length::Fill)
    };
    // One line of the notes under the title; the card has the rest.
    let title: Element<'a, Msg> = match task.notes_line() {
        Some(line) => column![
            title,
            cell(text(line).size(11.5).color(pal().dim), Length::Fill),
        ]
        .spacing(2)
        .width(Length::Fill)
        .into(),
        None => title,
    };
    let distance = if done {
        text("done").size(11.5).color(pal().dim)
    } else {
        text(due::relative_label(day, task.clock(), now))
            .size(11.5)
            .color(if late { CRASHED } else { pal().dim })
    };

    button(
        row![
            checkbox(done)
                .size(16)
                .style(theme::done_mark(accent))
                .on_toggle(move |ticked| Msg::SetDone(id.to_string(), ticked)),
            cell(
                text(due::when_label(day, task.clock(), now.date()))
                    .size(12)
                    .color(if late { CRASHED } else { pal().text_secondary }),
                WHEN_W,
            ),
            container(
                row![
                    widgets::avatar(project.and_then(|p| p.icon), name, accent, remote, 20.0),
                    text(name)
                        .size(12)
                        .color(pal().text_secondary)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            )
            .width(PROJECT_W)
            .clip(true),
            title,
            distance,
        ]
        .spacing(12)
        .align_y(iced::Alignment::Center),
    )
    .padding([7, 10])
    .width(Length::Fill)
    .style(theme::process_row(accent, false))
    .on_press(Msg::Edit(id.to_string()))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_goes_to_the_picked_agent_else_the_one_free_to_take_it() {
        let agent = |name, state| Agent {
            name,
            label: name,
            state,
            takes_prompt: true,
        };
        let agents = [
            agent("claude", AgentState::Stopped),
            agent("codex", AgentState::Working),
            agent("claude-2", AgentState::Idle),
        ];
        let name = |picked| chosen_agent(&agents, picked).map(|a| a.name);
        assert_eq!(name(None), Some("claude-2"), "idle first");
        assert_eq!(name(Some("claude")), Some("claude"));
        // A pick that is gone (renamed, removed) falls back to the rule.
        assert_eq!(name(Some("gone")), Some("claude-2"));
        assert_eq!(
            chosen_agent(&agents[..2], None).map(|a| a.name),
            Some("codex")
        );
        assert_eq!(
            chosen_agent(&agents[..1], None).map(|a| a.name),
            Some("claude")
        );
        assert_eq!(chosen_agent(&[], Some("claude")), None);
    }

    #[test]
    fn changing_the_project_forgets_the_agent_picked_for_the_last_one() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let mut editor = Editor::new(String::from("/a"));
        editor.edit(
            Msg::Agent(AgentChoice::of(&Agent {
                name: "codex",
                label: "codex",
                state: AgentState::Idle,
                takes_prompt: true,
            })),
            today,
        );
        assert_eq!(editor.agent.as_deref(), Some("codex"));
        editor.edit(
            Msg::Project(Choice {
                key: String::from("/b"),
                name: String::from("b"),
            }),
            today,
        );
        assert_eq!(editor.agent, None);
    }

    #[test]
    fn the_summary_names_only_what_there_is() {
        assert_eq!(summary((0, 0)), "Nothing due today");
        assert_eq!(summary((1, 0)), "1 overdue");
        assert_eq!(summary((0, 2)), "2 due today");
        assert_eq!(summary((1, 2)), "1 overdue \u{b7} 2 due today");
    }

    #[test]
    fn a_group_is_late_only_while_it_holds_an_open_task() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        assert_eq!(
            heading(Bucket::Overdue, 2, today),
            (String::from("Overdue"), true)
        );
        // Due yesterday, ticked today: listed until midnight, late no more.
        assert_eq!(
            heading(Bucket::Overdue, 0, today),
            (String::from("Earlier"), false)
        );
        assert_eq!(
            heading(Bucket::Later, 0, today),
            (String::from("Later"), false)
        );
    }

    #[test]
    fn the_editor_refuses_what_it_cannot_store() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let mut editor = Editor::new(String::from("/p"));
        assert_eq!(editor.checked(today), Err("A title is required."));
        editor.edit(Msg::Title(String::from("Release")), today);
        assert_eq!(editor.checked(today), Err("A date is required."));
        editor.edit(Msg::Date(String::from("someday")), today);
        assert!(editor.checked(today).is_err());
        editor.edit(Msg::Quick(1), today);
        assert_eq!(editor.date, "11 Dec 2026");
        assert_eq!(
            editor.checked(today),
            Ok((NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(), None))
        );
        editor.edit(Msg::Time(String::from("quarter past")), today);
        assert!(editor.checked(today).is_err());
        editor.edit(Msg::Time(String::from("4pm")), today);
        assert_eq!(
            editor.checked(today).map(|(_, time)| time),
            Ok(NaiveTime::from_hms_opt(16, 0, 0))
        );
    }

    #[test]
    fn editing_a_field_clears_the_refusal() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let mut editor = Editor::new(String::from("/p"));
        editor.error = Some("A title is required.");
        editor.edit(Msg::Title(String::from("x")), today);
        assert_eq!(editor.error, None);
    }

    #[test]
    fn typing_notes_clears_the_refusal_and_moving_through_them_does_not() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let mut editor = Editor::new(String::from("/p"));
        editor.error = Some("A title is required.");
        editor.edit(
            Msg::Notes(text_editor::Action::Move(text_editor::Motion::Left)),
            today,
        );
        assert!(editor.error.is_some());
        editor.edit(
            Msg::Notes(text_editor::Action::Edit(text_editor::Edit::Insert('x'))),
            today,
        );
        assert_eq!(editor.error, None);
        assert_eq!(editor.notes.text().trim_end(), "x");
    }

    #[test]
    fn an_opened_task_shows_what_it_stores() {
        let task = Task {
            project: String::from("/p"),
            title: String::from("Release 2.6"),
            date: String::from("2026-12-14"),
            time: Some(String::from("09:00")),
            notes: Some(String::from("Tag it first.\nThen publish.")),
            done: None,
        };
        let editor = Editor::of("a1", &task);
        assert_eq!(
            editor.notes.text().trim_end(),
            "Tag it first.\nThen publish."
        );
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        assert_eq!(
            (editor.date.as_str(), editor.time.as_str()),
            ("14 Dec 2026", "09:00")
        );
        assert_eq!(
            editor.checked(today),
            Ok((task.day().unwrap(), task.clock()))
        );
    }

    #[test]
    fn a_project_not_open_here_is_named_by_its_directory() {
        assert_eq!(name_from_key("/home/me/Projects/shop"), "shop");
        assert_eq!(name_from_key("ssh://host/srv/api/"), "api");
        assert_eq!(name_from_key("odd"), "odd");
    }
}
