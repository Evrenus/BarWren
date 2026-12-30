//! The command line.

use std::ffi::OsString;

use barwren_protocol::{Source, limits, text};
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::context;
use crate::progress::Pattern;
use crate::setup;

/// Shows long-running jobs as small progress cards on the desktop.
#[derive(Debug, Parser)]
#[command(name = "barwren", version, arg_required_else_help = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run a command and show it as a card. Output and exit code stay the same
    Run(RunArgs),
    /// Start a card by hand and print its id
    Start(StartArgs),
    /// Update a card
    Update(UpdateArgs),
    /// Mark a card as done
    Done { id: String },
    /// Mark a card as failed
    Fail {
        id: String,
        /// Short reason
        #[arg(long)]
        message: Option<String>,
    },
    /// List the running cards
    List,
    /// Serve the Model Context Protocol over stdin and stdout
    Mcp,
    /// Register BarWren with a coding agent
    Setup {
        target: setup::Target,
        /// Undo the registration
        #[arg(long)]
        remove: bool,
    },
    /// Show example cards for about 25 seconds
    Demo {
        /// Keep the first three cards in the middle of their work for this many seconds
        #[arg(long, value_name = "SECONDS", hide = true, value_parser = clap::value_parser!(u64).range(1..=86_400))]
        hold: Option<u64>,
    },
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Title of the card [default: name of the program]
    #[arg(long)]
    pub title: Option<String>,
    /// Regular expression that finds the progress: one group for a percentage, two groups for
    /// current and total, or the named groups `percent`, `current` and `total`
    #[arg(long, value_name = "REGEX", value_parser = Pattern::parse)]
    pub pattern: Option<Pattern>,
    #[command(flatten)]
    pub source: SourceArg,
    /// The command and its arguments
    #[arg(last = true, required = true, value_name = "COMMAND")]
    pub command: Vec<OsString>,
}

#[derive(Debug, Args)]
pub struct StartArgs {
    #[arg(long, value_parser = visible)]
    pub title: String,
    /// Number of steps
    #[arg(long, value_parser = total())]
    pub total: Option<u64>,
    /// What happens now
    #[arg(long)]
    pub step: Option<String>,
    #[command(flatten)]
    pub source: SourceArg,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    pub id: String,
    /// Finished steps
    #[arg(long, value_parser = clap::value_parser!(u64).range(..=limits::MAX_TOTAL))]
    pub current: Option<u64>,
    /// Number of steps
    #[arg(long, value_parser = total())]
    pub total: Option<u64>,
    /// Progress from 0 to 100
    #[arg(long, value_parser = percent, conflicts_with_all = ["current", "total"])]
    pub percent: Option<f64>,
    /// What happens now
    #[arg(long)]
    pub step: Option<String>,
}

#[derive(Debug, Args)]
pub struct SourceArg {
    /// The tool that starts the job [default: detected]
    #[arg(long, value_enum)]
    source: Option<SourceName>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SourceName {
    ClaudeCode,
    Codex,
    Other,
}

impl SourceArg {
    pub fn resolve(&self) -> Source {
        match self.source {
            Some(SourceName::ClaudeCode) => Source::ClaudeCode,
            Some(SourceName::Codex) => Source::Codex,
            Some(SourceName::Other) => Source::Other,
            None => context::detect_source(),
        }
    }
}

fn total() -> clap::builder::RangedU64ValueParser {
    clap::value_parser!(u64).range(1..=limits::MAX_TOTAL)
}

fn percent(value: &str) -> Result<f64, String> {
    value
        .parse()
        .ok()
        .filter(|v| (0.0..=100.0).contains(v))
        .ok_or_else(|| "expected a number from 0 to 100".into())
}

fn visible(value: &str) -> Result<String, String> {
    if text::is_visible(&text::sanitize(value)) {
        Ok(value.into())
    } else {
        Err("the text is empty".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definition_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn rejects_bad_values() {
        for line in [
            "run",
            "run npx",
            "run --",
            "run --pattern ( -- npx",
            "start",
            "start --title=",
            "start --title x --total 0",
            "update a --percent 101",
            "update a --percent NaN",
            "update a --percent=-1",
            "update a --percent 1 --current 1",
            "update a --current=-1",
            "update a --current 1.5",
            "update a --total 9999999999999",
        ] {
            let words = std::iter::once("barwren").chain(line.split(' '));
            let error = Cli::try_parse_from(words).expect_err(line);
            assert_eq!(error.exit_code(), 2, "{line}");
        }
    }

    #[test]
    fn everything_after_the_dashes_belongs_to_the_job() {
        let line = [
            "barwren", "run", "--title", "T", "--", "npx", "--title", "--", "-h",
        ];
        let Command::Run(run) = Cli::try_parse_from(line).unwrap().command else {
            panic!()
        };
        assert_eq!(run.title.as_deref(), Some("T"));
        assert_eq!(run.command, ["npx", "--title", "--", "-h"]);
    }
}
