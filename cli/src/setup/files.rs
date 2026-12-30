//! Careful changes to files that belong to other programs.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    ERROR_UNABLE_TO_MOVE_REPLACEMENT, ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
    ERROR_UNABLE_TO_REMOVE_REPLACED, SYSTEMTIME,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetFileSecurityW, GetSecurityDescriptorControl,
    SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERITED, SetFileSecurityW,
    SetSecurityDescriptorControl,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM, FILE_SHARE_DELETE,
    FILE_SHARE_NONE, FILE_SHARE_READ, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    REPLACEFILE_IGNORE_ACL_ERRORS, REPLACEFILE_IGNORE_MERGE_ERRORS, ReplaceFileW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemTime;

/// How often an edit starts again because the file changed in the meantime.
const ATTEMPTS: u32 = 5;
const KEPT_BACKUPS: usize = 5;
const BACKUP_MARK: &str = ".barwren-backup-";

#[derive(Debug)]
pub struct Change {
    pub backup: Option<PathBuf>,
}

/// Replaces the content of `path` with the result of `edit`. A symbolic link stays a link and its
/// target is changed. `edit` gets `None` for a missing file and returns `None` for no change; it
/// runs again when another program changes the file in the meantime.
pub fn update(
    path: &Path,
    mut edit: impl FnMut(Option<&[u8]>) -> Result<Option<Vec<u8>>, String>,
) -> Result<Option<Change>, String> {
    for _ in 0..ATTEMPTS {
        let existing = resolve(path)?;
        let old = match &existing {
            Some(file) => Some(patiently(|| fs::read(file)).map_err(cannot("read the file"))?),
            None => None,
        };
        let Some(new) = edit(old.as_deref())? else {
            return Ok(None);
        };
        if let Some(change) = replace(path, existing.as_deref(), old.as_deref(), &new)? {
            return Ok(Some(change));
        }
    }
    Err("another program changes the file all the time; close it and try again".into())
}

/// Saves a copy of `path` next to it.
pub fn back_up(path: &Path) -> Result<PathBuf, String> {
    let content = fs::read(path).map_err(cannot("read the file"))?;
    let backup = write_backup(path, path, &content).map_err(cannot("write a backup"))?;
    prune_backups(path);
    Ok(backup)
}

/// The real file behind `path`, or `None` when nothing exists there.
fn resolve(path: &Path) -> Result<Option<PathBuf>, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(cannot("read the file")(e)),
        Ok(_) => {}
    }
    let file = path
        .canonicalize()
        .map_err(cannot("follow the link to the file"))?;
    let metadata = file.metadata().map_err(cannot("read the file"))?;
    if !metadata.is_file() {
        return Err("it is not a regular file".into());
    }
    if metadata.permissions().readonly() {
        return Err("the file is read-only".into());
    }
    Ok(Some(file))
}

/// Returns `None` when the file is no longer the one in `old`. Then the file has the content that
/// the other program wrote.
fn replace(
    path: &Path,
    existing: Option<&Path>,
    old: Option<&[u8]>,
    new: &[u8],
) -> Result<Option<Change>, String> {
    let (Some(target), Some(old)) = (existing, old) else {
        return create(path, new);
    };
    let temp = Discard::new(unique(target));
    write_new(&temp.path, Some(target), new).map_err(cannot("write a temporary file"))?;
    let backup = Discard::new(write_backup(path, target, old).map_err(cannot("write a backup"))?);

    match read_settled(target) {
        Ok(current) if current == old => {}
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(cannot("read the file")(e)),
    }
    let aside = unique(target);
    match swap(&temp.path, target, &aside)? {
        Swapped::Yes => {}
        Swapped::Missing => return Ok(None),
        Swapped::Overtaken => {
            rescue(path, &aside, old)?;
            return Ok(None);
        }
    }
    temp.keep();
    // Only now it is certain which content was replaced.
    if !read_settled(&aside).is_ok_and(|replaced| replaced == old) {
        put_back(path, target, aside, new.to_vec())?;
        return Ok(None);
    }
    delete(&aside);
    let backup = backup.keep();
    prune_backups(path);
    Ok(Some(Change {
        backup: Some(backup),
    }))
}

/// Returns `None` when the file exists in the meantime.
fn create(path: &Path, new: &[u8]) -> Result<Option<Change>, String> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err("it is not a file path".into());
    };
    // The real path, because the Windows functions limit the length of others.
    let dir = dir.canonicalize().map_err(cannot("find the folder"))?;
    let target = dir.join(name);
    let temp = Discard::new(unique(&target));
    write_new(&temp.path, None, new).map_err(cannot("write a temporary file"))?;
    let moved = patiently(|| {
        reached(Moment::Create, &target, &temp.path)?;
        move_new(&temp.path, &target)
    });
    match moved {
        Ok(()) => {
            temp.keep();
            Ok(Some(Change { backup: None }))
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(e) => Err(cannot("create the file")(e)),
    }
}

/// Undoes a replacement that hit the newer content in `newer`. `placed` is the content that should
/// be in `target` now. Content of another program is never lost: it ends in `target` or a backup.
fn put_back(
    path: &Path,
    target: &Path,
    mut newer: PathBuf,
    mut placed: Vec<u8>,
) -> Result<(), String> {
    for _ in 0..ATTEMPTS {
        let content = read_settled(&newer).map_err(|e| stranded(&newer, e))?;
        let aside = unique(target);
        match swap(&newer, target, &aside).map_err(|e| stranded(&newer, e))? {
            Swapped::Yes => {
                let replaced = read_settled(&aside).map_err(|e| stranded(&aside, e))?;
                if replaced == placed {
                    delete(&aside);
                    return Ok(());
                }
                // Written after `newer`, so it wins.
                write_backup(path, target, &content).map_err(|e| stranded(&aside, e))?;
                (newer, placed) = (aside, content);
            }
            Swapped::Missing => match patiently(|| move_new(&newer, target)) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                result => return result.map_err(|e| stranded(&newer, e)),
            },
            Swapped::Overtaken => {
                rescue(path, &newer, &placed)?;
                return rescue(path, &aside, &placed);
            }
        }
    }
    Err(stranded(&newer, "it changes all the time"))
}

/// Turns a file that lost its place into a backup, unless its content is `known`.
fn rescue(path: &Path, file: &Path, known: &[u8]) -> Result<(), String> {
    let content = read_settled(file).map_err(|e| stranded(file, e))?;
    if content != known {
        write_backup(path, file, &content).map_err(|e| stranded(file, e))?;
        prune_backups(path);
    }
    delete(file);
    Ok(())
}

fn stranded(file: &Path, reason: impl std::fmt::Display) -> String {
    format!(
        "another program changed the file at the same time; its version is in {}: {reason}",
        file.display()
    )
}

enum Swapped {
    Yes,
    /// There is no `target`. Nothing was moved.
    Missing,
    /// `aside` has the replaced file, but another program made a new `target` before `new` got there.
    Overtaken,
}

/// Moves `new` to `target` and the file that was there to `aside`. After an error `target` is
/// still there.
fn swap(new: &Path, target: &Path, aside: &Path) -> Result<Swapped, String> {
    let result = patiently(|| {
        let result =
            reached(Moment::Swap, target, aside).and_then(|()| replace_file(target, new, aside));
        // The replacement can stop between its two renames.
        if result.is_err() && !matches!(aside.try_exists(), Ok(false)) {
            match restore(aside, target) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Ok(Swapped::Overtaken);
                }
                Err(e) => {
                    let place = aside.display();
                    return Err(io::Error::other(format!("{e}; the file is now {place}")));
                }
                Ok(()) => {}
            }
        }
        result.map(|()| Swapped::Yes)
    });
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Swapped::Missing),
        Ok(Swapped::Yes) => {
            // `ReplaceFileW` adds the rights that the directory passes on. `aside` still has the
            // original list.
            patiently(|| copy_access(aside, target)).map_err(|e| {
                let place = aside.display();
                format!("cannot keep the access rights: {e}; the former file is now {place}")
            })?;
            Ok(Swapped::Yes)
        }
        result => result.map_err(cannot("replace the file")),
    }
}

fn restore(aside: &Path, target: &Path) -> io::Result<()> {
    match patiently(|| move_new(aside, target)) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
            write_new(target, Some(aside), &read_settled(aside)?)
        }
        result => result,
    }
}

fn replace_file(target: &Path, new: &Path, aside: &Path) -> io::Result<()> {
    let (target, new, aside) = (wide(target), wide(new), wide(aside));
    // `new` already has the access rights and attributes of `target`.
    let flags = REPLACEFILE_IGNORE_MERGE_ERRORS | REPLACEFILE_IGNORE_ACL_ERRORS;
    // SAFETY: the paths are null-terminated and the reserved pointers are null.
    let done = unsafe {
        ReplaceFileW(
            target.as_ptr(),
            new.as_ptr(),
            aside.as_ptr(),
            flags,
            ptr::null(),
            ptr::null(),
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Never overwrites, unlike `fs::rename`.
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both paths are null-terminated.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Reads a file that no program is writing at the moment.
fn read_settled(file: &Path) -> io::Result<Vec<u8>> {
    patiently(|| {
        let mut content = Vec::new();
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(file)?
            .read_to_end(&mut content)?;
        Ok(content)
    })
}

fn delete(file: &Path) {
    let _ = patiently(|| fs::remove_file(file));
}

/// A new name for a temporary file next to `target`.
fn unique(target: &Path) -> PathBuf {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let mut name = target.as_os_str().to_owned();
    name.push(format!(
        ".barwren-tmp-{}-{}-{count}",
        std::process::id(),
        stamp()
    ));
    name.into()
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Where a test can act as another program.
#[derive(Clone, Copy, PartialEq)]
enum Moment {
    /// A temporary file or backup exists, but is still empty.
    Opened,
    /// Just before a new file gets its name.
    Create,
    /// Just before a file is replaced.
    Swap,
}

#[cfg(not(test))]
fn reached(_: Moment, _: &Path, _: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
use tests::reached;

/// Deletes a file unless it is kept.
struct Discard {
    path: PathBuf,
    armed: bool,
}

impl Discard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn keep(mut self) -> PathBuf {
        self.armed = false;
        std::mem::take(&mut self.path)
    }
}

impl Drop for Discard {
    fn drop(&mut self) {
        if self.armed {
            delete(&self.path);
        }
    }
}

fn cannot(action: &'static str) -> impl Fn(io::Error) -> String {
    move |e| format!("cannot {action}: {e}")
}

/// Virus scanners and other readers block a file for a short time.
fn patiently<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut tries = 0;
    loop {
        match action() {
            Err(e)
                if tries < 10
                    && matches!(
                        e.raw_os_error().map(|code| code as u32),
                        Some(
                            ERROR_SHARING_VIOLATION
                                | ERROR_LOCK_VIOLATION
                                | ERROR_ACCESS_DENIED
                                | ERROR_UNABLE_TO_REMOVE_REPLACED
                                | ERROR_UNABLE_TO_MOVE_REPLACEMENT
                                | ERROR_UNABLE_TO_MOVE_REPLACEMENT_2
                        )
                    ) =>
            {
                tries += 1;
                sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// Writes a file that must not exist yet, readable for the same people as `like`.
fn write_new(path: &Path, like: Option<&Path>, content: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    // Nobody else can open it before it has its access rights and content.
    options
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_NONE);
    if let Some(like) = like {
        let kept = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_ENCRYPTED;
        options.attributes(like.metadata()?.file_attributes() & kept);
    }
    let mut file = options.open(path)?;
    let written = (|| {
        reached(Moment::Opened, path, path)?;
        // Before the content, because it can contain credentials.
        if let Some(like) = like {
            copy_access(like, path)?;
        }
        file.write_all(content)?;
        file.sync_all()
    })();
    drop(file);
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written
}

/// The access list of a file as a self-relative descriptor. `u64` gives it its alignment.
fn read_access(path: &Path) -> io::Result<Vec<u64>> {
    let path = wide(path);
    let mut descriptor = vec![0u64; 128];
    loop {
        let size = size_of_val(descriptor.as_slice()) as u32;
        let mut needed = 0;
        // SAFETY: the path is null-terminated and `size` is the size of the buffer.
        let done = unsafe {
            GetFileSecurityW(
                path.as_ptr(),
                DACL_SECURITY_INFORMATION,
                descriptor.as_mut_ptr().cast(),
                size,
                &mut needed,
            )
        };
        if done != 0 {
            return Ok(descriptor);
        }
        let error = io::Error::last_os_error();
        if needed <= size {
            return Err(error);
        }
        descriptor.resize((needed as usize).div_ceil(size_of::<u64>()), 0);
    }
}

/// Copies the access list as it is. `SetNamedSecurityInfoW` would add the rights that the
/// directory passes on, and the file could then be readable for more people than before.
fn copy_access(from: &Path, to: &Path) -> io::Result<()> {
    let mut descriptor = read_access(from)?;
    let descriptor = descriptor.as_mut_ptr().cast();
    let to = wide(to);
    let (mut control, mut revision) = (0, 0);
    // SAFETY: `descriptor` points to a valid descriptor that lives until the end of the function,
    // the out pointers are valid and `to` is null-terminated.
    let done = unsafe {
        GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) != 0
            // Windows keeps the mark for inherited rights only on request.
            && (control & SE_DACL_AUTO_INHERITED == 0
                || SetSecurityDescriptorControl(
                    descriptor,
                    SE_DACL_AUTO_INHERIT_REQ,
                    SE_DACL_AUTO_INHERIT_REQ,
                ) != 0)
            && SetFileSecurityW(to.as_ptr(), DACL_SECURITY_INFORMATION, descriptor) != 0
    };
    if done {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn write_backup(path: &Path, like: &Path, content: &[u8]) -> io::Result<PathBuf> {
    loop {
        let mut name = path.as_os_str().to_owned();
        name.push(BACKUP_MARK);
        name.push(stamp());
        let backup = PathBuf::from(name);
        match write_new(&backup, Some(like), content) {
            Ok(()) => return Ok(backup),
            // Another backup in the same millisecond.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                sleep(Duration::from_millis(1));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Deletes all but the newest of our backups. Failures do not matter.
fn prune_backups(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let mut prefix: OsString = name.to_owned();
    prefix.push(BACKUP_MARK);
    let Some(prefix) = prefix.to_str() else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut backups: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().and_then(|name| name.to_str());
            name.and_then(|name| name.strip_prefix(prefix))
                .is_some_and(is_stamp)
        })
        .collect();
    // The time in the name sorts by age.
    backups.sort();
    for old in backups.iter().rev().skip(KEPT_BACKUPS) {
        let _ = fs::remove_file(old);
    }
}

/// UTC, for example `20261230T101500123Z`.
fn stamp() -> String {
    let mut now = SYSTEMTIME::default();
    // SAFETY: `now` is a valid out pointer.
    unsafe { GetSystemTime(&mut now) };
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}{:03}Z",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds
    )
}

fn is_stamp(text: &str) -> bool {
    text.len() == 19
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 => b == b'T',
            18 => b == b'Z',
            _ => b.is_ascii_digit(),
        })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::process::Command;
    use std::thread;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::PSECURITY_DESCRIPTOR;

    use super::*;

    type Hook = Box<dyn FnMut(Moment, &Path, &Path) -> io::Result<()>>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub fn reached(moment: Moment, target: &Path, aside: &Path) -> io::Result<()> {
        HOOK.with_borrow_mut(|hook| match hook {
            Some(hook) => hook(moment, target, aside),
            None => Ok(()),
        })
    }

    /// Calls `act` with the number of the call, the target and the name for the replaced file.
    fn on(moment: Moment, mut act: impl FnMut(u32, &Path, &Path) -> io::Result<()> + 'static) {
        let mut calls = 0;
        HOOK.set(Some(Box::new(move |at, target, aside| {
            if at != moment {
                return Ok(());
            }
            calls += 1;
            act(calls, target, aside)
        })));
    }

    fn os_error<T>(code: u32) -> io::Result<T> {
        Err(io::Error::from_raw_os_error(code as i32))
    }

    /// Like programs that write a temporary file and rename it.
    fn write_by_rename(file: &Path, content: &str) -> io::Result<()> {
        let temp = file.with_extension("other");
        fs::write(&temp, content)?;
        patiently(|| fs::rename(&temp, file))
    }

    /// A directory with a file `c.json` that contains `a`.
    fn one_file() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.json");
        fs::write(&file, "a").unwrap();
        (dir, file)
    }

    /// The content of all files except `c.json`.
    fn others(dir: &Path) -> Vec<String> {
        let mut all: Vec<_> = names(dir)
            .iter()
            .filter(|name| *name != "c.json")
            .map(|name| {
                assert!(name.contains(BACKUP_MARK), "{name}");
                fs::read_to_string(dir.join(name)).unwrap()
            })
            .collect();
        all.sort();
        all
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn append(old: Option<&[u8]>) -> Result<Option<Vec<u8>>, String> {
        Ok(Some([old.unwrap_or_default(), b"x"].concat()))
    }

    #[test]
    fn creates_replaces_and_keeps_five_backups() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.json");
        assert!(update(&file, append).unwrap().unwrap().backup.is_none());
        // Looks similar, but is not ours.
        fs::write(dir.path().join("c.json.barwren-backup-mine"), "").unwrap();
        for n in 1..=7 {
            let backup = update(&file, append).unwrap().unwrap().backup.unwrap();
            assert_eq!(fs::read(&backup).unwrap(), vec![b'x'; n]);
        }
        assert_eq!(fs::read(&file).unwrap(), b"xxxxxxxx");
        let names = names(dir.path());
        assert_eq!(names.len(), 1 + 1 + KEPT_BACKUPS, "{names:?}");
        assert!(update(&file, |_| Ok(None)).unwrap().is_none());
        assert!(update(&file, |_| Err("bad".into())).is_err());
        assert_eq!(super::tests::names(dir.path()), names);
    }

    #[test]
    fn merges_again_when_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.json");
        fs::write(&file, "a").unwrap();
        let mut runs = 0;
        let change = update(&file, |old| {
            runs += 1;
            if runs == 1 {
                fs::write(&file, "b").unwrap();
            }
            append(old)
        });
        let backup = change.unwrap().unwrap().backup.unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"bx");
        assert_eq!(fs::read(backup).unwrap(), b"b");
        assert_eq!(names(dir.path()).len(), 2);

        let mut n = 0;
        let result = update(&file, |old| {
            n += 1;
            fs::write(&file, format!("{n}")).unwrap();
            append(old)
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&file).unwrap(), b"5");
        assert_eq!(names(dir.path()).len(), 2);
    }

    #[test]
    fn keeps_a_write_just_before_the_replacement() {
        for by_rename in [false, true] {
            let (dir, file) = one_file();
            on(Moment::Swap, move |call, target, _| match call {
                1 if by_rename => write_by_rename(target, "b"),
                1 => fs::write(target, "b"),
                _ => Ok(()),
            });
            let backup = update(&file, append).unwrap().unwrap().backup.unwrap();
            assert_eq!(fs::read(&file).unwrap(), b"bx");
            assert_eq!(fs::read(backup).unwrap(), b"b");
            assert_eq!(others(dir.path()), ["b"]);
        }
    }

    #[test]
    fn keeps_a_write_that_needs_no_merge_or_allows_none() {
        for answer in [Ok(None), Err("bad".to_owned())] {
            let (dir, file) = one_file();
            on(Moment::Swap, |call, target, _| match call {
                1 => fs::write(target, "b"),
                _ => Ok(()),
            });
            let result = update(&file, |old| match old {
                Some(b"a") => append(old),
                _ => answer.clone(),
            });
            assert_eq!(result.map(|change| change.is_some()), answer.map(|_| false));
            assert_eq!(fs::read(&file).unwrap(), b"b");
            assert!(others(dir.path()).is_empty());
        }
    }

    #[test]
    fn keeps_writes_during_the_way_back() {
        let (dir, file) = one_file();
        on(Moment::Swap, |call, target, _| match call {
            1 => fs::write(target, "b"),
            2 => fs::write(target, "c"),
            _ => Ok(()),
        });
        assert!(update(&file, append).unwrap().is_some());
        assert_eq!(fs::read(&file).unwrap(), b"cx");
        assert_eq!(others(dir.path()), ["b", "c"]);

        // Deleted instead.
        let (dir, file) = one_file();
        on(Moment::Swap, |call, target, _| match call {
            1 => fs::write(target, "b"),
            2 => fs::remove_file(target),
            _ => Ok(()),
        });
        assert!(update(&file, append).unwrap().is_some());
        assert_eq!(fs::read(&file).unwrap(), b"bx");
        assert_eq!(others(dir.path()), ["b"]);

        // A half-done way back, and a new file before the repair.
        let (dir, file) = one_file();
        on(Moment::Swap, |call, target, aside| match call {
            1 => fs::write(target, "b"),
            2 => {
                fs::rename(target, aside)?;
                fs::write(target, "c")?;
                os_error(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2)
            }
            _ => Ok(()),
        });
        assert!(update(&file, append).unwrap().is_some());
        assert_eq!(fs::read(&file).unwrap(), b"cx");
        assert_eq!(others(dir.path()), ["b", "c"]);
    }

    #[test]
    fn gives_up_without_loss_when_writes_never_stop() {
        let (dir, file) = one_file();
        on(Moment::Swap, |call, target, _| {
            fs::write(target, call.to_string())
        });
        assert!(update(&file, append).is_err());
        let last = fs::read_to_string(&file).unwrap();
        let mut all: Vec<String> = names(dir.path())
            .iter()
            .map(|name| fs::read_to_string(dir.path().join(name)).unwrap())
            .collect();
        all.sort();
        all.dedup();
        assert!(all.contains(&last));
        assert_eq!(all, ["1", "2", "3", "4", "5", "6"]);
    }

    #[test]
    fn waits_for_a_writer_that_still_has_the_replaced_file() {
        let (dir, file) = one_file();
        on(Moment::Swap, |call, target, _| {
            if call == 1 {
                let mut open = OpenOptions::new().write(true).open(target)?;
                thread::spawn(move || {
                    sleep(Duration::from_millis(150));
                    open.write_all(b"late").unwrap();
                });
            }
            Ok(())
        });
        assert!(update(&file, append).unwrap().is_some());
        assert_eq!(fs::read(&file).unwrap(), b"latex");
        assert_eq!(others(dir.path()), ["late"]);
    }

    #[test]
    fn merges_when_the_file_appears_or_disappears() {
        let (dir, file) = one_file();
        on(Moment::Swap, |_, target, _| fs::remove_file(target));
        assert!(update(&file, append).unwrap().unwrap().backup.is_none());
        assert_eq!(fs::read(&file).unwrap(), b"x");
        assert!(others(dir.path()).is_empty());

        fs::remove_file(&file).unwrap();
        on(Moment::Create, |_, target, _| fs::write(target, "b"));
        assert!(update(&file, append).unwrap().unwrap().backup.is_some());
        assert_eq!(fs::read(&file).unwrap(), b"bx");
        assert_eq!(others(dir.path()), ["b"]);
    }

    #[test]
    fn repairs_half_done_replacements() {
        for code in [
            ERROR_UNABLE_TO_REMOVE_REPLACED,
            ERROR_UNABLE_TO_MOVE_REPLACEMENT,
            ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
        ] {
            let fail = move |target: &Path, aside: &Path| {
                if code == ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 {
                    fs::rename(target, aside)?;
                }
                os_error(code)
            };
            let (dir, file) = one_file();
            on(Moment::Swap, move |_, target, aside| fail(target, aside));
            assert!(update(&file, append).is_err());
            assert_eq!(fs::read(&file).unwrap(), b"a");
            assert!(others(dir.path()).is_empty());

            on(Moment::Swap, move |call, target, aside| match call {
                1 => fail(target, aside),
                _ => Ok(()),
            });
            assert!(update(&file, append).unwrap().is_some());
            assert_eq!(fs::read(&file).unwrap(), b"ax");
            assert_eq!(others(dir.path()), ["a"]);
        }

        // The other program changed the file, and then made a new one before the repair.
        let (dir, file) = one_file();
        on(Moment::Swap, |call, target, aside| {
            if call > 1 {
                return Ok(());
            }
            fs::write(aside, "b")?;
            fs::write(target, "c")?;
            os_error(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2)
        });
        assert!(update(&file, append).unwrap().is_some());
        assert_eq!(fs::read(&file).unwrap(), b"cx");
        assert_eq!(others(dir.path()), ["b", "c"]);
    }

    #[test]
    fn leaves_a_blocked_file_alone() {
        let (dir, file) = one_file();
        let block = |file: &Path| {
            let mut options = OpenOptions::new();
            options.read(true).share_mode(FILE_SHARE_READ).open(file)
        };
        let open = block(&file).unwrap();
        assert!(update(&file, append).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"a");
        assert!(others(dir.path()).is_empty());
        let closer = thread::spawn(move || {
            sleep(Duration::from_millis(150));
            drop(open);
        });
        assert!(update(&file, append).unwrap().is_some());
        closer.join().unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"ax");
    }

    #[test]
    fn survives_a_busy_writer() {
        const LAST: u32 = 150;
        let (dir, file) = one_file();
        let writer = {
            let file = file.clone();
            thread::spawn(move || {
                for n in 1..=LAST {
                    write_by_rename(&file, &n.to_string()).unwrap();
                    sleep(Duration::from_millis(u64::from(n % 7)));
                }
            })
        };
        let mut errors = Vec::new();
        while !writer.is_finished() {
            // It may give up, but not lose anything.
            errors.extend(update(&file, append).err());
        }
        writer.join().unwrap();
        let content = fs::read_to_string(&file).unwrap();
        assert_eq!(content.trim_end_matches('x'), LAST.to_string());
        // After too many attempts, a version of the other program can stay in a temporary file. Then
        // the user is told where it is.
        for name in names(dir.path()) {
            let told = errors.iter().any(|error| error.contains(&name));
            assert!(!name.contains("-tmp-") || told, "{name}: {errors:?}");
        }
    }

    #[test]
    fn nobody_can_read_a_file_before_it_is_protected() {
        let (_dir, file) = one_file();
        let seen = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = seen.clone();
        on(Moment::Opened, move |call, new, _| {
            let code = fs::File::open(new).unwrap_err().raw_os_error();
            assert_eq!(code, Some(ERROR_SHARING_VIOLATION as i32));
            count.set(call);
            Ok(())
        });
        assert!(update(&file, append).unwrap().is_some());
        // The new content and the backup.
        assert_eq!(seen.get(), 2);
    }

    #[test]
    fn refuses_directories_and_read_only_files() {
        let dir = tempfile::tempdir().unwrap();
        assert!(update(dir.path(), append).is_err());
        let file = dir.path().join("c.json");
        fs::write(&file, "a").unwrap();
        let mut permissions = file.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions.clone()).unwrap();
        assert!(update(&file, append).unwrap_err().contains("read-only"));
        #[expect(clippy::permissions_set_readonly_false, reason = "Windows only")]
        permissions.set_readonly(false);
        fs::set_permissions(&file, permissions).unwrap();
        assert_eq!(names(dir.path()).len(), 1);
    }

    #[test]
    fn changes_the_target_of_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("c.json"), "a").unwrap();
        let link = dir.path().join("c.json");
        if std::os::windows::fs::symlink_file(real.join("c.json"), &link).is_err() {
            eprintln!("skipped: no right to create symbolic links");
            return;
        }
        let backup = update(&link, append).unwrap().unwrap().backup.unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read(real.join("c.json")).unwrap(), b"ax");
        // Not in the target's directory, which can be a shared repository.
        assert_eq!(backup.parent(), Some(dir.path()));

        fs::remove_file(real.join("c.json")).unwrap();
        assert!(update(&link, append).unwrap_err().contains("link"));
    }

    #[test]
    fn keeps_access_rights_and_attributes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.json");
        fs::write(&file, "a").unwrap();
        let run = |program: &str, args: &[&str]| {
            let output = Command::new(program)
                .args(args)
                .arg(&file)
                .output()
                .unwrap();
            assert!(output.status.success());
            output.stdout
        };
        let inherited = run("icacls", &[]);
        update(&file, append).unwrap().unwrap();
        assert_eq!(run("icacls", &[]), inherited);

        let user = format!("{}:F", std::env::var("USERNAME").unwrap());
        let icacls = Command::new("icacls")
            .arg(&file)
            .args(["/inheritance:r", "/grant:r", &user])
            .output()
            .unwrap();
        assert!(icacls.status.success());
        run("attrib", &["+h"]);

        let before = run("icacls", &[]);
        let exact = access(&file);
        let backup = update(&file, append).unwrap().unwrap().backup.unwrap();
        assert_eq!(run("icacls", &[]), before);
        assert_ne!(
            file.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN,
            0
        );
        // The number of rights depends on the directory: `icacls` keeps those without the mark for
        // inherited rights.
        assert_eq!(access(&backup), exact);
        assert!(!exact.contains(";ID;"), "{exact}");
    }

    /// The access list of `path` as text, with the flags that say what is inherited.
    fn access(path: &Path) -> String {
        let descriptor = read_access(path).unwrap();
        let mut text = ptr::null_mut();
        // SAFETY: the descriptor is valid and `text` is a valid out pointer. The API returns a
        // null-terminated string that is released once.
        unsafe {
            assert_ne!(
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor.as_ptr().cast_mut().cast(),
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut text,
                    ptr::null_mut(),
                ),
                0
            );
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            let result = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            result
        }
    }

    /// Sets exactly this list. Unlike `icacls`, it takes over nothing from the parent directory.
    fn set_access(path: &Path, sddl: &str) {
        let sddl: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: both strings are null-terminated, the out pointer is valid, and the descriptor
        // is released once after its last use.
        unsafe {
            assert_ne!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    ptr::null_mut(),
                ),
                0
            );
            let path = wide(path);
            let done = SetFileSecurityW(path.as_ptr(), DACL_SECURITY_INFORMATION, descriptor);
            LocalFree(descriptor);
            assert_ne!(done, 0);
        }
    }

    /// The directory can grant more than a file that came from somewhere else.
    #[test]
    fn does_not_add_the_rights_of_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.json");
        set_access(dir.path(), "D:(A;OICI;FA;;;AU)(A;OICI;FR;;;WD)");
        // Such a directory passes its rights on without a mark, as on a GitHub runner.
        fs::write(&file, "a").unwrap();
        let before = access(&file);
        assert!(!before.contains("ID"), "{before}");
        update(&file, append).unwrap().unwrap();
        assert_eq!(access(&file), before);
        for sddl in [
            "D:(A;;FA;;;AU)",
            "D:P(A;;FA;;;AU)",
            "D:AI(A;;FA;;;AU)(A;ID;FR;;;BU)",
            "D:AI(A;ID;FA;;;AU)",
            "D:(A;;FA;;;AU)(A;;FR;;;BU)",
        ] {
            set_access(&file, sddl);
            let before = access(&file);
            assert!(!before.contains("WD"), "{before}");
            let backup = update(&file, append).unwrap().unwrap().backup.unwrap();
            assert_eq!(access(&file), before);
            assert_eq!(access(&backup), before);
        }
    }
}
