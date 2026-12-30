//! The words on a card. Pure, so the window code only has to draw them.

use barwren_protocol::{Progress, Source, TaskState};

use crate::card::Card;

/// Everything a card shows except its bar. An equal face needs no new drawing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Face {
    pub state: TaskState,
    pub stale: bool,
    pub title: String,
    /// Where the job comes from: `Claude Code · my-project`.
    pub origin: String,
    pub value: Value,
    /// The left text below the bar.
    pub step: String,
    /// The right text below the bar.
    pub status: String,
    /// Why the job failed.
    pub message: String,
}

/// The large text on the right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    /// The strong part: `42`, `3`, `2:14`.
    pub main: String,
    /// The quiet part that follows it: `%`, `/15`.
    pub unit: String,
    /// The widest text this job can show, to reserve the width.
    pub reserve: String,
}

impl Face {
    pub fn new(card: &Card, compact: bool) -> Self {
        let failed = card.state == TaskState::Failed;
        let mut origin = source_name(card.source).to_owned();
        if let Some(project) = &card.project {
            // Isolated, so that a right-to-left name does not reorder the rest.
            origin.push_str(" · \u{2068}");
            origin.push_str(project);
            origin.push('\u{2069}');
        }
        let step = match card.state {
            TaskState::Running => card.step.clone(),
            TaskState::Succeeded => card.message.clone().or_else(|| card.step.clone()),
            TaskState::Failed => None,
        };
        Self {
            state: card.state,
            stale: is_stale(card),
            title: card.title.clone(),
            origin,
            value: Value::new(card),
            step: step.unwrap_or_default(),
            status: status(card, compact).unwrap_or_default(),
            message: card.message.clone().filter(|_| failed).unwrap_or_default(),
        }
    }
}

pub fn is_stale(card: &Card) -> bool {
    card.state == TaskState::Running && card.stale_minutes.is_some()
}

/// Steps up to this number are shown as numbers.
const MAX_SHOWN_TOTAL: u64 = 9_999_999;

impl Value {
    fn percent(value: f64) -> Self {
        Self {
            // Rounded down, so that 100% appears only when it is true.
            main: (value.clamp(0.0, 100.0).floor() as u32).to_string(),
            unit: "%".into(),
            reserve: "100%".into(),
        }
    }

    fn new(card: &Card) -> Self {
        let word = |word: &str| Self {
            main: word.into(),
            unit: String::new(),
            reserve: word.into(),
        };
        match (card.state, card.progress) {
            (TaskState::Succeeded, _) => word("Done"),
            (TaskState::Failed, _) => word("Failed"),
            (TaskState::Running, Progress::Percent { value }) => Self::percent(value),
            // For example bytes. The numbers would leave no space for the title.
            (TaskState::Running, Progress::Steps { current, total }) if total > MAX_SHOWN_TOTAL => {
                Self::percent(current as f64 / total as f64 * 100.0)
            }
            (TaskState::Running, Progress::Steps { current, total }) => Self {
                main: current.to_string(),
                unit: format!("/{total}"),
                reserve: format!("{total}/{total}"),
            },
            (TaskState::Running, Progress::Unknown) => {
                let main = elapsed(card.elapsed_ms);
                let zeros = main.replace(|c: char| c.is_ascii_digit(), "0");
                Self {
                    reserve: if zeros.len() < 5 {
                        "00:00".into()
                    } else {
                        zeros
                    },
                    main,
                    unit: String::new(),
                }
            }
        }
    }
}

fn source_name(source: Source) -> &'static str {
    match source {
        Source::ClaudeCode => "Claude Code",
        Source::Codex => "Codex",
        Source::Other => "Other",
    }
}

fn status(card: &Card, compact: bool) -> Option<String> {
    match card.state {
        TaskState::Succeeded => {
            return (!compact).then(|| format!("in {}", elapsed(card.elapsed_ms)));
        }
        TaskState::Failed => return None,
        TaskState::Running => {}
    }
    if let Some(minutes) = card.stale_minutes {
        return Some(stale(minutes));
    }
    if let Some(seconds) = card.eta_seconds {
        return Some(time_left(seconds, compact));
    }
    if compact {
        return None;
    }
    Some(match card.progress {
        // The large value already shows the time.
        Progress::Unknown => "elapsed".into(),
        _ => format!("{} elapsed", elapsed(card.elapsed_ms)),
    })
}

/// `0:09`, `2:14`, `1:02:14`
fn elapsed(ms: u64) -> String {
    let total = ms / 1_000;
    let (hours, minutes, seconds) = (total / 3_600, total % 3_600 / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// `40 s left`, `About 2 min left`, `About 1 h 5 min left`
fn time_left(seconds: u64, short: bool) -> String {
    let seconds = seconds.max(1);
    if seconds < 60 {
        return format!("{seconds} s left");
    }
    let minutes = seconds.saturating_add(30) / 60;
    let amount = match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    };
    if short {
        format!("{amount} left")
    } else {
        format!("About {amount} left")
    }
}

/// `No update for 10m`, `No update for 1h 5m`
fn stale(minutes: u64) -> String {
    let minutes = minutes.max(1);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("No update for {minutes}m"),
        (hours, 0) => format!("No update for {hours}h"),
        (hours, minutes) => format!("No update for {hours}h {minutes}m"),
    }
}

/// Whether the first letter with a direction runs from right to left.
pub fn is_right_to_left(text: &str) -> bool {
    text.chars().find(|c| c.is_alphabetic()).is_some_and(|c| {
        matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}'
                | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}')
    })
}

/// More than the jobs that can exist at the same time.
const REMEMBERED: usize = 256;

/// Finds what a screen reader has to say: only a start, a success and a failure are worth it.
#[derive(Debug, Default)]
pub struct Announcer {
    /// The last announced state of each card, the most recent card last. Cards also leave when
    /// the user hides them, so a missing card stays known for a while.
    known: Vec<(String, TaskState)>,
}

impl Announcer {
    pub fn changes(&mut self, cards: &[Card]) -> Vec<String> {
        let mut texts = Vec::new();
        for card in cards {
            let known = self.known.iter().position(|(id, _)| *id == card.id);
            let before = known.map(|index| self.known.remove(index).1);
            self.known.push((card.id.clone(), card.state));
            if before == Some(card.state) {
                continue;
            }
            texts.push(match (card.state, &card.message) {
                (TaskState::Running, _) => format!("Started: {}", card.title),
                (TaskState::Succeeded, _) => format!("Done: {}", card.title),
                (TaskState::Failed, None) => format!("Failed: {}", card.title),
                (TaskState::Failed, Some(why)) => format!("Failed: {}. {why}", card.title),
            });
        }
        let excess = self.known.len().saturating_sub(REMEMBERED);
        self.known.drain(..excess);
        texts
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn card(id: &str) -> Card {
        Card {
            id: id.into(),
            title: format!("Job {id}"),
            source: Source::ClaudeCode,
            project: Some("shop".into()),
            step: Some("frames".into()),
            state: TaskState::Running,
            progress: Progress::Percent { value: 42.9 },
            elapsed_ms: 65_999,
            eta_seconds: Some(134),
            stale_minutes: None,
            message: None,
        }
    }

    #[test]
    fn shows_a_percentage_with_the_time_left() {
        let face = Face::new(&card("a"), false);
        assert_eq!((&*face.value.main, &*face.value.unit), ("42", "%"));
        assert_eq!(face.origin, "Claude Code · \u{2068}shop\u{2069}");
        assert_eq!(face.step, "frames");
        assert_eq!(face.status, "About 2 min left");
        assert_eq!(Face::new(&card("a"), true).status, "2 min left");
    }

    #[test]
    fn never_shows_100_percent_too_early() {
        let mut card = card("a");
        card.progress = Progress::Percent { value: 99.99 };
        assert_eq!(Face::new(&card, false).value.main, "99");
    }

    #[test]
    fn shows_steps_and_the_elapsed_time_without_an_estimate() {
        let mut card = card("a");
        card.progress = Progress::Steps {
            current: 3,
            total: 15,
        };
        card.eta_seconds = None;
        let face = Face::new(&card, false);
        assert_eq!((&*face.value.main, &*face.value.unit), ("3", "/15"));
        assert_eq!(face.value.reserve, "15/15");
        assert_eq!(face.status, "1:05 elapsed");
        assert_eq!(Face::new(&card, true).status, "");
    }

    #[test]
    fn invents_no_value_for_unknown_progress() {
        let mut card = card("a");
        card.progress = Progress::Unknown;
        card.eta_seconds = None;
        let face = Face::new(&card, false);
        assert_eq!((&*face.value.main, &*face.value.unit), ("1:05", ""));
        assert_eq!(face.value.reserve, "00:00");
        assert_eq!(face.status, "elapsed");
        card.elapsed_ms = 3_734_000;
        let value = Face::new(&card, false).value;
        assert_eq!((&*value.main, &*value.reserve), ("1:02:14", "0:00:00"));
    }

    #[test]
    fn shows_the_result() {
        let mut card = card("a");
        card.state = TaskState::Succeeded;
        card.message = Some("42 files".into());
        let face = Face::new(&card, false);
        assert_eq!(face.value.main, "Done");
        assert_eq!((&*face.step, &*face.status), ("42 files", "in 1:05"));
        assert_eq!(face.message, "");
        card.state = TaskState::Failed;
        let face = Face::new(&card, false);
        assert_eq!(face.value.main, "Failed");
        assert_eq!((&*face.step, &*face.status), ("", ""));
        assert_eq!(face.message, "42 files");
    }

    #[test]
    fn a_stale_job_shows_no_time_left() {
        let mut card = card("a");
        card.stale_minutes = Some(65);
        let face = Face::new(&card, true);
        assert!(face.stale);
        assert_eq!(face.status, "No update for 1h 5m");
        assert_eq!(stale(0), "No update for 1m");
        assert_eq!(stale(120), "No update for 2h");
    }

    #[test]
    fn words_for_the_time_left() {
        assert_eq!(time_left(0, false), "1 s left");
        assert_eq!(time_left(59, false), "59 s left");
        assert_eq!(time_left(60, false), "About 1 min left");
        assert_eq!(time_left(3_600, false), "About 1 h left");
        assert_eq!(time_left(3_899, false), "About 1 h 5 min left");
        assert!(time_left(u64::MAX, true).ends_with(" left"));
    }

    #[test]
    fn finds_the_direction_of_a_text() {
        assert!(is_right_to_left("12 שלום abc"));
        assert!(is_right_to_left("مرحبا"));
        assert!(!is_right_to_left("Çeviri שלום"));
        assert!(!is_right_to_left("42 %"));
    }

    #[test]
    fn announces_start_success_and_failure_but_not_progress() {
        let mut announcer = Announcer::default();
        let mut cards = [card("a"), card("b")];
        assert_eq!(
            announcer.changes(&cards),
            ["Started: Job a", "Started: Job b"]
        );
        cards[0].progress = Progress::Percent { value: 50.0 };
        assert!(announcer.changes(&cards).is_empty());
        cards[0].state = TaskState::Succeeded;
        cards[1].state = TaskState::Failed;
        cards[1].message = Some("Exit code 1".into());
        assert_eq!(
            announcer.changes(&cards),
            ["Done: Job a", "Failed: Job b. Exit code 1"]
        );
    }

    #[test]
    fn does_not_announce_a_job_again_after_the_panel_was_hidden() {
        let mut announcer = Announcer::default();
        assert_eq!(announcer.changes(&[card("a")]).len(), 1);
        assert!(announcer.changes(&[]).is_empty());
        assert!(announcer.changes(&[card("a")]).is_empty());
        for i in 0..2 * REMEMBERED {
            announcer.changes(&[card(&i.to_string())]);
        }
        assert_eq!(announcer.known.len(), REMEMBERED);
    }

    #[test]
    fn huge_numbers_of_steps_become_a_percentage() {
        let mut card = card("a");
        let mut shown = |current, total| {
            card.progress = Progress::Steps { current, total };
            let value = Face::new(&card, false).value;
            format!("{}{}", value.main, value.unit)
        };
        assert_eq!(shown(5, 9_999_999), "5/9999999");
        assert_eq!(shown(9_999_999, 10_000_000), "99%");
        assert_eq!(shown(1_000_000_000_000, 1_000_000_000_000), "100%");
    }
}
