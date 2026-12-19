//! The schedule as an agent reaches it over MCP: its own project's tasks,
//! to read, add and tick off. Changing or deleting a task stays with the
//! user, and so does every other project's schedule — the socket is per
//! project, and so is what comes through it.
//!
//! These run in the app, on the machine the user sits at, and that is
//! what dates are read against: an agent on a host in another time zone
//! saying "tomorrow" means the user's tomorrow.

use rmcp::schemars;
use serde::Serialize;

use crate::config::schedule::{Schedule, Task};
use crate::util::due::{self, DATE_FORMAT, NaiveDateTime, TIME_FORMAT};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct TaskInfo {
    /// Pass to complete_task.
    pub id: String,
    pub title: String,
    /// A few lines on what the task involves, when it has any.
    pub notes: Option<String>,
    /// YYYY-MM-DD, in the user's time zone.
    pub date: String,
    /// HH:MM; absent when the task is due any time that day.
    pub time: Option<String>,
    pub done: bool,
    /// Open and past its date (or its time today).
    pub overdue: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct TaskList {
    /// Today's date where the user is (YYYY-MM-DD) — judge "this week"
    /// and "overdue" against this, not against your own clock.
    pub today: String,
    /// Earliest first.
    pub tasks: Vec<TaskInfo>,
}

/// `project`'s tasks: the open ones, and with `include_done` the finished
/// ones the file still holds.
pub fn list(
    schedule: &Schedule,
    project: &str,
    include_done: bool,
    now: NaiveDateTime,
) -> TaskList {
    let mut tasks: Vec<TaskInfo> = schedule
        .tasks
        .iter()
        .filter(|(_, task)| task.project == project && (include_done || !task.is_done()))
        .map(|(id, task)| TaskInfo {
            id: id.clone(),
            title: task.title.clone(),
            notes: task.notes.clone(),
            date: task.date.clone(),
            time: task.time.clone(),
            done: task.is_done(),
            overdue: task.is_late(now),
        })
        .collect();
    tasks.sort_by(|a, b| {
        (&a.date, a.time.is_none(), &a.time).cmp(&(&b.date, b.time.is_none(), &b.time))
    });
    TaskList {
        today: now.date().format(DATE_FORMAT).to_string(),
        tasks,
    }
}

/// What was added, for the agent's reply and the user's toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub id: String,
    pub title: String,
    /// "Mon 14 Dec at 09:00".
    pub when: String,
}

/// Add a task to `project`. `date` and `time` are read by the same parser
/// as the app's own form. A date already past is refused rather than
/// stored as overdue: from an agent it is far more often a wrong idea of
/// today's date than a task meant for yesterday.
pub fn add(
    schedule: &mut Schedule,
    project: &str,
    title: &str,
    date: &str,
    time: Option<&str>,
    notes: Option<&str>,
    now: NaiveDateTime,
) -> Result<Added, String> {
    let today = now.date();
    let title = title.trim();
    if title.is_empty() {
        return Err("A task needs a title".into());
    }
    let day = due::parse_date(date, today).ok_or_else(|| {
        format!("Could not read the date {date:?}: use YYYY-MM-DD, or tomorrow, fri, +3d")
    })?;
    if day < today {
        return Err(format!(
            "{} is in the past: today is {} for the user",
            day.format(DATE_FORMAT),
            today.format(DATE_FORMAT)
        ));
    }
    let clock = match time.map(str::trim).filter(|time| !time.is_empty()) {
        None => None,
        Some(time) => Some(
            due::parse_time(time)
                .ok_or_else(|| format!("Could not read the time {time:?}: use HH:MM"))?,
        ),
    };
    let id = schedule.add(project, title, day, clock, notes.unwrap_or_default());
    let mut when = due::day_label(day, today);
    if let Some(clock) = clock {
        when = format!("{when} at {}", clock.format(TIME_FORMAT));
    }
    Ok(Added {
        id,
        title: title.to_string(),
        when,
    })
}

/// Tick off `project`'s task `id`; returns its title. A task of another
/// project is "not found" like one that does not exist.
pub fn complete(schedule: &mut Schedule, project: &str, id: &str) -> Result<String, String> {
    let title = schedule
        .tasks
        .get(id)
        .filter(|task| task.project == project)
        .map(|task| task.title.clone())
        .ok_or_else(|| format!("No task with id {id:?} in this project (see list_tasks)"))?;
    schedule.set_done(id, true);
    Ok(title)
}

/// What an agent is handed when the user sends it a task from the
/// schedule: the title, the notes, and the id with the way to tick it off,
/// so the agenda clears itself when the work is done. The tool is named
/// conditionally — an agent without TuxFlow's MCP server still gets a
/// task it can do, and a sentence it can ignore.
pub fn agent_prompt(id: &str, task: &Task) -> String {
    let mut prompt = task.title.trim().to_string();
    if let Some(notes) = task
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        prompt.push_str("\n\n");
        prompt.push_str(notes);
    }
    prompt.push_str(&format!(
        "\n\n(This is task {id} from the user's TuxFlow schedule. When it is done, \
         tick it off with the complete_task tool and that id, if you have it.)"
    ));
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::due::{NaiveDate, NaiveTime};

    #[test]
    fn a_handed_task_carries_its_notes_and_how_to_close_it() {
        let mut task = Task {
            title: String::from(" Ship the release "),
            ..Task::default()
        };
        assert_eq!(
            agent_prompt("17", &task),
            "Ship the release\n\n(This is task 17 from the user's TuxFlow schedule. When it \
             is done, tick it off with the complete_task tool and that id, if you have it.)"
        );
        task.notes = Some(String::from("Tag it\nthen bump AUR\n"));
        assert!(
            agent_prompt("17", &task).starts_with("Ship the release\n\nTag it\nthen bump AUR\n\n(")
        );
    }

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 10)
            .unwrap()
            .and_time(NaiveTime::from_hms_opt(11, 0, 0).unwrap())
    }

    fn schedule() -> (tempfile::TempDir, Schedule) {
        let dir = tempfile::tempdir().unwrap();
        let schedule = Schedule::load_from(dir.path().join("schedule.toml"), now().date());
        (dir, schedule)
    }

    #[test]
    fn an_agent_sees_its_own_project_only() {
        let (_dir, mut schedule) = schedule();
        add(
            &mut schedule,
            "/mine",
            "Later",
            "2026-12-18",
            None,
            None,
            now(),
        )
        .unwrap();
        add(
            &mut schedule,
            "/mine",
            "Sooner",
            "tomorrow",
            Some("9:00"),
            Some("Tag it first.\nThen publish."),
            now(),
        )
        .unwrap();
        add(
            &mut schedule,
            "/other",
            "Not mine",
            "tomorrow",
            None,
            None,
            now(),
        )
        .unwrap();
        let listed = list(&schedule, "/mine", false, now());
        assert_eq!(listed.today, "2026-12-10");
        let titles: Vec<&str> = listed.tasks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["Sooner", "Later"]);
        assert_eq!(listed.tasks[0].date, "2026-12-11");
        assert_eq!(listed.tasks[0].time.as_deref(), Some("09:00"));
        assert_eq!(
            listed.tasks[0].notes.as_deref(),
            Some("Tag it first.\nThen publish.")
        );
        assert_eq!(listed.tasks[1].notes, None);
        assert!(!listed.tasks[0].overdue);
    }

    #[test]
    fn adding_says_when_it_understood() {
        let (_dir, mut schedule) = schedule();
        let added = add(
            &mut schedule,
            "/p",
            "  Release 2.6 ",
            "mon",
            Some("09:00"),
            None,
            now(),
        )
        .unwrap();
        assert_eq!(added.title, "Release 2.6");
        assert_eq!(added.when, "Mon 14 Dec at 09:00");
        assert!(schedule.tasks.contains_key(&added.id));
        let untimed = add(
            &mut schedule,
            "/p",
            "Renew",
            "today",
            Some(" "),
            None,
            now(),
        )
        .unwrap();
        assert_eq!(untimed.when, "Thu 10 Dec");
    }

    #[test]
    fn what_cannot_be_stored_is_refused_with_the_reason() {
        let (_dir, mut schedule) = schedule();
        let mut refused = |title, date, time| {
            add(&mut schedule, "/p", title, date, time, None, now()).unwrap_err()
        };
        assert!(refused(" ", "tomorrow", None).contains("title"));
        assert!(refused("x", "soonish", None).contains("soonish"));
        assert!(refused("x", "tomorrow", Some("teatime")).contains("teatime"));
        // An agent a year behind on the date.
        let past = refused("x", "2025-12-18", None);
        assert!(
            past.contains("in the past") && past.contains("2026-12-10"),
            "{past}"
        );
        assert!(schedule.tasks.is_empty());
    }

    #[test]
    fn completing_stays_inside_the_project() {
        let (_dir, mut schedule) = schedule();
        let mine = add(
            &mut schedule,
            "/mine",
            "Mine",
            "tomorrow",
            None,
            None,
            now(),
        )
        .unwrap();
        let theirs = add(
            &mut schedule,
            "/other",
            "Theirs",
            "tomorrow",
            None,
            None,
            now(),
        )
        .unwrap();
        assert!(complete(&mut schedule, "/mine", &theirs.id).is_err());
        assert!(complete(&mut schedule, "/mine", "nope").is_err());
        assert!(!schedule.tasks[&theirs.id].is_done());
        assert_eq!(
            complete(&mut schedule, "/mine", &mine.id).as_deref(),
            Ok("Mine")
        );
        assert!(schedule.tasks[&mine.id].is_done());
        // Finished tasks are listed only on request.
        assert!(list(&schedule, "/mine", false, now()).tasks.is_empty());
        let all = list(&schedule, "/mine", true, now());
        assert!(all.tasks[0].done && !all.tasks[0].overdue);
    }
}
