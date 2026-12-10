//! The Schedule — every project's dated tasks as one agenda, a full-pane
//! view like Git Changes and Settings.
//!
//! The tasks and every date rule live in core (`config::schedule`,
//! `util::due`); this module owns only the widgets and the little state
//! around them. Effects — saving, closing — stay in main.rs.

use std::path::Path;

use iced::widget::{button, checkbox, column, container, row, scrollable, text};
use iced::{Element, Length};

use tuxflow_core::config::schedule::{Schedule, Task};
use tuxflow_core::util::due::{self, Bucket, NaiveDateTime};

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
}

#[derive(Debug, Default)]
pub struct State {
    /// Show one project's tasks only (its key).
    pub filter: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Close,
    Filter(Option<String>),
    /// Tick a task off (`true`) or open it again.
    SetDone(String, bool),
}

const WHEN_W: f32 = 128.0;
const PROJECT_W: f32 = 176.0;
/// Rows stop growing here: past it the title and the "in 3 days" at the
/// far end drift too far apart to read as one line.
const MAX_W: f32 = 980.0;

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
fn name_from_key(key: &str) -> &str {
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
        button(text("Close").size(12))
            .padding([5, 14])
            .style(theme::pill_button(pal().text_secondary))
            .on_press(Msg::Close),
        text("Schedule").size(13).font(bold()),
        text(summary(schedule.counts(now)))
            .size(12)
            .color(pal().text_secondary),
        iced::widget::space::horizontal(),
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
            groups = groups.push(caption(bucket, rows.len(), now));
            for (id, task) in rows {
                groups = groups.push(task_row(id, task, &projects, now));
            }
        }
        scrollable(groups)
            .style(theme::overlay_scrollbar)
            .height(Length::Fill)
            .into()
    };

    let page = column![
        header,
        filter_pills(state, &listed, &projects),
        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::settings_card),
    ]
    .spacing(10)
    .max_width(MAX_W);

    container(page)
        .padding(12)
        .center_x(Length::Fill)
        .height(Length::Fill)
        .style(theme::ground)
        .into()
}

fn project_name<'a>(projects: &[Project<'a>], key: &'a str) -> &'a str {
    projects
        .iter()
        .find(|project| project.key == key)
        .map_or_else(|| name_from_key(key), |project| project.name)
}

/// "All" and one pill per project that has something listed — plus the
/// filtered one even when its last task just went, so the way back out of
/// an empty filter is still on screen.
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

    let pill = |label: String, count: usize, accent, target: Option<String>| {
        let selected = state.filter == target;
        button(
            row![
                text(label).size(12),
                text(count.to_string()).size(11).color(pal().dim),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center),
        )
        .padding([4, 12])
        .style(theme::choice_pill(accent, selected))
        .on_press(Msg::Filter(target))
    };
    let open = |task: &&(&str, &Task)| !task.1.is_done();
    let mut pills = row![pill(
        String::from("All"),
        listed.iter().filter(open).count(),
        pal().text_secondary,
        None,
    )]
    .spacing(6);
    for key in keys {
        let remote = projects
            .iter()
            .find(|project| project.key == key)
            .map_or_else(|| key.starts_with("ssh://"), |project| project.remote);
        let count = listed
            .iter()
            .filter(open)
            .filter(|(_, task)| task.project == key)
            .count();
        pills = pills.push(pill(
            project_name(projects, key).to_string(),
            count,
            theme::accent_for(remote),
            Some(key.to_string()),
        ));
    }
    scrollable(pills)
        .direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::new().width(0).scroller_width(0),
        ))
        .into()
}

fn caption<'a>(bucket: Bucket, count: usize, now: NaiveDateTime) -> Element<'a, Msg> {
    let ink = if bucket == Bucket::Overdue {
        CRASHED
    } else {
        pal().text_secondary
    };
    container(
        row![
            text(bucket.title(now.date()).to_uppercase())
                .size(10.5)
                .font(bold())
                .color(ink),
            text(count.to_string()).size(10.5).color(pal().dim),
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
    let distance = if done {
        text("done").size(11.5).color(pal().dim)
    } else {
        text(due::relative_label(day, task.clock(), now))
            .size(11.5)
            .color(if late { CRASHED } else { pal().dim })
    };

    container(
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
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_names_only_what_there_is() {
        assert_eq!(summary((0, 0)), "Nothing due today");
        assert_eq!(summary((1, 0)), "1 overdue");
        assert_eq!(summary((0, 2)), "2 due today");
        assert_eq!(summary((1, 2)), "1 overdue \u{b7} 2 due today");
    }

    #[test]
    fn a_project_not_open_here_is_named_by_its_directory() {
        assert_eq!(name_from_key("/home/me/Projects/shop"), "shop");
        assert_eq!(name_from_key("ssh://host/srv/api/"), "api");
        assert_eq!(name_from_key("odd"), "odd");
    }
}
