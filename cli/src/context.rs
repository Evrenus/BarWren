//! What a card says about its origin.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use barwren_protocol::{Source, limits, text};

/// Recognizes the coding agent that started this process.
pub fn detect_source() -> Source {
    source_from(|name| std::env::var_os(name))
}

fn source_from(variable: impl Fn(&str) -> Option<OsString>) -> Source {
    let any = |names: [&str; 2]| {
        names
            .iter()
            .any(|name| variable(name).is_some_and(|value| !value.is_empty()))
    };
    if any(["CODEX_THREAD_ID", "CODEX_CI"]) {
        Source::Codex
    } else if any(["CLAUDE_CODE_CHILD_SESSION", "CLAUDECODE"]) {
        Source::ClaudeCode
    } else {
        Source::Other
    }
}

/// The name of the repository or folder of the current directory. Reads the file system.
pub fn detect_project() -> Option<String> {
    let current = std::env::current_dir().ok()?;
    project_of(&current, std::env::home_dir())
}

fn project_of(directory: &Path, home: Option<PathBuf>) -> Option<String> {
    let is_home = |path: &Path| {
        home.as_deref().is_some_and(|home| {
            let same = |a: &Path, b: &Path| {
                a.components()
                    .map(|c| c.as_os_str().to_ascii_lowercase())
                    .eq(b.components().map(|c| c.as_os_str().to_ascii_lowercase()))
            };
            same(path, home)
        })
    };
    // A repository in the home directory holds settings. It is not the project.
    let repository = directory
        .ancestors()
        .find(|path| !is_home(path) && path.join(".git").exists() && path.file_name().is_some());
    let root = repository.unwrap_or(directory);
    if is_home(root) {
        return None;
    }
    let name = text::shorten(
        &root.file_name()?.to_string_lossy(),
        limits::MAX_PROJECT_CHARS,
    );
    text::is_visible(&name).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_agents() {
        let with = |set: &'static [&'static str]| {
            source_from(move |name| set.contains(&name).then(|| "1".into()))
        };
        assert_eq!(with(&[]), Source::Other);
        assert_eq!(with(&["CLAUDECODE"]), Source::ClaudeCode);
        assert_eq!(with(&["CLAUDE_CODE_CHILD_SESSION"]), Source::ClaudeCode);
        assert_eq!(with(&["CODEX_CI", "CLAUDECODE"]), Source::Codex);
        assert_eq!(with(&["CODEX_THREAD_ID"]), Source::Codex);
        assert_eq!(source_from(|_| Some("".into())), Source::Other);
    }

    #[test]
    fn names_the_project() {
        let base = std::env::temp_dir().join(format!("barwren-project-{}", std::process::id()));
        let home = base.join("Me");
        let repository = home.join("shop");
        let worktree = home.join("tree");
        for path in [
            home.join(".git"),
            home.join("notes"),
            repository.join(".git"),
            repository.join("src/deep"),
            worktree.clone(),
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(worktree.join(".git"), "gitdir: x").unwrap();
        let project = |path: &Path| project_of(path, Some(base.join("mE")));

        assert_eq!(
            project(&repository.join("src/deep")).as_deref(),
            Some("shop")
        );
        assert_eq!(project(&worktree).as_deref(), Some("tree"));
        assert_eq!(project(&home.join("notes")).as_deref(), Some("notes"));
        assert_eq!(project(&home), None);
        assert_eq!(project(Path::new("C:\\")), None);
        std::fs::remove_dir_all(base).unwrap();
    }
}
