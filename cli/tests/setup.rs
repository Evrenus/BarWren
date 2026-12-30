//! Runs the real binary against a private user directory.

use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

const EXE: &str = env!("CARGO_BIN_EXE_barwren");
const SKILL: &str = r"skills\barwren-long-task-progress\SKILL.md";

/// Cargo mixes both kinds of slashes when the target directory has forward ones.
fn exe() -> String {
    EXE.replace('/', "\\")
}

struct User {
    dir: TempDir,
    path: String,
    envs: Vec<(&'static str, PathBuf)>,
}

impl User {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            path: String::new(),
            envs: Vec::new(),
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, content: &str) {
        let file = self.file(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.file(name)).unwrap()
    }

    /// Runs `barwren setup` and returns success and output.
    fn setup(&self, args: &[&str]) -> (bool, String) {
        // The installer target would change the real registry.
        assert!(!args.contains(&"path"));
        let output = Command::new(EXE)
            .arg("setup")
            .args(args)
            .env("USERPROFILE", self.dir.path())
            .env("PATH", &self.path)
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .envs(self.envs.iter().map(|(k, v)| (k, v)))
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        (output.status.success(), text)
    }

    fn snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, all: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    all.push((path.clone(), Vec::new()));
                    walk(&path, all);
                } else {
                    all.push((path.clone(), fs::read(path).unwrap()));
                }
            }
        }
        let mut all = Vec::new();
        walk(self.dir.path(), &mut all);
        all.sort();
        all
    }
}

#[test]
fn sets_up_claude_and_removes_it_again() {
    let user = User::new();
    let original =
        "{\r\n  \"numStartups\": 1.0,\r\n  \"mcpServers\": {\r\n    \"x\": {}\r\n  }\r\n}";
    user.write(".claude.json", original);
    user.write(r".claude\settings.json", "{}");

    let (ok, text) = user.setup(&["claude"]);
    assert!(ok, "{text}");
    assert!(text.contains(".claude.json") && text.contains("Backup") && text.contains("restart"));
    assert!(text.contains("not on the PATH"), "{text}");
    let config: serde_json::Value = serde_json::from_str(&user.read(".claude.json")).unwrap();
    let entry = &config["mcpServers"]["barwren"];
    assert_eq!(entry["command"], exe());
    assert_eq!(entry["args"], serde_json::json!(["mcp"]));
    assert!(
        user.read(&format!(r".claude\{SKILL}"))
            .starts_with("---\nname: ")
    );

    let before = user.snapshot();
    let (ok, text) = user.setup(&["claude"]);
    assert!(ok && text.contains("already set up"), "{text}");
    assert_eq!(user.snapshot(), before);

    let (ok, text) = user.setup(&["claude", "--remove"]);
    assert!(ok, "{text}");
    assert_eq!(user.read(".claude.json"), original);
    assert!(
        !user
            .file(r".claude\skills\barwren-long-task-progress")
            .exists()
    );
    let before = user.snapshot();
    let (ok, text) = user.setup(&["claude", "--remove"]);
    assert!(ok && text.contains("Nothing to remove"), "{text}");
    assert_eq!(user.snapshot(), before);
}

#[test]
fn sets_up_codex_with_a_bom() {
    let user = User::new();
    let original = "\u{FEFF}model = 'x' # keep\r\n";
    user.write(r".codex\config.toml", original);
    let (ok, text) = user.setup(&["codex"]);
    assert!(ok, "{text}");
    let config = user.read(r".codex\config.toml");
    assert!(config.starts_with(original), "{config}");
    assert!(config.contains(&format!(
        "\r\n[mcp_servers.barwren]\r\ncommand = '{}'\r\n",
        exe()
    )));
    assert!(
        user.read(&format!(r".agents\{SKILL}"))
            .contains("start_task")
    );
    assert!(user.setup(&["codex", "--remove"]).0);
    assert_eq!(user.read(r".codex\config.toml"), original);
}

#[test]
fn creates_missing_files_and_honours_moved_directories() {
    let mut user = User::new();
    for (name, dir) in [("CLAUDE_CONFIG_DIR", "c"), ("CODEX_HOME", "o")] {
        let dir = user.file(dir);
        fs::create_dir(&dir).unwrap();
        user.envs.push((name, dir));
    }
    user.path = Path::new(EXE).parent().unwrap().to_str().unwrap().into();
    let (ok, text) = user.setup(&["claude"]);
    assert!(ok && !text.contains("Warning"), "{text}");
    assert!(user.setup(&["codex"]).0);
    assert!(user.file(r"c\.claude.json").is_file());
    assert!(user.file(&format!(r"c\{SKILL}")).is_file());
    assert!(user.file(r"o\config.toml").is_file());
    assert!(user.file(&format!(r".agents\{SKILL}")).is_file());
    assert!(!user.file(".claude.json").exists());
}

#[test]
fn stops_when_the_agent_is_not_installed() {
    let user = User::new();
    for agent in ["claude", "codex"] {
        let (ok, text) = user.setup(&[agent]);
        assert!(
            !ok && text.contains("does not appear to be installed"),
            "{text}"
        );
        assert!(user.setup(&[agent, "--remove"]).0);
    }
    assert!(user.snapshot().is_empty());
}

#[test]
fn changes_nothing_when_the_config_is_broken() {
    let user = User::new();
    user.write(".claude.json", "{ broken");
    user.write(r".codex\config.toml", "mcp_servers = 3\n");
    let before = user.snapshot();
    for agent in ["claude", "codex"] {
        let (ok, text) = user.setup(&[agent]);
        assert!(!ok && text.contains("NOT changed"), "{text}");
        assert!(text.contains("skipped"), "{text}");
    }
    assert_eq!(user.snapshot(), before);
}

#[test]
fn reports_a_half_finished_setup() {
    let user = User::new();
    // A file where the skills folder should be.
    user.write(r".claude\skills", "");
    let (ok, text) = user.setup(&["claude"]);
    assert!(!ok && text.contains("not complete"), "{text}");
    assert!(text.contains("MCP server: written to"), "{text}");
    assert!(text.contains("Skill: NOT changed"), "{text}");
}

#[test]
fn backs_up_a_changed_skill() {
    let user = User::new();
    let skill = format!(r".claude\{SKILL}");
    let backups = || {
        fs::read_dir(user.file(&skill).parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("SKILL.md.barwren-backup-"))
            .count()
    };
    user.write(&skill, "mine");
    assert!(user.setup(&["claude"]).0);
    assert_eq!(backups(), 1);
    user.write(&skill, "mine again");
    let (ok, text) = user.setup(&["claude", "--remove"]);
    assert!(ok, "{text}");
    assert!(!user.file(&skill).exists());
    assert_eq!(backups(), 2);
}

#[test]
fn leaves_a_blocked_config_alone() {
    let user = User::new();
    user.write(".claude.json", "{}");
    let before = user.snapshot();
    // Allows others to read, but not to replace the file.
    const FILE_SHARE_READ: u32 = 1;
    let open = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(user.file(".claude.json"))
        .unwrap();
    let (ok, text) = user.setup(&["claude"]);
    assert!(!ok && text.contains("NOT changed"), "{text}");
    assert_eq!(user.snapshot(), before);
    drop(open);
    assert!(user.setup(&["claude"]).0);
}
