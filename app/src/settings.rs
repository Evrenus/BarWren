//! The settings file. A missing or damaged file means defaults.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::placement::Corner;

const MAX_FILE_BYTES: u64 = 64 * 1024;
/// A change is written after this long without another one.
const DEBOUNCE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub compact: bool,
    pub always_on_top: bool,
    /// Where the user has put the panel. `None`: the default place.
    pub position: Option<Corner>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            compact: false,
            always_on_top: true,
            position: None,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        Self::read(path).unwrap_or_default()
    }

    fn read(path: &Path) -> io::Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_FILE_BYTES)
            .read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Replaces the file in one step, so a crash leaves the old or the new one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        let temporary = path.with_extension("tmp");
        let mut file = File::create(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    }
}

/// Writes the settings in the background. Dropping it writes the last change at once.
#[derive(Debug)]
pub struct Saver {
    changes: Option<Sender<Settings>>,
    thread: Option<JoinHandle<()>>,
}

impl Saver {
    pub fn new(path: PathBuf) -> io::Result<Self> {
        let (changes, received) = channel();
        let thread = std::thread::Builder::new()
            .name("settings".into())
            .spawn(move || save_changes(&received, &path))?;
        Ok(Self {
            changes: Some(changes),
            thread: Some(thread),
        })
    }

    pub fn save(&self, settings: Settings) {
        if let Some(changes) = &self.changes {
            let _ = changes.send(settings);
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.changes = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn save_changes(changes: &Receiver<Settings>, path: &Path) {
    while let Ok(mut settings) = changes.recv() {
        let closed = loop {
            match changes.recv_timeout(DEBOUNCE) {
                Ok(newer) => settings = newer,
                Err(e) => break e == RecvTimeoutError::Disconnected,
            }
        };
        // The panel works without the file, so a full or read-only disk is not an error.
        let _ = settings.save(path);
        if closed {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let folder = format!("barwren-settings-{name}-{}", std::process::id());
            Self(std::env::temp_dir().join(folder))
        }

        fn file(&self) -> PathBuf {
            self.0.join("new").join("settings.json")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const CHANGED: Settings = Settings {
        compact: true,
        always_on_top: false,
        position: Some(Corner {
            x: -1_500,
            y: 900,
            right: false,
            bottom: true,
        }),
    };

    #[test]
    fn survives_a_round_trip_and_an_overwrite() {
        let folder = Folder::new("round");
        assert_eq!(Settings::load(&folder.file()), Settings::default());
        Settings::default().save(&folder.file()).unwrap();
        CHANGED.save(&folder.file()).unwrap();
        assert_eq!(Settings::load(&folder.file()), CHANGED);
        let names = fs::read_dir(folder.file().parent().unwrap()).unwrap();
        assert_eq!(names.count(), 1);
    }

    #[test]
    fn damaged_files_give_defaults() {
        let folder = Folder::new("damaged");
        fs::create_dir_all(folder.file().parent().unwrap()).unwrap();
        for content in [
            &b""[..],
            b"{",
            b"[]",
            b"\xff\xfe\x00",
            br#"{"compact":"yes"}"#,
            br#"{"compact":true,"position":{"x":1e99,"y":0,"right":true,"bottom":true}}"#,
            &vec![b' '; 1_000_000],
        ] {
            fs::write(folder.file(), content).unwrap();
            assert_eq!(Settings::load(&folder.file()), Settings::default());
        }
        fs::write(folder.file(), br#"{"compact":true,"future":1}"#).unwrap();
        let expected = Settings {
            compact: true,
            ..Settings::default()
        };
        assert_eq!(Settings::load(&folder.file()), expected);
    }

    #[test]
    fn saver_waits_for_quiet_and_writes_on_drop() {
        let folder = Folder::new("saver");
        let saver = Saver::new(folder.file()).unwrap();
        saver.save(Settings::default());
        std::thread::sleep(DEBOUNCE / 5);
        assert!(!folder.file().exists());
        saver.save(CHANGED);
        drop(saver);
        assert_eq!(Settings::load(&folder.file()), CHANGED);
    }
}
