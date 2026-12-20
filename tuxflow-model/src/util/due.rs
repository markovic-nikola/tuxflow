//! Calendar arithmetic for the schedule: which group a date falls in, how
//! it reads, and what a typed date means.
//!
//! The one module that knows the user's time zone. Everything else in the
//! app shows time as a span ("resets in 1 h 12 min") precisely so it never
//! has to; a task due "Monday 09:00" cannot be shown that way. Only
//! [`now_local`] reads the clock — every other function takes `today` or
//! `now` as an argument, so the rules are tested without one.

use chrono::{Datelike, Duration, Local, Months, Weekday};
// The date types every caller speaks, so the shell needs no chrono of its own.
pub use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

/// How a date is written in `schedule.toml`.
pub const DATE_FORMAT: &str = "%Y-%m-%d";
/// How a time of day is written in `schedule.toml`.
pub const TIME_FORMAT: &str = "%H:%M";

/// The wall clock where the user sits.
pub fn now_local() -> NaiveDateTime {
    Local::now().naive_local()
}

/// A date in its stored form, nothing looser.
pub fn stored_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, DATE_FORMAT).ok()
}

/// A time of day in its stored form, nothing looser.
pub fn stored_time(text: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(text, TIME_FORMAT).ok()
}

/// The agenda's groups, in the order they are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bucket {
    Overdue,
    Today,
    Tomorrow,
    ThisWeek,
    NextWeek,
    Later,
}

impl Bucket {
    pub const ALL: [Bucket; 6] = [
        Bucket::Overdue,
        Bucket::Today,
        Bucket::Tomorrow,
        Bucket::ThisWeek,
        Bucket::NextWeek,
        Bucket::Later,
    ];

    /// The group's caption. Today and tomorrow carry their date, so the
    /// rows beneath can show a bare time.
    pub fn title(self, today: NaiveDate) -> String {
        match self {
            Bucket::Overdue => String::from("Overdue"),
            Bucket::Today => format!("Today · {}", today.format("%a %-d %b")),
            Bucket::Tomorrow => {
                format!(
                    "Tomorrow · {}",
                    (today + Duration::days(1)).format("%a %-d %b")
                )
            }
            Bucket::ThisWeek => String::from("This week"),
            Bucket::NextWeek => String::from("Next week"),
            Bucket::Later => String::from("Later"),
        }
    }
}

/// The group `date` belongs to. Weeks start on Monday, so on a Sunday
/// "this week" is already empty and Monday is "tomorrow".
pub fn bucket(date: NaiveDate, today: NaiveDate) -> Bucket {
    let days = (date - today).num_days();
    let week_end = 6 - i64::from(today.weekday().num_days_from_monday());
    match days {
        d if d < 0 => Bucket::Overdue,
        0 => Bucket::Today,
        1 => Bucket::Tomorrow,
        d if d <= week_end => Bucket::ThisWeek,
        d if d <= week_end + 7 => Bucket::NextWeek,
        _ => Bucket::Later,
    }
}

/// Whether a task due at `date` (and `time`, when it has one) is past. A
/// task without a time is not late until its day is over.
pub fn is_late(date: NaiveDate, time: Option<NaiveTime>, now: NaiveDateTime) -> bool {
    match time {
        Some(time) => date.and_time(time) <= now,
        None => date < now.date(),
    }
}

/// True when the due instant lies in `(prev, now]` — the moment to remind.
/// Wall-clock on both ends, so a task that came due while the machine was
/// suspended is caught by the first check after it wakes.
pub fn came_due(prev: NaiveDateTime, now: NaiveDateTime, date: NaiveDate, time: NaiveTime) -> bool {
    let due = date.and_time(time);
    prev < due && due <= now
}

/// "Mon 14 Dec", with the year once it is not the obvious one.
pub fn day_label(date: NaiveDate, today: NaiveDate) -> String {
    if date.year() != today.year() && (date - today).num_days().abs() > 180 {
        date.format("%a %-d %b %Y").to_string()
    } else {
        date.format("%a %-d %b").to_string()
    }
}

/// `today` plus a number of days (a form's "Tomorrow", "+1 week").
pub fn days_ahead(today: NaiveDate, days: u32) -> NaiveDate {
    today + Duration::days(i64::from(days))
}

/// A date as a form field shows it for editing: readable, and a form
/// [`parse_date`] takes back unchanged ("14 Dec 2026").
pub fn editable_date(date: NaiveDate) -> String {
    date.format("%-d %b %Y").to_string()
}

/// A row's "when" column inside its group: the group's caption already
/// says the day for today and tomorrow, and the month for the two weeks.
pub fn when_label(date: NaiveDate, time: Option<NaiveTime>, today: NaiveDate) -> String {
    let clock = time.map(|t| t.format(TIME_FORMAT).to_string());
    let day = match bucket(date, today) {
        Bucket::Today | Bucket::Tomorrow => return clock.unwrap_or_else(|| "Any time".into()),
        Bucket::ThisWeek | Bucket::NextWeek => date.format("%a %-d").to_string(),
        Bucket::Overdue | Bucket::Later => day_label(date, today),
    };
    match clock {
        Some(clock) => format!("{day} · {clock}"),
        None => day,
    }
}

/// How far off the task is: "in 4 h", "tomorrow", "2 days late".
pub fn relative_label(date: NaiveDate, time: Option<NaiveTime>, now: NaiveDateTime) -> String {
    let days = (date - now.date()).num_days();
    let plural = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match days {
        d if d < 0 => format!("{} late", plural(-d, "day")),
        0 => match time {
            None => String::from("today"),
            Some(time) => {
                let minutes = (date.and_time(time) - now).num_minutes();
                match minutes {
                    m if m >= 60 => format!("in {} h", m / 60),
                    m if m > 0 => format!("in {m} min"),
                    m if m > -1 => String::from("now"),
                    m if m > -60 => format!("{} min late", -m),
                    m => format!("{} h late", -m / 60),
                }
            }
        },
        1 => String::from("tomorrow"),
        d if d < 14 => format!("in {d} days"),
        d if d < 60 => format!("in {}", plural(d / 7, "week")),
        d => format!("in {}", plural(d / 30, "month")),
    }
}

/// The few words a sidebar card and the status bar put before a title:
/// "Overdue", "15:00", "Today", "Fri 10:00", "Thu 17".
pub fn hint_label(date: NaiveDate, time: Option<NaiveTime>, now: NaiveDateTime) -> String {
    let clock = time.map(|t| t.format(TIME_FORMAT).to_string());
    if is_late(date, time, now) {
        return String::from("Overdue");
    }
    match (bucket(date, now.date()), clock) {
        (Bucket::Today, Some(clock)) => clock,
        (Bucket::Today, None) => String::from("Today"),
        (_, Some(clock)) => format!("{} {clock}", date.format("%a")),
        (_, None) => date.format("%a %-d").to_string(),
    }
}

const WEEKDAYS: [(&str, Weekday); 7] = [
    ("monday", Weekday::Mon),
    ("tuesday", Weekday::Tue),
    ("wednesday", Weekday::Wed),
    ("thursday", Weekday::Thu),
    ("friday", Weekday::Fri),
    ("saturday", Weekday::Sat),
    ("sunday", Weekday::Sun),
];

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// A name given by at least its first three letters ("fri", "sept").
fn named<T: Copy>(word: &str, names: impl IntoIterator<Item = (&'static str, T)>) -> Option<T> {
    if word.len() < 3 {
        return None;
    }
    names
        .into_iter()
        .find(|(name, _)| name.starts_with(word))
        .map(|(_, value)| value)
}

fn month_named(word: &str) -> Option<u32> {
    named(word, MONTHS.iter().copied().zip(1u32..))
}

/// What a typed date means, read on `today`.
///
/// Accepts the stored form (`2026-12-18`), day-first numbers (`18.12`,
/// `18/12/2026`, a bare `18`), month names (`18 dec`, `dec 18`), a weekday
/// (`fri` — the next one, never today), `today`, `tomorrow`, and offsets
/// (`+3d`, `+2w`, `+1m`, a bare `+3` in days). A date without a year is the
/// next time that date comes round. `None` for anything else, including a
/// day that does not exist.
pub fn parse_date(input: &str, today: NaiveDate) -> Option<NaiveDate> {
    let text = input.trim().to_lowercase();
    match text.as_str() {
        "" => return None,
        "today" | "tod" => return Some(today),
        "tomorrow" | "tom" | "tmrw" => return today.succ_opt(),
        _ => {}
    }
    if let Some(offset) = text.strip_prefix('+') {
        return parse_offset(offset.trim(), today);
    }
    if let Some(date) = stored_date(&text) {
        return Some(date);
    }
    if let Some(weekday) = named(&text, WEEKDAYS) {
        let ahead =
            (7 + weekday.num_days_from_monday() - today.weekday().num_days_from_monday()) % 7;
        let ahead = if ahead == 0 { 7 } else { ahead };
        return Some(today + Duration::days(i64::from(ahead)));
    }
    let parts: Vec<&str> = text
        .split(['.', '/', '-', ' ', ','])
        .filter(|part| !part.is_empty())
        .collect();
    let number = |part: &str| part.parse::<u32>().ok();
    let (day, month, year) = match parts.as_slice() {
        [day] => {
            let day = number(day)?;
            let this_month = today.with_day(day).filter(|date| *date >= today);
            return this_month.or_else(|| {
                today
                    .with_day(1)?
                    .checked_add_months(Months::new(1))?
                    .with_day(day)
            });
        }
        [a, b] => match (number(a), number(b)) {
            (Some(day), Some(month)) => (day, month, None),
            (Some(day), None) => (day, month_named(b)?, None),
            (None, Some(day)) => (day, month_named(a)?, None),
            (None, None) => return None,
        },
        [a, b, year] => {
            let year = number(year)?;
            let year = if year < 100 { year + 2000 } else { year };
            match (number(a), number(b)) {
                (Some(day), Some(month)) => (day, month, Some(year)),
                (Some(day), None) => (day, month_named(b)?, Some(year)),
                (None, Some(day)) => (day, month_named(a)?, Some(year)),
                (None, None) => return None,
            }
        }
        _ => return None,
    };
    match year {
        Some(year) => NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day),
        None => NaiveDate::from_ymd_opt(today.year(), month, day)
            .filter(|date| *date >= today)
            .or_else(|| NaiveDate::from_ymd_opt(today.year() + 1, month, day)),
    }
}

fn parse_offset(text: &str, today: NaiveDate) -> Option<NaiveDate> {
    let (count, unit) = match text.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => text.split_at(at),
        None => (text, "d"),
    };
    let count: u32 = count.parse().ok()?;
    match unit.trim() {
        "d" | "day" | "days" => today.checked_add_signed(Duration::days(i64::from(count))),
        "w" | "week" | "weeks" => today.checked_add_signed(Duration::weeks(i64::from(count))),
        "m" | "month" | "months" => today.checked_add_months(Months::new(count)),
        _ => None,
    }
}

/// What a typed time of day means: `16:00`, `16.00`, `1600`, `900`, `16`,
/// `4pm`, `4:30 pm`. `None` for anything else — the caller decides that an
/// empty field means "no time".
pub fn parse_time(input: &str) -> Option<NaiveTime> {
    let text: String = input
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let (body, half) = if let Some(body) = text.strip_suffix("pm") {
        (body, Some(true))
    } else if let Some(body) = text.strip_suffix("am") {
        (body, Some(false))
    } else {
        (text.as_str(), None)
    };
    let (hour, minute) = match body.split_once([':', '.']) {
        Some((hour, minute)) if minute.len() == 2 => (hour.parse().ok()?, minute.parse().ok()?),
        Some(_) => return None,
        None if !body.is_empty() && body.chars().all(|c| c.is_ascii_digit()) => match body.len() {
            1 | 2 => (body.parse().ok()?, 0),
            3 | 4 => {
                let (hour, minute) = body.split_at(body.len() - 2);
                (hour.parse().ok()?, minute.parse().ok()?)
            }
            _ => return None,
        },
        None => return None,
    };
    let hour: u32 = match half {
        Some(_) if hour == 0 || hour > 12 => return None,
        Some(true) if hour < 12 => hour + 12,
        Some(false) if hour == 12 => 0,
        _ => hour,
    };
    NaiveTime::from_hms_opt(hour, minute, 0)
}

#[cfg(test)]
mod tests {

    /// The cases the phone app's port is tested against too.
    #[test]
    fn buckets_match_the_shared_fixture() {
        let fixture = include_str!("../../tests/fixtures/due_buckets.tsv");
        let mut cases = 0;
        for line in fixture
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            let cols: Vec<&str> = line.split('\t').collect();
            let [today, date, group] = cols[..] else {
                panic!("bad fixture line {line:?}");
            };
            let want = match group {
                "overdue" => Bucket::Overdue,
                "today" => Bucket::Today,
                "tomorrow" => Bucket::Tomorrow,
                "this_week" => Bucket::ThisWeek,
                "next_week" => Bucket::NextWeek,
                "later" => Bucket::Later,
                other => panic!("unknown group {other:?}"),
            };
            let got = bucket(stored_date(date).unwrap(), stored_date(today).unwrap());
            assert_eq!(got, want, "{line}");
            cases += 1;
        }
        assert!(cases > 20);
    }
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn at(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    /// Thursday 10 December 2026.
    fn thursday() -> NaiveDate {
        day(2026, 12, 10)
    }

    #[test]
    fn buckets_follow_the_calendar_week() {
        let today = thursday();
        assert_eq!(bucket(day(2026, 12, 8), today), Bucket::Overdue);
        assert_eq!(bucket(today, today), Bucket::Today);
        assert_eq!(bucket(day(2026, 12, 11), today), Bucket::Tomorrow);
        assert_eq!(bucket(day(2026, 12, 13), today), Bucket::ThisWeek);
        assert_eq!(bucket(day(2026, 12, 14), today), Bucket::NextWeek);
        assert_eq!(bucket(day(2026, 12, 20), today), Bucket::NextWeek);
        assert_eq!(bucket(day(2026, 12, 21), today), Bucket::Later);
    }

    #[test]
    fn a_sunday_has_no_rest_of_week() {
        let sunday = day(2026, 12, 13);
        assert_eq!(bucket(day(2026, 12, 14), sunday), Bucket::Tomorrow);
        assert_eq!(bucket(day(2026, 12, 15), sunday), Bucket::NextWeek);
        assert_eq!(bucket(day(2026, 12, 20), sunday), Bucket::NextWeek);
        assert_eq!(bucket(day(2026, 12, 21), sunday), Bucket::Later);
    }

    #[test]
    fn buckets_cross_the_year_end() {
        let today = day(2026, 12, 30);
        assert_eq!(bucket(day(2026, 12, 31), today), Bucket::Tomorrow);
        assert_eq!(bucket(day(2027, 1, 3), today), Bucket::ThisWeek);
        assert_eq!(bucket(day(2027, 1, 4), today), Bucket::NextWeek);
        assert_eq!(bucket(day(2027, 1, 11), today), Bucket::Later);
    }

    #[test]
    fn a_task_without_a_time_is_late_only_after_its_day() {
        let now = thursday().and_time(at(11, 0));
        assert!(!is_late(thursday(), None, now));
        assert!(is_late(day(2026, 12, 9), None, now));
        assert!(is_late(thursday(), Some(at(9, 0)), now));
        assert!(is_late(thursday(), Some(at(11, 0)), now));
        assert!(!is_late(thursday(), Some(at(15, 0)), now));
    }

    #[test]
    fn due_is_caught_once_and_across_a_gap() {
        let due = at(15, 0);
        let before = thursday().and_time(at(14, 59));
        let after = thursday().and_time(at(15, 0));
        assert!(came_due(before, after, thursday(), due));
        // The next check starts where this one ended: no second reminder.
        assert!(!came_due(
            after,
            thursday().and_time(at(15, 1)),
            thursday(),
            due
        ));
        // Suspended overnight across the due time.
        let woke = day(2026, 12, 11).and_time(at(8, 0));
        assert!(came_due(before, woke, thursday(), due));
        // Already past when the app started watching.
        assert!(!came_due(after, woke, thursday(), due));
    }

    #[test]
    fn rows_say_only_what_their_group_does_not() {
        let today = thursday();
        assert_eq!(when_label(today, Some(at(15, 0)), today), "15:00");
        assert_eq!(when_label(today, None, today), "Any time");
        assert_eq!(
            when_label(day(2026, 12, 14), Some(at(9, 0)), today),
            "Mon 14 · 09:00"
        );
        assert_eq!(when_label(day(2026, 12, 15), None, today), "Tue 15");
        assert_eq!(when_label(day(2026, 12, 8), None, today), "Tue 8 Dec");
        assert_eq!(when_label(day(2026, 12, 29), None, today), "Tue 29 Dec");
        assert_eq!(when_label(day(2027, 9, 1), None, today), "Wed 1 Sep 2027");
        assert_eq!(Bucket::Today.title(today), "Today · Thu 10 Dec");
        assert_eq!(Bucket::Tomorrow.title(today), "Tomorrow · Fri 11 Dec");
    }

    #[test]
    fn distance_reads_in_the_nearest_unit() {
        let now = thursday().and_time(at(11, 0));
        let rel = |date, time| relative_label(date, time, now);
        assert_eq!(rel(day(2026, 12, 8), None), "2 days late");
        assert_eq!(rel(day(2026, 12, 9), None), "1 day late");
        assert_eq!(rel(thursday(), None), "today");
        assert_eq!(rel(thursday(), Some(at(15, 0))), "in 4 h");
        assert_eq!(rel(thursday(), Some(at(11, 20))), "in 20 min");
        assert_eq!(rel(thursday(), Some(at(11, 0))), "now");
        assert_eq!(rel(thursday(), Some(at(10, 40))), "20 min late");
        assert_eq!(rel(thursday(), Some(at(8, 0))), "3 h late");
        assert_eq!(rel(day(2026, 12, 11), Some(at(10, 0))), "tomorrow");
        assert_eq!(rel(day(2026, 12, 14), None), "in 4 days");
        assert_eq!(rel(day(2026, 12, 29), None), "in 2 weeks");
        assert_eq!(rel(day(2027, 3, 10), None), "in 3 months");
    }

    #[test]
    fn hints_are_a_few_words() {
        let now = thursday().and_time(at(11, 0));
        assert_eq!(hint_label(day(2026, 12, 8), None, now), "Overdue");
        assert_eq!(hint_label(thursday(), Some(at(9, 0)), now), "Overdue");
        assert_eq!(hint_label(thursday(), Some(at(15, 0)), now), "15:00");
        assert_eq!(hint_label(thursday(), None, now), "Today");
        assert_eq!(
            hint_label(day(2026, 12, 11), Some(at(10, 0)), now),
            "Fri 10:00"
        );
        assert_eq!(hint_label(day(2026, 12, 17), None, now), "Thu 17");
    }

    #[test]
    fn typed_dates() {
        let today = thursday();
        let parse = |text| parse_date(text, today);
        assert_eq!(parse("2026-12-18"), Some(day(2026, 12, 18)));
        assert_eq!(parse(" Today "), Some(today));
        assert_eq!(parse("tomorrow"), Some(day(2026, 12, 11)));
        assert_eq!(parse("18.12"), Some(day(2026, 12, 18)));
        assert_eq!(parse("18.12."), Some(day(2026, 12, 18)));
        assert_eq!(parse("18/12/2026"), Some(day(2026, 12, 18)));
        assert_eq!(parse("5.1.27"), Some(day(2027, 1, 5)));
        assert_eq!(parse("18 dec"), Some(day(2026, 12, 18)));
        assert_eq!(parse("Dec 18"), Some(day(2026, 12, 18)));
        assert_eq!(parse("5 january 2027"), Some(day(2027, 1, 5)));
        assert_eq!(parse("+3d"), Some(day(2026, 12, 13)));
        assert_eq!(parse("+3"), Some(day(2026, 12, 13)));
        assert_eq!(parse("+2w"), Some(day(2026, 12, 24)));
        assert_eq!(parse("+1m"), Some(day(2027, 1, 10)));
    }

    #[test]
    fn a_date_without_a_year_is_its_next_occurrence() {
        let today = thursday();
        assert_eq!(parse_date("10.12", today), Some(today));
        assert_eq!(parse_date("9.12", today), Some(day(2027, 12, 9)));
        assert_eq!(parse_date("5 jan", today), Some(day(2027, 1, 5)));
        assert_eq!(parse_date("18", today), Some(day(2026, 12, 18)));
        assert_eq!(parse_date("10", today), Some(today));
        assert_eq!(parse_date("5", today), Some(day(2027, 1, 5)));
    }

    #[test]
    fn a_weekday_is_the_next_one_never_today() {
        let today = thursday();
        assert_eq!(parse_date("fri", today), Some(day(2026, 12, 11)));
        assert_eq!(parse_date("Monday", today), Some(day(2026, 12, 14)));
        assert_eq!(parse_date("thu", today), Some(day(2026, 12, 17)));
        assert_eq!(parse_date("wed", today), Some(day(2026, 12, 16)));
    }

    #[test]
    fn nonsense_dates_are_refused() {
        let today = thursday();
        for text in [
            "",
            "soon",
            "31.2",
            "32",
            "0.5",
            "fr",
            "12.13.2026",
            "+x",
            "1.2.3.4",
        ] {
            assert_eq!(parse_date(text, today), None, "{text:?}");
        }
        // 31 in a month that has passed it, and the next one has none.
        assert_eq!(parse_date("31", day(2026, 1, 31)), Some(day(2026, 1, 31)));
        assert_eq!(parse_date("31", day(2026, 3, 31)), Some(day(2026, 3, 31)));
        assert_eq!(parse_date("30", day(2026, 1, 31)), None);
    }

    #[test]
    fn typed_times() {
        assert_eq!(parse_time("16:00"), Some(at(16, 0)));
        assert_eq!(parse_time("9:05"), Some(at(9, 5)));
        assert_eq!(parse_time("16.30"), Some(at(16, 30)));
        assert_eq!(parse_time("1600"), Some(at(16, 0)));
        assert_eq!(parse_time("900"), Some(at(9, 0)));
        assert_eq!(parse_time("16"), Some(at(16, 0)));
        assert_eq!(parse_time("9"), Some(at(9, 0)));
        assert_eq!(parse_time("4pm"), Some(at(16, 0)));
        assert_eq!(parse_time("4:30 PM"), Some(at(16, 30)));
        assert_eq!(parse_time("12am"), Some(at(0, 0)));
        assert_eq!(parse_time("12pm"), Some(at(12, 0)));
        for text in [
            "", "25:00", "12:60", "16:0", "13pm", "0am", "noon", "12345", "1:2:3",
        ] {
            assert_eq!(parse_time(text), None, "{text:?}");
        }
    }

    #[test]
    fn an_editable_date_parses_back_to_itself() {
        for date in [
            day(2026, 12, 14),
            day(2027, 1, 5),
            day(2025, 5, 31),
            day(2028, 2, 29),
        ] {
            let shown = editable_date(date);
            assert_eq!(parse_date(&shown, thursday()), Some(date), "{shown}");
        }
        assert_eq!(editable_date(day(2026, 12, 14)), "14 Dec 2026");
    }

    #[test]
    fn stored_forms_round_trip() {
        let date = day(2026, 1, 5);
        assert_eq!(
            stored_date(&date.format(DATE_FORMAT).to_string()),
            Some(date)
        );
        assert_eq!(
            stored_time(&at(9, 5).format(TIME_FORMAT).to_string()),
            Some(at(9, 5))
        );
        assert_eq!(stored_date("5.1.2026"), None);
    }
}
