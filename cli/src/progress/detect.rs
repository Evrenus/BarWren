//! Finds progress values in one line of plain text and decides how much each can be trusted.

use std::hash::{DefaultHasher, Hash, Hasher};

use barwren_protocol::{Progress, limits};

use super::spend;

/// How far around a value the line is examined.
const MAX_CONTEXT_CHARS: usize = 256;
/// A line with more values than this is data, not progress.
const MAX_VALUES: usize = 16;

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub progress: Progress,
    /// The line itself shows that this is progress.
    pub strong: bool,
    /// Same for all lines of one progress display.
    pub series: u64,
    /// The whole line with its values masked. Numbers inside names stay.
    pub shape: u64,
    /// Everything on the line except the value itself.
    pub rest: u64,
}

/// Words that make a number a measurement instead of progress.
const STATISTICS: &[&str] = &[
    "acc",
    "accuracy",
    "attempt",
    "attempts",
    "available",
    "battery",
    "better",
    "bigger",
    "branches",
    "compressed",
    "compression",
    "confidence",
    "cover",
    "coverage",
    "covered",
    "cpu",
    "decrease",
    "decreased",
    "defl:n",
    "deflate",
    "deflated",
    "disk",
    "efficiency",
    "error",
    "errors",
    "f1",
    "failed",
    "failures",
    "faster",
    "free",
    "functions",
    "gpu",
    "grade",
    "heap",
    "hit",
    "hits",
    "idle",
    "improved",
    "improvement",
    "increase",
    "increased",
    "larger",
    "left",
    "less",
    "load",
    "loss",
    "mem",
    "memory",
    "miss",
    "missed",
    "misses",
    "more",
    "opacity",
    "port",
    "ports",
    "precision",
    "probability",
    "quality",
    "ram",
    "rank",
    "rate",
    "rating",
    "ratio",
    "ready",
    "recall",
    "reduced",
    "reduction",
    "remaining",
    "retries",
    "retry",
    "retrying",
    "saved",
    "savings",
    "score",
    "shard",
    "shorter",
    "similarity",
    "skipped",
    "slower",
    "smaller",
    "space",
    "statements",
    "stmts",
    "stored",
    "swap",
    "thread",
    "threads",
    "threshold",
    "try",
    "usage",
    "used",
    "utilization",
    "volume",
    "vram",
    "vulnerabilities",
    "warnings",
    "worker",
    "workers",
];

/// These describe a result when they stand next to a percentage, but not next to a counter.
const PERCENT_STATISTICS: &[&str] = &[
    "copy",
    "created",
    "pass",
    "passed",
    "rename",
    "replaced",
    "rewrite",
    "success",
    "successful",
];

/// `at least 80%`, `from 10% to 20%`.
const COMPARISONS: &[&str] = &[
    "about",
    "above",
    "almost",
    "approximately",
    "around",
    "below",
    "by",
    "exceeds",
    "from",
    "least",
    "limit",
    "max",
    "maximum",
    "min",
    "minimum",
    "most",
    "nearly",
    "over",
    "than",
    "to",
    "under",
    "up",
    "vs",
    "within",
];

const PROGRESS_NOUNS: &[&str] = &[
    "asset",
    "assets",
    "batch",
    "batches",
    "chapter",
    "chapters",
    "chunk",
    "chunks",
    "complete",
    "completed",
    "crate",
    "crates",
    "document",
    "documents",
    "done",
    "download",
    "epoch",
    "epochs",
    "example",
    "examples",
    "file",
    "files",
    "finished",
    "frame",
    "frames",
    "image",
    "images",
    "item",
    "items",
    "iter",
    "iteration",
    "iterations",
    "job",
    "jobs",
    "layer",
    "layers",
    "module",
    "modules",
    "object",
    "objects",
    "package",
    "packages",
    "page",
    "pages",
    "part",
    "parts",
    "percent",
    "phase",
    "progress",
    "record",
    "records",
    "row",
    "rows",
    "scene",
    "scenes",
    "segment",
    "segments",
    "slide",
    "slides",
    "stage",
    "step",
    "steps",
    "suite",
    "suites",
    "target",
    "targets",
    "task",
    "tasks",
    "test",
    "tests",
    "tile",
    "tiles",
    "total",
    "upload",
    "url",
    "urls",
    "video",
    "videos",
];

const PAST_VERBS: &[&str] = &[
    "analyzed",
    "built",
    "bundled",
    "checked",
    "compiled",
    "converted",
    "copied",
    "downloaded",
    "encoded",
    "exported",
    "extracted",
    "fetched",
    "generated",
    "imported",
    "indexed",
    "installed",
    "linked",
    "loaded",
    "processed",
    "rendered",
    "scanned",
    "stitched",
    "synced",
    "transcribed",
    "transformed",
    "translated",
    "transferred",
    "uploaded",
    "written",
];

/// Words that end in `ing` but do not describe work.
const NOT_VERBS: &[&str] = &[
    "according",
    "anything",
    "during",
    "everything",
    "excluding",
    "existing",
    "following",
    "including",
    "listening",
    "meaning",
    "missing",
    "nothing",
    "pending",
    "regarding",
    "serving",
    "something",
    "string",
    "using",
    "waiting",
    "warning",
];

struct Word {
    text: String,
    numeric: bool,
}

fn listed(list: &[&str], word: &Word) -> bool {
    list.contains(&word.text.as_str())
}

fn is_verb(word: &Word) -> bool {
    listed(PAST_VERBS, word)
        || (word.text.len() >= 5
            && word.text.ends_with("ing")
            && word.text.bytes().all(|b| b.is_ascii_alphabetic())
            && !listed(NOT_VERBS, word))
}

/// What surrounds a value.
struct Context {
    slot: Option<Slot>,
    /// Nearest first, up to the start of the clause.
    before: Vec<Word>,
    after: Vec<Word>,
}

impl Context {
    /// Only near words count. In `adding: a.js (62%)` the percentage belongs to the file, so a verb
    /// must stand directly before a percentage. A counter may name its item: `Compiling a.c 3/15`.
    fn has_progress_word(&self, percent: bool) -> bool {
        let named = |w: &Word| listed(PROGRESS_NOUNS, w) || listed(PAST_VERBS, w);
        let verb_before = if percent {
            self.before.iter().find(|w| !w.numeric).is_some_and(is_verb)
        } else {
            self.before.iter().take(2).any(is_verb)
        };
        verb_before
            || self
                .before
                .iter()
                .take(2)
                .take_while(|w| !w.numeric)
                .any(named)
            // `42% building` is progress, but `1/2 Running` is a state.
            || self
                .after
                .iter()
                .take(2)
                .take_while(|w| !w.numeric)
                .any(|w| named(w) || (percent && is_verb(w)))
    }
}

struct Token {
    start: usize,
    end: usize,
    progress: Progress,
}

impl Token {
    fn is_percent(&self) -> bool {
        matches!(self.progress, Progress::Percent { .. })
    }
}

struct LineView {
    chars: Vec<char>,
    /// `chars` with progress bars replaced by spaces.
    plain: Vec<char>,
    has_bar: bool,
}

/// `complete` is false when more text can still follow. `3/1` can then become `3/15`.
pub fn candidates(text: &str, refreshed: bool, complete: bool) -> Vec<Candidate> {
    let may_match = text.bytes().any(|b| b.is_ascii_digit())
        && (text.contains(['%', '/']) || text.contains(" of "));
    if !may_match {
        return Vec::new();
    }
    let view = LineView::new(text);
    let tokens = view.tokens(complete);
    if tokens.is_empty() {
        return Vec::new();
    }
    let only_tokens = view.contains_only(&tokens);
    let shape = hash(&mask_values(&view.plain));
    let mut rejected_percent_end = None;
    let mut out = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let context = view.context(token);
        let paired = rejected_percent_end.is_some_and(|end| view.is_pair(end, token.start));
        if paired || view.is_statistic(token, &context, refreshed) {
            if token.is_percent() {
                rejected_percent_end = Some(token.end);
            }
            continue;
        }
        let slot = context.slot;
        let percent = token.is_percent();
        out.push(Candidate {
            progress: token.progress,
            strong: only_tokens
                || refreshed
                || view.has_bar
                || slot.is_some()
                || context.has_progress_word(percent),
            series: hash(&(percent, slot, view.series_text(token, slot))),
            shape: hash(&(index, percent, shape)),
            rest: hash(&(&view.plain[..token.start], &view.plain[token.end..])),
        });
    }
    out
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Every number becomes `#` and whitespace is collapsed.
fn mask(chars: &[char]) -> String {
    spend(chars.len());
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let separator = matches!(c, '.' | ',')
            && out.ends_with('#')
            && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        if c.is_ascii_digit() || separator {
            if !out.ends_with('#') {
                out.push('#');
            }
        } else if c.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_owned()
}

/// Like [`mask`], but `web-1` and `web-2` stay different: they are names, not values.
fn mask_values(chars: &[char]) -> String {
    let in_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '\\');
    let mut out = String::new();
    for word in chars.chunk_by(|a, b| in_word(*a) == in_word(*b)) {
        if word[0].is_alphabetic() {
            spend(word.len());
            out.extend(word);
        } else {
            let masked = mask(word);
            out.push_str(if masked.is_empty() { " " } else { &masked });
        }
    }
    out
}

/// Where a bracketed token stands. Tools that use these places print one counter there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    LineStart,
    LineEnd,
}

fn is_bar_glyph(c: char) -> bool {
    matches!(c, '=' | '#' | '>' | '|')
        || matches!(c,
            '\u{2500}' | '\u{2501}' | '\u{2578}'..='\u{257F}' // lines
            | '\u{2580}'..='\u{259F}'                         // blocks and shades
            | '■' | '□' | '▪' | '▫' | '▬' | '▭' | '▮' | '▯' | '▰' | '▱'
            | '◼' | '◻' | '●' | '○' | '⣿' | '⣀' | '⣤' | '⣶')
}

fn is_space(c: char) -> bool {
    c.is_whitespace()
}

impl LineView {
    fn new(text: &str) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let mut plain = chars.clone();
        let mut has_bar = false;
        let mut i = 0;
        while i < chars.len() {
            let end = bracketed_bar(&chars, i).or_else(|| bar_run(&chars, i));
            if let Some(end) = end {
                plain[i..end].fill(' ');
                has_bar = true;
                spend(end - i);
                i = end;
            } else if chars[i] == '>' {
                // The whole run is known to be no bar.
                i += chars[i..].iter().take_while(|c| **c == '>').count();
            } else {
                i += 1;
            }
        }
        Self {
            chars,
            plain,
            has_bar,
        }
    }

    fn tokens(&self, complete: bool) -> Vec<Token> {
        let chars = &self.chars;
        let mut tokens = Vec::new();
        let mut examined = 0;
        let mut i = 0;
        while i < chars.len() {
            if !chars[i].is_ascii_digit() {
                i += 1;
                continue;
            }
            let start = i;
            let end = number_end(chars, start);
            i = end;
            let Some(token) =
                percent_at(chars, start, end).or_else(|| counter_at(chars, start, end))
            else {
                continue;
            };
            examined += 1;
            if examined > MAX_VALUES {
                return Vec::new();
            }
            let open = !complete && !token.is_percent() && token.end == chars.len();
            if self.is_clean(&token) && !open {
                i = token.end;
                tokens.push(token);
            }
        }
        tokens
    }

    /// The nearest characters on both sides.
    fn around<'a>(chars: &'a [char], token: &Token) -> (&'a [char], &'a [char]) {
        let before = &chars[token.start.saturating_sub(MAX_CONTEXT_CHARS)..token.start];
        let after = &chars[token.end..chars.len().min(token.end + MAX_CONTEXT_CHARS)];
        spend(before.len() + after.len());
        (before, after)
    }

    /// Rejects numbers that are part of something else: a date, a path, a range, a comparison.
    fn is_clean(&self, token: &Token) -> bool {
        let (before, after) = Self::around(&self.chars, token);
        let word_start = before.iter().rposition(|c| is_space(*c));
        let word_end = after.iter().position(|c| is_space(*c));
        // The rest of a very long word is not visible here, so it cannot be judged.
        if (word_start.is_none() && before.len() == MAX_CONTEXT_CHARS)
            || (word_end.is_none() && after.len() == MAX_CONTEXT_CHARS)
        {
            return false;
        }
        let word: String = before[word_start.map_or(0, |i| i + 1)..]
            .iter()
            .chain(&after[..word_end.unwrap_or(after.len())])
            .collect();
        if word.contains("://") || word.contains('\\') {
            return false;
        }
        self.is_clean_before(token, before)
            && if token.is_percent() {
                is_clean_after_percent(after)
            } else {
                is_clean_after_counter(after) && !self.is_date(token, before, after)
            }
    }

    fn is_clean_before(&self, token: &Token, before: &[char]) -> bool {
        let percent = token.is_percent();
        let Some(&direct) = before.last() else {
            return true;
        };
        let trimmed = trim_end(before);
        let Some(&previous) = trimmed.last() else {
            return true;
        };
        let spaced = trimmed.len() < before.len();
        // The number touches or follows a progress bar.
        if self.plain[token.start - before.len() + trimmed.len() - 1] == ' ' {
            return true;
        }
        if !spaced
            && (direct.is_alphanumeric()
                || matches!(
                    direct,
                    '_' | '/' | '.' | ',' | '$' | '#' | '^' | '@' | '&' | '?' | '%' | '*' | '-'
                ))
        {
            return false;
        }
        let number_before = |i: usize| {
            trim_end(&trimmed[..i])
                .last()
                .is_some_and(|c| c.is_ascii_digit() || *c == '%')
        };
        match previous {
            '<' | '≤' | '≥' | '~' | '≈' | '±' | '+' | '/' | '−' => false,
            '-' | '–' | '—' => spaced && !(percent && number_before(trimmed.len() - 1)),
            '→' => !number_before(trimmed.len() - 1),
            '>' => {
                let body = trimmed[..trimmed.len() - 1]
                    .iter()
                    .rev()
                    .take_while(|c| matches!(c, '-' | '=' | '>'))
                    .count();
                body >= 2 || (body == 1 && !number_before(trimmed.len() - 2))
            }
            ':' => {
                spaced
                    || !trimmed[..trimmed.len() - 1]
                        .last()
                        .is_some_and(char::is_ascii_digit)
            }
            _ => true,
        }
    }

    /// `12/30 10:00:00 message` at the start of a log line.
    fn is_date(&self, token: &Token, before: &[char], after: &[char]) -> bool {
        let Progress::Steps { current, total } = token.progress else {
            return false;
        };
        let time = trim_start(after);
        let digits = time.iter().take_while(|c| c.is_ascii_digit()).count();
        current <= 31
            && total <= 31
            && !self.has_bar
            && before.iter().all(|c| !c.is_alphanumeric())
            && (1..=2).contains(&digits)
            && time.get(digits) == Some(&':')
            && time.get(digits + 1).is_some_and(char::is_ascii_digit)
    }

    /// Nothing but tokens, brackets and a spinner.
    fn contains_only(&self, tokens: &[Token]) -> bool {
        spend(self.plain.len());
        let mut rest = self.plain.clone();
        for token in tokens {
            rest[token.start..token.end].fill(' ');
        }
        !rest.iter().any(|c| c.is_alphanumeric())
            && rest.iter().filter(|c| !is_space(**c)).count() <= 6
    }

    /// `85% (6/7)`: the counter explains the percentage.
    fn is_pair(&self, percent_end: usize, counter_start: usize) -> bool {
        counter_start >= percent_end
            && counter_start - percent_end <= MAX_CONTEXT_CHARS
            && self.chars[percent_end..counter_start]
                .iter()
                .all(|c| is_space(*c) || matches!(c, '(' | '['))
    }

    fn context(&self, token: &Token) -> Context {
        let (before, after) = Self::around(&self.plain, token);
        let slot = self.slot(token);
        Context {
            slot,
            before: words_before(before),
            // Text after `[ 42%]` at the start of a line names the item, not the value.
            after: if slot == Some(Slot::LineStart) {
                Vec::new()
            } else {
                words_after(after)
            },
        }
    }

    /// A column of a table: wide gaps on both sides, as in `web   1/2   Running`.
    fn is_table_cell(&self, token: &Token) -> bool {
        let (before, after) = Self::around(&self.plain, token);
        let label = trim_end(before);
        let next = trim_start(after);
        !label.is_empty()
            && !next.is_empty()
            && before.len() - label.len() >= 2
            && after.len() - next.len() >= 2
    }

    fn is_statistic(&self, token: &Token, context: &Context, refreshed: bool) -> bool {
        let Context { before, after, .. } = context;
        let percent = token.is_percent();
        let measured =
            |word: &Word| listed(STATISTICS, word) || (percent && listed(PERCENT_STATISTICS, word));
        if before.iter().take_while(|w| !w.numeric).any(measured)
            || after
                .iter()
                .take(4)
                .take_while(|w| !w.numeric)
                .any(measured)
        {
            return true;
        }
        let may_be_table = !refreshed && !self.has_bar && context.slot.is_none();
        if may_be_table
            && self.is_table_cell(token)
            && !(percent && context.has_progress_word(percent))
        {
            return true;
        }
        if !percent {
            return false;
        }
        let compared = before.first().is_some_and(|w| listed(COMPARISONS, w));
        // A row of a table: `src/app.py   120   10   92%`.
        let columns = before.iter().take_while(|w| w.numeric).count();
        // `Lines : 85% ( 6/7 )`
        let summary = before.len() == 1 && before[0].text == "lines";
        compared || summary || (columns >= 2 && !refreshed && !self.has_bar)
    }

    fn slot(&self, token: &Token) -> Option<Slot> {
        let (before, after) = Self::around(&self.chars, token);
        let whole_prefix = before.len() == token.start;
        let (before, after) = (trim_end(before), trim_start(after));
        let open = *before.last()?;
        let square = open == '[' && after.first() == Some(&']');
        let round = open == '(' && after.first() == Some(&')');
        if (square || round) && whole_prefix && is_line_prefix(&before[..before.len() - 1]) {
            Some(Slot::LineStart)
        } else if square && after[1..].iter().all(|c| is_space(*c)) {
            Some(Slot::LineEnd)
        } else {
            None
        }
    }

    /// The label of the value. Spinners, bars and changing numbers do not matter.
    fn series_text(&self, token: &Token, slot: Option<Slot>) -> String {
        if slot.is_some() {
            return String::new();
        }
        mask(Self::around(&self.plain, token).0)
            .chars()
            .filter(|c| c.is_alphabetic() || *c == '#')
            .collect()
    }
}

/// `before` ends directly before the value.
fn words_before(before: &[char]) -> Vec<Word> {
    let from = (0..before.len())
        .rev()
        .find(|&i| ends_clause(before, i))
        .map_or(0, |i| i + 1);
    let mut words = split_words(&before[from..]);
    words.reverse();
    words.truncate(8);
    words
}

/// `after` starts directly after the value.
fn words_after(after: &[char]) -> Vec<Word> {
    // An opening bracket directly after the value explains it: `85% (coverage)`.
    let from = after
        .iter()
        .position(|c| !(is_space(*c) || matches!(c, ')' | ']' | '(' | '[')))
        .unwrap_or(after.len());
    let to = (from..after.len())
        .find(|&i| ends_clause(after, i) || matches!(after[i], '(' | '['))
        .unwrap_or(after.len());
    split_words(&after[from..to])
}

fn trim_end(chars: &[char]) -> &[char] {
    let len = chars
        .iter()
        .rposition(|c| !is_space(*c))
        .map_or(0, |i| i + 1);
    &chars[..len]
}

fn trim_start(chars: &[char]) -> &[char] {
    let start = chars.iter().position(|c| !is_space(*c));
    &chars[start.unwrap_or(chars.len())..]
}

/// At least three bar characters in a row. Prompts and quotes such as `>>>` do not count.
fn bar_run(chars: &[char], start: usize) -> Option<usize> {
    let len = chars[start..]
        .iter()
        .take_while(|c| is_bar_glyph(**c))
        .count();
    let run = &chars[start..start + len];
    (len >= 3 && run.iter().any(|c| *c != '>')).then_some(start + len)
}

/// `[=>        ]`, `|█▏      |`, `[          ]`, `<====----->`.
fn bracketed_bar(chars: &[char], start: usize) -> Option<usize> {
    let close = match chars[start] {
        '[' => ']',
        '(' => ')',
        '|' => '|',
        '<' => '>',
        _ => return None,
    };
    let mut glyphs = 0;
    for (i, &c) in chars.iter().enumerate().skip(start + 1) {
        let len = i - start - 1;
        let next_continues = chars.get(i + 1).is_some_and(|n| matches!(n, '-' | '='));
        if c == close && !(close == '>' && next_continues) {
            let enough = if close == '|' { glyphs >= 1 } else { true };
            return (len >= 5 && enough).then_some(i + 1);
        }
        if is_bar_glyph(c) || matches!(c, '-' | '*' | '.' | '·') {
            glyphs += 1;
        } else if !(is_space(c) && close != '>') {
            return None;
        }
    }
    None
}

/// Only other bracketed groups, a step number, a time or symbols come first.
fn is_line_prefix(prefix: &[char]) -> bool {
    let mut rest = prefix;
    loop {
        rest = trim_start(rest);
        let Some(&first) = rest.first() else {
            return true;
        };
        if first == '[' {
            let Some(close) = rest.iter().position(|c| *c == ']') else {
                return false;
            };
            rest = &rest[close + 1..];
            continue;
        }
        let len = rest
            .iter()
            .position(|c| is_space(*c) || *c == '[')
            .unwrap_or(rest.len());
        let word = &rest[..len];
        let has_letter = word.iter().any(|c| c.is_alphabetic());
        let time = word.contains(&':') && !has_letter;
        let step = first == '#' && len > 1 && word[1..].iter().all(char::is_ascii_digit);
        let symbol = len <= 2 && !word.iter().any(|c| c.is_alphanumeric());
        if len == 0 || !(time || step || symbol) {
            return false;
        }
        rest = &rest[len..];
    }
}

/// Digits with single `.` or `,` separators inside.
fn number_end(chars: &[char], start: usize) -> usize {
    let mut end = start;
    while chars.get(end).is_some_and(char::is_ascii_digit)
        || (chars.get(end).is_some_and(|c| matches!(c, '.' | ','))
            && chars.get(end + 1).is_some_and(char::is_ascii_digit))
    {
        end += 1;
    }
    end
}

fn percent_at(chars: &[char], start: usize, end: usize) -> Option<Token> {
    let sign = if chars.get(end).is_some_and(|c| is_space(*c)) {
        end + 1
    } else {
        end
    };
    if chars.get(sign) != Some(&'%') {
        return None;
    }
    let number: String = chars[start..end].iter().collect();
    Some(Token {
        start,
        end: sign + 1,
        progress: Progress::Percent {
            value: parse_percent(&number)?,
        },
    })
}

fn counter_at(chars: &[char], start: usize, end: usize) -> Option<Token> {
    let skip = |mut i: usize| {
        while chars.get(i).is_some_and(|c| is_space(*c)) {
            i += 1;
        }
        i
    };
    let separator = skip(end);
    let second = if chars.get(separator) == Some(&'/') {
        let second = skip(separator + 1);
        // `3 /15` looks like a number and a path.
        if separator > end && second == separator + 1 {
            return None;
        }
        second
    } else if separator > end && chars[separator..].starts_with(&['o', 'f', ' ']) {
        skip(separator + 2)
    } else {
        return None;
    };
    if !chars.get(second).is_some_and(char::is_ascii_digit) {
        return None;
    }
    let second_end = number_end(chars, second);
    let number = |from: usize, to: usize| parse_count(&chars[from..to].iter().collect::<String>());
    Some(Token {
        start,
        end: second_end,
        progress: steps(number(start, end)?, number(second, second_end)?)
            .filter(|p| !matches!(p, Progress::Steps { total: 1, .. }))?,
    })
}

fn is_clean_after_percent(after: &[char]) -> bool {
    let Some(&direct) = after.first() else {
        return true;
    };
    if direct.is_alphanumeric()
        || matches!(
            direct,
            '_' | '%' | '/' | '&' | ';' | '+' | '*' | '-' | '–' | '=' | '"' | '\'' | '`'
        )
    {
        return false;
    }
    // `10% - 20%`, `50% -> 42%`
    let rest = trim_start(after);
    let marks = rest
        .iter()
        .take_while(|c| matches!(c, '-' | '–' | '—' | '>' | '→' | '='))
        .count();
    if marks == 0 || marks > 2 {
        return true;
    }
    let arrow = rest[..marks].iter().any(|c| matches!(c, '>' | '→'));
    let next = trim_start(&rest[marks..]);
    let end = number_end(next, 0);
    end == 0 || !(arrow || percent_at(next, 0, end).is_some())
}

fn is_clean_after_counter(after: &[char]) -> bool {
    let Some(&direct) = after.first() else {
        return true;
    };
    let followed = after.get(1).is_some_and(|c| c.is_alphanumeric());
    if direct.is_alphanumeric()
        || matches!(direct, '_' | '/' | '\\' | '%' | '"' | '\'')
        || (matches!(direct, '.' | '-' | ':' | ',' | '+') && followed)
    {
        return false;
    }
    !matches!(trim_start(after).first(), Some('/' | '%'))
}

fn ends_clause(chars: &[char], i: usize) -> bool {
    let c = chars[i];
    let space_after = chars.get(i + 1).is_none_or(|n| is_space(*n));
    let space_before = i == 0 || is_space(chars[i - 1]);
    match c {
        ',' | ';' | '|' | '│' | '┃' => true,
        '.' | '!' => space_after,
        '-' | '–' | '—' | '·' | '•' => space_after && space_before,
        _ => false,
    }
}

fn split_words(chars: &[char]) -> Vec<Word> {
    chars
        .split(|c| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '\\' | ':' | '\'')))
        .filter_map(|part| {
            let text: String = part.iter().collect();
            let text = text
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            (!text.is_empty()).then(|| Word {
                numeric: text.starts_with(|c: char| c.is_ascii_digit()),
                text,
            })
        })
        .collect()
}

/// Accepts a decimal point or a decimal comma.
pub fn parse_percent(number: &str) -> Option<f64> {
    let number = number.trim().trim_end_matches('%').trim_end();
    if !number.starts_with(|c: char| c.is_ascii_digit())
        || !number
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b','))
    {
        return None;
    }
    let value: f64 = number.replacen(',', ".", 1).parse().ok()?;
    (0.0..=100.0).contains(&value).then_some(value)
}

/// Accepts `1234` and `1,234`.
pub fn parse_count(number: &str) -> Option<u64> {
    let number = number.trim();
    let mut groups = number.split(',');
    let first = groups.next()?;
    let mut digits = first.to_owned();
    for group in groups {
        if first.is_empty() || first.len() > 3 || group.len() != 3 {
            return None;
        }
        digits.push_str(group);
    }
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub fn steps(current: u64, total: u64) -> Option<Progress> {
    (current <= total && (1..=limits::MAX_TOTAL).contains(&total))
        .then_some(Progress::Steps { current, total })
}
