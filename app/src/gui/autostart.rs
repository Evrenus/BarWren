//! Start with Windows. The registry is the only place that knows the state.

use windows::core::Result;

use super::registry;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Here the Task Manager and the Settings app switch entries off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NAME: &str = "BarWren";

/// The path is quoted, so a space in it cannot start another program.
fn command() -> Result<String> {
    Ok(format!("\"{}\"", std::env::current_exe()?.display()))
}

/// True when Windows will start this executable.
pub fn is_enabled() -> bool {
    let ours = command().is_ok_and(|command| {
        registry::read_string(RUN, NAME).is_some_and(|entry| entry.eq_ignore_ascii_case(&command))
    });
    // An odd first byte means switched off.
    ours && registry::read_first_byte(APPROVED, NAME).is_none_or(|state| state % 2 == 0)
}

pub fn set_enabled(enabled: bool) -> Result<()> {
    if enabled {
        registry::write_string(RUN, NAME, &command()?)?;
    } else {
        registry::delete_value(RUN, NAME)?;
    }
    registry::delete_value(APPROVED, NAME)
}
