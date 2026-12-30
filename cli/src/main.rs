use std::process::ExitCode;
use std::time::Duration;

use barwren_cli::args::{Cli, Command, RunArgs};
use barwren_cli::{demo, manual, mcp, run, setup};
use barwren_protocol::Outcome;
use clap::Parser;

fn main() -> ExitCode {
    match Cli::parse().command {
        // `ExitCode` holds only 8 bits. A Windows exit code has 32.
        Command::Run(args) => std::process::exit(run_job(args)),
        Command::Start(args) => block_on(manual::start(args)),
        Command::Update(args) => block_on(manual::update(args)),
        Command::Done { id } => block_on(manual::finish(id, Outcome::Success, None)),
        Command::Fail { id, message } => block_on(manual::finish(id, Outcome::Failure, message)),
        Command::List => block_on(manual::list()),
        Command::Mcp => block_on(mcp::serve()),
        Command::Setup { target, remove } => setup::run(target, remove),
        Command::Demo { hold } => block_on(demo::run(hold.map(Duration::from_secs))),
    }
}

fn run_job(args: RunArgs) -> i32 {
    let source = args.source.resolve();
    let mut command = args.command.into_iter();
    // clap requires at least one value.
    let program = command.next().unwrap_or_default();
    run::run(run::Options {
        title: args.title,
        pattern: args.pattern,
        source,
        program,
        arguments: command.collect(),
    })
}

fn block_on(command: impl Future<Output = ExitCode>) -> ExitCode {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    match runtime {
        Ok(runtime) => {
            let code = runtime.block_on(command);
            // A pending read of stdin must not keep the process alive.
            runtime.shutdown_background();
            code
        }
        Err(error) => {
            eprintln!("barwren: {error}");
            ExitCode::FAILURE
        }
    }
}
