//! Registers BarWren with coding agents and on the user PATH.

mod files;
mod json;
mod toml;
mod user_path;

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Name of the MCP server in the configuration of each agent.
const SERVER_NAME: &str = "barwren";
/// Codex first shows only the name of a skill, so the name says what it does.
const SKILL_NAME: &str = "barwren-long-task-progress";
const SKILL_FILE: &str = "SKILL.md";
const CLAUDE_SKILL: &str = include_str!("skills/claude.md");
const CODEX_SKILL: &str = include_str!("skills/codex.md");

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Target {
    Claude,
    Codex,
    /// Used by the installer.
    #[value(hide = true)]
    Path,
}

pub fn run(target: Target, remove: bool) -> ExitCode {
    let result = match target {
        Target::Path => change_user_path(remove),
        Target::Claude | Target::Codex => change_agent(target, remove),
    };
    let (text, code) = match result {
        Ok(text) => (text, ExitCode::SUCCESS),
        Err(text) => (text, ExitCode::FAILURE),
    };
    // Whoever reads this may be gone.
    let _ = writeln!(io::stdout(), "{text}");
    code
}

fn change_user_path(remove: bool) -> Result<String, String> {
    let exe = own_exe()?;
    let dir = parent(&exe)?;
    let changed = user_path::change(dir, remove)?;
    Ok(match (changed, remove) {
        (true, false) => format!("Added to the user PATH: {dir}\nOpen a new terminal to use it."),
        (true, true) => format!("Removed from the user PATH: {dir}"),
        (false, false) => format!("Already on the user PATH: {dir}"),
        (false, true) => format!("Not on the user PATH: {dir}"),
    })
}

/// Everything about an agent that `setup` needs.
struct Agent {
    name: &'static str,
    /// Exists when the agent is installed.
    home: PathBuf,
    config: PathBuf,
    skills: PathBuf,
    skill: &'static str,
    add: fn(Option<&str>, &str) -> Result<Option<String>, String>,
    remove: fn(&str) -> Result<Option<String>, String>,
}

impl Agent {
    fn claude(env: impl Fn(&str) -> Option<OsString>, user: &Path) -> Self {
        let own_dir = env_dir(env, "CLAUDE_CONFIG_DIR");
        let home = own_dir.clone().unwrap_or_else(|| user.join(".claude"));
        Self {
            name: "Claude Code",
            config: own_dir
                .unwrap_or_else(|| user.to_owned())
                .join(".claude.json"),
            skills: home.join("skills"),
            home,
            skill: CLAUDE_SKILL,
            add: json::add,
            remove: json::remove,
        }
    }

    fn codex(env: impl Fn(&str) -> Option<OsString>, user: &Path) -> Self {
        let home = env_dir(env, "CODEX_HOME").unwrap_or_else(|| user.join(".codex"));
        Self {
            name: "Codex",
            config: home.join("config.toml"),
            skills: user.join(".agents").join("skills"),
            home,
            skill: CODEX_SKILL,
            add: toml::add,
            remove: toml::remove,
        }
    }
}

fn env_dir(env: impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    env(name).filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

fn change_agent(target: Target, remove: bool) -> Result<String, String> {
    let user = std::env::home_dir()
        .filter(|dir| dir.is_absolute())
        .ok_or("The user directory is unknown.")?;
    let env = |name: &str| std::env::var_os(name);
    let agent = match target {
        Target::Claude => Agent::claude(env, &user),
        _ => Agent::codex(env, &user),
    };
    let exe = own_exe()?;
    let mut text = apply(&agent, &exe, remove)?;
    if !remove && !is_on_path(&exe) {
        text.push_str(
            "\nWarning: `barwren` is not on the PATH, so the agent cannot find it. \
             Add its folder to the PATH, or install BarWren again.",
        );
    }
    Ok(text)
}

/// One finished step for the summary, or `None` when there was nothing to do.
type Step = Result<Option<String>, String>;

fn apply(agent: &Agent, exe: &str, remove: bool) -> Result<String, String> {
    if !agent.home.is_dir() && !agent.config.exists() {
        let text = format!(
            "{} does not appear to be installed: {} does not exist. Nothing was changed.",
            agent.name,
            agent.home.display()
        );
        return if remove { Ok(text) } else { Err(text) };
    }

    let config = change_config(agent, exe, remove);
    let skill = if remove {
        remove_skill(agent)
    } else if config.is_ok() {
        install_skill(agent)
    } else {
        Err("skipped".into())
    };

    let failed = config.is_err() || skill.is_err();
    let nothing = matches!((&config, &skill), (Ok(None), Ok(None)));
    if nothing {
        return Ok(if remove {
            format!(
                "BarWren is not set up for {}. Nothing to remove.",
                agent.name
            )
        } else {
            format!("{} is already set up. Nothing was changed.", agent.name)
        });
    }
    let mut lines = Vec::new();
    for (what, step) in [("MCP server", config), ("Skill", skill)] {
        lines.push(match step {
            Ok(Some(done)) => format!("{what}: {done}"),
            Ok(None) if remove => format!("{what}: was not there"),
            Ok(None) => format!("{what}: already set up"),
            Err(reason) => format!("{what}: NOT changed: {reason}"),
        });
    }
    let list = lines.join("\n");
    if failed {
        let action = if remove { "Removal" } else { "Setup" };
        return Err(format!(
            "{action} for {} is not complete.\n{list}",
            agent.name
        ));
    }
    let title = if remove {
        format!("BarWren was removed from {}.", agent.name)
    } else {
        format!("BarWren is set up for {}.", agent.name)
    };
    Ok(format!(
        "{title}\n{list}\nNext step: restart your {} sessions.",
        agent.name
    ))
}

fn change_config(agent: &Agent, exe: &str, remove: bool) -> Step {
    const BOM: &str = "\u{FEFF}";
    let path = agent.config.display();
    let change = files::update(&agent.config, |old| {
        let old = old
            .map(std::str::from_utf8)
            .transpose()
            .map_err(|_| "the file is not UTF-8 text")?;
        let (bom, text) = match old.and_then(|text| text.strip_prefix(BOM)) {
            Some(text) => (BOM, Some(text)),
            None => ("", old),
        };
        let new = match (remove, text) {
            (false, text) => (agent.add)(text, exe)?,
            (true, Some(text)) => (agent.remove)(text)?,
            (true, None) => None,
        };
        Ok(new.map(|new| format!("{bom}{new}").into_bytes()))
    })
    .map_err(|e| format!("{path}: {e}"))?;
    let verb = if remove { "removed from" } else { "written to" };
    Ok(change.map(|change| match change.backup {
        Some(backup) => format!("{verb} {path}\n  Backup: {}", backup.display()),
        None => format!("{verb} {path}"),
    }))
}

fn install_skill(agent: &Agent) -> Step {
    let file = skill_file(agent)?;
    let path = file.display();
    fs::create_dir_all(agent.skills.join(SKILL_NAME))
        .map_err(|e| format!("{path}: cannot create the folder: {e}"))?;
    let new = agent.skill.as_bytes();
    let change = files::update(&file, |old| Ok((old != Some(new)).then(|| new.to_vec())))
        .map_err(|e| format!("{path}: {e}"))?;
    Ok(change.map(|change| match change.backup {
        Some(backup) => format!(
            "written to {path}\n  Backup of the previous file: {}",
            backup.display()
        ),
        None => format!("written to {path}"),
    }))
}

fn remove_skill(agent: &Agent) -> Step {
    let file = skill_file(agent)?;
    let path = file.display();
    let failed = |e: io::Error| format!("{path}: cannot delete the file: {e}");
    let done = match fs::read(&file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(failed(e)),
        Ok(content) if content == agent.skill.as_bytes() => {
            fs::remove_file(&file).map_err(failed)?;
            format!("deleted {path}")
        }
        Ok(_) => {
            let backup = files::back_up(&file).map_err(|e| format!("{path}: {e}"))?;
            fs::remove_file(&file).map_err(failed)?;
            format!(
                "deleted {path}\n  It was not our current version. Backup: {}",
                backup.display()
            )
        }
    };
    // Fails when the user has other files there. That is intended.
    let _ = fs::remove_dir(agent.skills.join(SKILL_NAME));
    Ok(Some(done))
}

fn skill_file(agent: &Agent) -> Result<PathBuf, String> {
    let file = agent.skills.join(SKILL_NAME).join(SKILL_FILE);
    if file.is_symlink() {
        return Err(format!("{}: it is a symbolic link", file.display()));
    }
    Ok(file)
}

fn own_exe() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot find barwren.exe: {e}"))?;
    let exe = exe
        .to_str()
        .ok_or("The path of barwren.exe is not valid Unicode.")?;
    Ok(plain_path(exe))
}

/// Without the `\\?\` prefix, which many programs do not understand.
fn plain_path(path: &str) -> String {
    match path.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => rest.to_owned(),
        },
        None => path.to_owned(),
    }
}

fn parent(exe: &str) -> Result<&str, String> {
    Path::new(exe)
        .parent()
        .and_then(Path::to_str)
        .ok_or_else(|| "The folder of barwren.exe is unknown.".into())
}

fn is_on_path(exe: &str) -> bool {
    let found = std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| dir.join("barwren.exe").is_file())
    });
    found || parent(exe).is_ok_and(user_path::is_listed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_files_of_each_agent() {
        let user = Path::new(r"C:\Users\me");
        let none = |_: &str| None;
        let claude = Agent::claude(none, user);
        assert_eq!(claude.config, user.join(".claude.json"));
        assert_eq!(claude.skills, user.join(r".claude\skills"));
        let moved = |_: &str| Some(OsString::from(r"D:\cfg"));
        let claude = Agent::claude(moved, user);
        assert_eq!(claude.config, Path::new(r"D:\cfg\.claude.json"));
        assert_eq!(claude.skills, Path::new(r"D:\cfg\skills"));

        let codex = Agent::codex(none, user);
        assert_eq!(codex.config, user.join(r".codex\config.toml"));
        let codex = Agent::codex(moved, user);
        assert_eq!(codex.config, Path::new(r"D:\cfg\config.toml"));
        assert_eq!(codex.skills, user.join(r".agents\skills"));
        // An empty variable counts as not set.
        let codex = Agent::codex(|_: &str| Some(OsString::new()), user);
        assert_eq!(codex.home, user.join(".codex"));
    }

    #[test]
    fn strips_the_verbatim_prefix() {
        assert_eq!(plain_path(r"\\?\C:\a\r.exe"), r"C:\a\r.exe");
        assert_eq!(plain_path(r"\\?\UNC\s\d\r.exe"), r"\\s\d\r.exe");
        assert_eq!(plain_path(r"C:\r.exe"), r"C:\r.exe");
    }

    #[test]
    fn skills_have_a_valid_header() {
        for skill in [CLAUDE_SKILL, CODEX_SKILL] {
            let header = skill
                .strip_prefix("---\n")
                .and_then(|rest| rest.split_once("\n---\n"))
                .unwrap()
                .0;
            let (name, description) = header.split_once('\n').unwrap();
            assert_eq!(name, format!("name: {SKILL_NAME}"));
            let description = description.strip_prefix("description: ").unwrap();
            assert!(description.len() < 1024 && !description.contains(['\n', ':', '#']));
        }
    }
}
