//! Finds the program to run.
//!
//! `std` alone would not find `npx.cmd` for `npx`, and a shell would also look in the current
//! directory, where a cloned repository could plant a program.

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf, Prefix};

const EXTENSIONS: [&str; 4] = ["com", "exe", "bat", "cmd"];

/// `search_path` is the value of `PATH`.
pub fn resolve(program: &OsStr, search_path: Option<&OsStr>) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }
    if is_explicit(program) {
        let path = std::path::absolute(program).ok()?;
        return with_extension(&path).or_else(|| path.is_file().then_some(path));
    }
    std::env::split_paths(search_path?)
        // Relative entries would search the current directory.
        .filter(|directory| directory.is_absolute())
        .find_map(|directory| with_extension(&directory.join(program)))
}

fn is_explicit(program: &OsStr) -> bool {
    let has_separator = program
        .as_encoded_bytes()
        .iter()
        .any(|b| matches!(b, b'/' | b'\\'));
    let has_drive = matches!(
        Path::new(program).components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
    );
    has_separator || has_drive || program == "." || program == ".."
}

fn with_extension(path: &Path) -> Option<PathBuf> {
    let executable = path
        .extension()
        .is_some_and(|e| EXTENSIONS.iter().any(|known| e.eq_ignore_ascii_case(known)));
    if executable && path.is_file() {
        return Some(path.to_owned());
    }
    EXTENSIONS.iter().find_map(|extension| {
        let mut name = OsString::from(path);
        name.push(".");
        name.push(extension);
        let candidate = PathBuf::from(name);
        candidate.is_file().then_some(candidate)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_windows_rules() {
        let base = std::env::temp_dir().join(format!("barwren-resolve-{}", std::process::id()));
        let (first, second) = (base.join("first"), base.join("second"));
        for directory in [&first, &second] {
            std::fs::create_dir_all(directory).unwrap();
        }
        for file in [
            first.join("npx"),
            first.join("npx.cmd"),
            first.join("script.sh"),
            second.join("npx.exe"),
            second.join("python3.11.exe"),
            second.join("odd.bin"),
        ] {
            std::fs::write(file, "").unwrap();
        }
        let path = std::env::join_paths([Path::new("."), &first, &second]).unwrap();
        let find = |program: &str| resolve(program.as_ref(), Some(&path));

        assert_eq!(find("npx"), Some(first.join("npx.cmd")));
        assert_eq!(find("NPX.EXE"), Some(second.join("NPX.EXE")));
        assert_eq!(find("python3.11"), Some(second.join("python3.11.exe")));
        assert_eq!(find("script.sh"), None);
        assert_eq!(find("script"), None);
        assert_eq!(find("odd.bin"), None);
        assert_eq!(find(""), None);
        assert_eq!(resolve("npx".as_ref(), None), None);
        // Tests run in the package directory.
        assert_eq!(find("Cargo.toml"), None);

        let explicit = |path: PathBuf| resolve(path.as_os_str(), None);
        assert_eq!(explicit(first.join("npx")), Some(first.join("npx.cmd")));
        assert_eq!(
            explicit(second.join("odd.bin")),
            Some(second.join("odd.bin"))
        );
        assert_eq!(explicit(first.join("missing")), None);
        assert_eq!(explicit(first.clone()), None);
        std::fs::remove_dir_all(base).unwrap();
    }
}
