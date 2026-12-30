//! Finds real progress in the output of a job. Pure: no I/O and no clock of its own.
//!
//! Wrong progress is worse than none. A value counts at once only when the line itself shows that
//! it is progress. Everything else must first rise in a second line of the same shape.

mod detect;
mod lines;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use barwren_protocol::Progress;
use regex::{Captures, Regex, RegexBuilder};

use detect::Candidate;
use lines::{Assembler, Item};

/// Another progress display takes over only after the current one was silent for this long.
const SWITCH_AFTER: Duration = Duration::from_secs(3);
const MAX_WEAK_SHAPES: usize = 64;
/// Similar lines with different details that arrive faster than this are a list, not a rise.
const BURST: Duration = Duration::from_millis(200);
const MAX_REGEX_BYTES: usize = 1 << 20;

/// A user-supplied expression for `--pattern`.
#[derive(Debug, Clone)]
pub struct Pattern {
    regex: Regex,
    groups: Groups,
}

#[derive(Debug, Clone, Copy)]
enum Groups {
    Percent(usize),
    Steps { current: usize, total: usize },
}

impl Pattern {
    pub fn parse(expression: &str) -> Result<Self, String> {
        let regex = RegexBuilder::new(expression)
            .size_limit(MAX_REGEX_BYTES)
            .dfa_size_limit(MAX_REGEX_BYTES)
            .build()
            .map_err(|e| e.to_string())?;
        let find = |name: &str| regex.capture_names().position(|n| n == Some(name));
        let groups = match (find("percent"), find("current"), find("total")) {
            (Some(percent), None, None) => Groups::Percent(percent),
            (None, Some(current), Some(total)) => Groups::Steps { current, total },
            (None, None, None) if regex.captures_len() == 2 => Groups::Percent(1),
            (None, None, None) if regex.captures_len() == 3 => Groups::Steps {
                current: 1,
                total: 2,
            },
            _ => {
                return Err("use the named group `percent`, or `current` and `total`, \
                     or 1 group (percent) or 2 groups (current, total)"
                    .into());
            }
        };
        Ok(Self { regex, groups })
    }

    fn find(&self, text: &str, complete: bool) -> Option<Progress> {
        let captures = self.regex.captures(text)?;
        let group = |captures: &Captures<'_>, index: usize| {
            captures
                .get(index)
                .filter(|m| complete || m.end() < text.len())
                .map(|m| m.as_str().to_owned())
        };
        match self.groups {
            Groups::Percent(index) => detect::parse_percent(&group(&captures, index)?)
                .map(|value| Progress::Percent { value }),
            Groups::Steps { current, total } => detect::steps(
                detect::parse_count(&group(&captures, current)?)?,
                detect::parse_count(&group(&captures, total)?)?,
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Debug, Default)]
pub struct Parser {
    pattern: Option<Pattern>,
    streams: [Assembler; 2],
    detector: Detector,
}

impl Parser {
    pub fn new(pattern: Option<Pattern>) -> Self {
        Self {
            pattern,
            ..Self::default()
        }
    }

    pub fn push(&mut self, stream: Stream, bytes: &[u8], now: Instant) {
        self.feed(stream, now, |assembler, emit| assembler.push(bytes, emit));
    }

    /// Bytes of this stream were dropped.
    pub fn gap(&mut self, stream: Stream) {
        self.streams[stream as usize].gap();
    }

    /// Call when no output arrived for a moment, while [`Parser::needs_settle`] is true.
    pub fn settle(&mut self, now: Instant) {
        for stream in [Stream::Stdout, Stream::Stderr] {
            self.feed(stream, now, |assembler, emit| assembler.settle(emit));
        }
        self.detector.settle(now);
    }

    pub fn needs_settle(&self) -> bool {
        self.detector.contender.is_some() || self.streams.iter().any(Assembler::is_unsettled)
    }

    pub fn latest(&self) -> Option<Progress> {
        self.detector.current.as_ref().map(|c| c.progress)
    }

    fn feed(
        &mut self,
        stream: Stream,
        now: Instant,
        run: impl FnOnce(&mut Assembler, &mut dyn FnMut(Item<'_>)),
    ) {
        let Self {
            pattern,
            streams,
            detector,
        } = self;
        run(
            &mut streams[stream as usize],
            &mut |item| match (item, &pattern) {
                (Item::Line { text, complete, .. }, Some(pattern)) => {
                    if let Some(progress) = pattern.find(text, complete) {
                        detector.show(progress, 0, now);
                    }
                }
                (Item::Taskbar(_), Some(_)) => {}
                (Item::Taskbar(percent), None) => {
                    let value = f64::from(percent);
                    detector.offer(Progress::Percent { value }, u64::MAX, now);
                }
                (
                    Item::Line {
                        text,
                        refreshed,
                        complete,
                    },
                    None,
                ) => {
                    let candidates = detect::candidates(text, refreshed, complete);
                    detector.observe(&candidates, complete, now);
                }
            },
        );
    }
}

#[derive(Debug, Clone, Copy)]
struct Shown {
    progress: Progress,
    series: u64,
    seen: Instant,
}

#[derive(Debug, Clone, Copy)]
struct Weak {
    shape: u64,
    rest: u64,
    progress: Progress,
    seen: Instant,
}

#[derive(Debug, Default)]
struct Detector {
    current: Option<Shown>,
    /// The latest value of another series that waits for the current one to fall silent.
    contender: Option<Shown>,
    /// The last value of each untrusted line shape.
    weak: VecDeque<Weak>,
}

impl Detector {
    fn observe(&mut self, candidates: &[Candidate], complete: bool, now: Instant) {
        let best = candidates
            .iter()
            .filter_map(|candidate| {
                let percent = matches!(candidate.progress, Progress::Percent { .. });
                let trusted = candidate.strong || self.is_current(candidate.series);
                let risen = !trusted && complete && self.has_risen(candidate, now);
                match (trusted, percent) {
                    (true, true) => Some((0, candidate)),
                    (true, false) => Some((1, candidate)),
                    (false, _) if !risen => None,
                    (false, true) => Some((2, candidate)),
                    (false, false) => Some((3, candidate)),
                }
            })
            .min_by_key(|(rank, _)| *rank);
        if let Some((_, candidate)) = best {
            self.offer(candidate.progress, candidate.series, now);
        }
    }

    fn is_current(&self, series: u64) -> bool {
        self.current.is_some_and(|c| c.series == series)
    }

    fn has_risen(&mut self, candidate: &Candidate, now: Instant) -> bool {
        let known = self.weak.iter().position(|w| w.shape == candidate.shape);
        let before = known.and_then(|i| self.weak.remove(i));
        if self.weak.len() == MAX_WEAK_SHAPES {
            self.weak.pop_front();
        }
        self.weak.push_back(Weak {
            shape: candidate.shape,
            rest: candidate.rest,
            progress: candidate.progress,
            seen: now,
        });
        let before = before
            .filter(|w| w.rest == candidate.rest || now.saturating_duration_since(w.seen) >= BURST);
        match (before.map(|w| w.progress), candidate.progress) {
            (Some(Progress::Percent { value: old }), Progress::Percent { value: new }) => new > old,
            (
                Some(Progress::Steps {
                    current: old,
                    total: old_total,
                }),
                Progress::Steps { current, total },
            ) => current > old && total == old_total,
            _ => false,
        }
    }

    fn offer(&mut self, progress: Progress, series: u64, now: Instant) {
        let accepts = match &self.current {
            None => true,
            Some(current) => {
                // A counter with the same total is the same counter, whatever the text says.
                let same_counter = matches!(
                    (current.progress, progress),
                    (Progress::Steps { total: a, .. }, Progress::Steps { total: b, .. }) if a == b
                );
                current.series == series || same_counter || is_silent(current, now)
            }
        };
        if accepts {
            self.show(progress, series, now);
        } else {
            self.contender = Some(Shown {
                progress,
                series,
                seen: now,
            });
        }
    }

    fn show(&mut self, progress: Progress, series: u64, now: Instant) {
        if !self.is_current(series) {
            self.contender = None;
        }
        self.current = Some(Shown {
            progress,
            series,
            seen: now,
        });
    }

    fn settle(&mut self, now: Instant) {
        if self.current.as_ref().is_none_or(|c| is_silent(c, now))
            && let Some(contender) = self.contender.take()
        {
            self.current = Some(contender);
        }
    }
}

fn is_silent(shown: &Shown, now: Instant) -> bool {
    now.saturating_duration_since(shown.seen) >= SWITCH_AFTER
}

/// Counts the characters that are examined, so that tests can limit the work.
#[cfg(test)]
fn spend(chars: usize) {
    tests::WORK.with(|work| work.set(work.get() + chars));
}

#[cfg(not(test))]
fn spend(_: usize) {}

#[cfg(test)]
mod tests;
