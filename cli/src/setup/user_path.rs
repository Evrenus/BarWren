//! The user's PATH in the registry.

use std::io;
use std::ptr;
use std::thread::sleep;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, ERROR_TRANSACTION_ALREADY_ABORTED,
    ERROR_TRANSACTION_NOT_ACTIVE, ERROR_TRANSACTIONAL_CONFLICT, HANDLE, INVALID_HANDLE_VALUE,
    LPARAM,
};
use windows_sys::Win32::Storage::FileSystem::{CommitTransaction, CreateTransaction};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegOpenKeyExW,
    RegOpenKeyTransactedW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};

const ENVIRONMENT: &str = "Environment";
/// Longest value of an environment variable.
const MAX_CHARS: usize = 32_766;
/// How often a change starts again because another program changed the PATH in the meantime.
const ATTEMPTS: u32 = 10;

/// Returns whether the PATH changed.
pub fn change(dir: &str, remove: bool) -> Result<bool, String> {
    let changed = change_in(ENVIRONMENT, dir, remove, |_| {})?;
    if changed {
        announce();
    }
    Ok(changed)
}

/// Whether the registry already lists `dir`, also when this process has an older PATH.
pub fn is_listed(dir: &str) -> bool {
    Key::open(ENVIRONMENT, KEY_QUERY_VALUE)
        .and_then(|key| key.read())
        .is_ok_and(|value| value.is_some_and(|v| contains(&v.text, dir)))
}

pub fn contains(path: &str, dir: &str) -> bool {
    entries(path).any(|entry| same_dir(entry, dir))
}

/// Where a test can act as another program.
#[derive(Clone, Copy, PartialEq)]
enum Moment {
    /// The old PATH is known.
    Read,
    /// The new PATH is in a transaction and was compared, but is not visible yet.
    Pending,
}

fn change_in(
    subkey: &str,
    dir: &str,
    remove: bool,
    mut reached: impl FnMut(Moment),
) -> Result<bool, String> {
    let failed = |action: &str| {
        let action = action.to_owned();
        move |e: io::Error| format!("cannot {action} the user PATH: {e}")
    };
    let key = Key::open(subkey, KEY_QUERY_VALUE | KEY_SET_VALUE).map_err(failed("open"))?;
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            sleep(Duration::from_millis(20));
        }
        let old = key.read().map_err(failed("read"))?;
        let (text, kind) = match &old {
            Some(value) => (value.text.as_str(), value.kind),
            None => ("", REG_EXPAND_SZ),
        };
        let text = if remove {
            without(text, dir)
        } else {
            with(text, dir)
        };
        let Some(text) = text else {
            return Ok(false);
        };
        if !remove && text.encode_utf16().count() > MAX_CHARS {
            return Err("the user PATH is too long for another entry".into());
        }
        reached(Moment::Read);
        let new = PathValue { text, kind };
        let written = match Transaction::begin(subkey) {
            Ok(transaction) => {
                transaction.replace(&key, old.as_ref(), &new, || reached(Moment::Pending))
            }
            Err(e) if is_conflict(&e) => Ok(false),
            // Transactions do not work on every system.
            Err(_) => replace_plainly(&key, old.as_ref(), &new),
        };
        if written.map_err(failed("write"))? {
            return Ok(true);
        }
    }
    Err("another program changes the user PATH all the time; try again later".into())
}

/// Returns `false` when the value is no longer `old`. A change between the comparison and the
/// write is lost, so this is only for systems without transactions.
fn replace_plainly(key: &Key, old: Option<&PathValue>, new: &PathValue) -> io::Result<bool> {
    if key.read()?.as_ref() != old {
        return Ok(false);
    }
    key.write(&new.text, new.kind)?;
    Ok(true)
}

/// A registry key whose changes become visible all at once.
struct Transaction {
    key: Key,
    handle: TransactionHandle,
}

impl Transaction {
    fn begin(subkey: &str) -> io::Result<Self> {
        // SAFETY: all pointers may be null.
        let handle =
            unsafe { CreateTransaction(ptr::null_mut(), ptr::null_mut(), 0, 0, 0, 0, ptr::null()) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let handle = TransactionHandle(handle);
        let name = wide(subkey);
        let mut key: HKEY = ptr::null_mut();
        // SAFETY: `name` is null-terminated, `key` is a valid out pointer and the handle is open.
        check(unsafe {
            RegOpenKeyTransactedW(
                HKEY_CURRENT_USER,
                name.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut key,
                handle.0,
                ptr::null(),
            )
        })?;
        Ok(Self {
            key: Key(key),
            handle,
        })
    }

    /// Returns `false`, and changes nothing, when the value of `current` is no longer `old`.
    fn replace(
        self,
        current: &Key,
        old: Option<&PathValue>,
        new: &PathValue,
        pending: impl FnOnce(),
    ) -> io::Result<bool> {
        let result = (|| {
            // From here, a write by anybody else aborts the transaction. So compare after it.
            self.key.write(&new.text, new.kind)?;
            if current.read()?.as_ref() != old {
                return Ok(false);
            }
            pending();
            // SAFETY: the handle is open.
            if unsafe { CommitTransaction(self.handle.0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(true)
        })();
        match result {
            Err(e) if is_conflict(&e) => Ok(false),
            result => result,
        }
    }
}

struct TransactionHandle(HANDLE);

impl Drop for TransactionHandle {
    fn drop(&mut self) {
        // Rolls back what is not committed.
        // SAFETY: the handle is open and not used after this.
        unsafe { CloseHandle(self.0) };
    }
}

fn is_conflict(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error().map(|code| code as u32),
        Some(
            ERROR_TRANSACTIONAL_CONFLICT
                | ERROR_TRANSACTION_NOT_ACTIVE
                | ERROR_TRANSACTION_ALREADY_ABORTED
        )
    )
}

/// `None` when `dir` is already in the list.
fn with(path: &str, dir: &str) -> Option<String> {
    if contains(path, dir) {
        return None;
    }
    let gap = if path.is_empty() || path.ends_with(';') {
        ""
    } else {
        ";"
    };
    let quote = if dir.contains(';') { "\"" } else { "" };
    Some(format!("{path}{gap}{quote}{dir}{quote}"))
}

/// `None` when `dir` is not in the list.
fn without(path: &str, dir: &str) -> Option<String> {
    contains(path, dir).then(|| {
        entries(path)
            .filter(|entry| !same_dir(entry, dir))
            .collect::<Vec<_>>()
            .join(";")
    })
}

/// Splits at each `;` outside quotes.
fn entries(path: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    path.split(move |c| {
        quoted ^= c == '"';
        c == ';' && !quoted
    })
}

fn same_dir(a: &str, b: &str) -> bool {
    let plain = |entry: &str| {
        let entry = entry.replace('"', "");
        entry.trim().trim_end_matches('\\').to_lowercase()
    };
    plain(a) == plain(b)
}

#[derive(PartialEq)]
struct PathValue {
    text: String,
    kind: u32,
}

struct Key(HKEY);

impl Key {
    /// Opens a key below `HKEY_CURRENT_USER`, and creates it when it is missing and writable.
    fn open(subkey: &str, access: u32) -> io::Result<Self> {
        let name = wide(subkey);
        let mut key: HKEY = ptr::null_mut();
        // SAFETY: `name` is null-terminated and `key` is a valid out pointer.
        let mut status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, name.as_ptr(), 0, access, &mut key) };
        if status == ERROR_FILE_NOT_FOUND && access & KEY_SET_VALUE != 0 {
            // SAFETY: as above; the optional pointers may be null.
            status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    name.as_ptr(),
                    0,
                    ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    access,
                    ptr::null(),
                    &mut key,
                    ptr::null_mut(),
                )
            };
        }
        check(status)?;
        Ok(Self(key))
    }

    /// `None` only when the value does not exist.
    fn read(&self) -> io::Result<Option<PathValue>> {
        let name = wide("Path");
        let (mut kind, mut size) = (0u32, 0u32);
        // SAFETY: the key is open, `name` is null-terminated, and a null buffer asks for the size.
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                ptr::null(),
                &mut kind,
                ptr::null_mut(),
                &mut size,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status)?;
        let mut data = vec![0u16; (size as usize).div_ceil(2)];
        let mut size = (data.len() * 2) as u32;
        // SAFETY: `data` has `size` writable bytes.
        check(unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                ptr::null(),
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut size,
            )
        })?;
        let invalid = |reason| Err(io::Error::new(io::ErrorKind::InvalidData, reason));
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            return invalid("the value is not text");
        }
        if !size.is_multiple_of(2) {
            return invalid("the value is damaged");
        }
        data.truncate(size as usize / 2);
        while data.last() == Some(&0) {
            data.pop();
        }
        match String::from_utf16(&data) {
            Ok(text) if !text.contains('\0') => Ok(Some(PathValue { text, kind })),
            _ => invalid("the value is damaged"),
        }
    }

    fn write(&self, text: &str, kind: u32) -> io::Result<()> {
        let (name, data) = (wide("Path"), wide(text));
        // SAFETY: the key is open, `name` is null-terminated and `data` has the given size.
        check(unsafe {
            RegSetValueExW(
                self.0,
                name.as_ptr(),
                0,
                kind,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        })
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key is open and not used after this.
        unsafe { RegCloseKey(self.0) };
    }
}

fn check(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Tells Explorer, so that new terminals get the new PATH.
fn announce() {
    let what = wide(ENVIRONMENT);
    // SAFETY: `what` is null-terminated and outlives the synchronous call.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            what.as_ptr() as LPARAM,
            SMTO_ABORTIFHUNG,
            1000,
            ptr::null_mut(),
        )
    };
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::{RegDeleteKeyW, RegDeleteTreeW};

    use super::*;

    const DIR: &str = r"C:\Apps\BarWren";

    #[test]
    fn adds_an_entry_once() {
        assert_eq!(with("", DIR).as_deref(), Some(DIR));
        assert_eq!(with("a;", DIR).unwrap(), format!("a;{DIR}"));
        assert_eq!(
            with(r"%USERPROFILE%\bin;;C:\X\", DIR).unwrap(),
            format!(r"%USERPROFILE%\bin;;C:\X\;{DIR}")
        );
        for present in [
            r"a;c:\apps\barwren\;b",
            r#""C:\Apps\BarWren""#,
            r#"a;"C:\Apps\BarWren\""#,
        ] {
            assert_eq!(with(present, DIR), None);
        }
        assert!(with(r"C:\Apps\BarWren2;C:\Apps", DIR).is_some());
        assert_eq!(with("a", r"C:\x;y").unwrap(), r#"a;"C:\x;y""#);
        assert_eq!(with(r#"a;"C:\x;y""#, r"C:\x;y"), None);
    }

    #[test]
    fn removes_every_copy_and_nothing_else() {
        assert_eq!(without("a;b", DIR), None);
        assert_eq!(without(DIR, DIR).as_deref(), Some(""));
        assert_eq!(
            without(
                &format!(r#"%A%\x;;{DIR}\;"C:\p;q";{};Z;"#, DIR.to_uppercase()),
                DIR
            )
            .unwrap(),
            r#"%A%\x;;"C:\p;q";Z;"#
        );
    }

    struct TestKey(String);

    impl TestKey {
        fn new(name: &str) -> Self {
            let id = std::process::id();
            Self(format!(r"Software\BarWrenTest\{id}-{name}"))
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let (key, parent) = (wide(&self.0), wide(r"Software\BarWrenTest"));
            // SAFETY: both names are null-terminated. The parent is only deleted when empty.
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr());
                RegDeleteKeyW(HKEY_CURRENT_USER, parent.as_ptr());
            }
        }
    }

    #[test]
    fn edits_the_registry() {
        let test = TestKey::new("edit");
        let name = test.0.as_str();
        let read = || {
            let key = Key::open(name, KEY_QUERY_VALUE).unwrap();
            key.read().unwrap().map(|v| (v.text, v.kind))
        };

        assert!(change_in(name, DIR, false, |_| {}).unwrap());
        assert_eq!(read(), Some((DIR.into(), REG_EXPAND_SZ)));
        assert!(!change_in(name, DIR, false, |_| {}).unwrap());

        let key = Key::open(name, KEY_SET_VALUE).unwrap();
        for kind in [REG_SZ, REG_EXPAND_SZ] {
            key.write(r"%TEMP%\ğ;x", kind).unwrap();
            assert!(change_in(name, DIR, false, |_| {}).unwrap());
            assert_eq!(read(), Some((format!(r"%TEMP%\ğ;x;{DIR}"), kind)));
            assert!(change_in(name, DIR, true, |_| {}).unwrap());
            assert_eq!(read(), Some((r"%TEMP%\ğ;x".into(), kind)));
            assert!(!change_in(name, DIR, true, |_| {}).unwrap());
        }

        const REG_BINARY: u32 = 3;
        key.write("a", REG_BINARY).unwrap();
        assert!(change_in(name, DIR, false, |_| {}).is_err());
    }
    #[test]
    fn keeps_a_concurrent_change() {
        let test = TestKey::new("concurrent");
        let name = test.0.as_str();
        let key = Key::open(name, KEY_QUERY_VALUE | KEY_SET_VALUE).unwrap();
        let text = || key.read().unwrap().unwrap().text;
        for moment in [Moment::Read, Moment::Pending] {
            key.write("a", REG_SZ).unwrap();
            let mut calls = 0;
            let changed = change_in(name, DIR, false, |at| {
                if at == moment {
                    calls += 1;
                    if calls == 1 {
                        key.write("a;b", REG_SZ).unwrap();
                    }
                }
            });
            assert!(changed.unwrap());
            assert_eq!(calls, 2);
            assert_eq!(text(), format!("a;b;{DIR}"));

            // The other program does the same change.
            key.write("a", REG_SZ).unwrap();
            let changed = change_in(name, DIR, false, |at| {
                if at == moment {
                    key.write(DIR, REG_SZ).unwrap();
                }
            });
            assert!(!changed.unwrap());
            assert_eq!(text(), DIR);

            let mut n = 0;
            let changed = change_in(name, DIR, true, |at| {
                if at == moment {
                    n += 1;
                    key.write(&format!("{n};{DIR}"), REG_SZ).unwrap();
                }
            });
            assert!(changed.is_err());
            assert_eq!(text(), format!("{ATTEMPTS};{DIR}"));
        }
    }

    #[test]
    fn two_transactions_do_not_overwrite_each_other() {
        let test = TestKey::new("two");
        let key = Key::open(&test.0, KEY_QUERY_VALUE | KEY_SET_VALUE).unwrap();
        let value = |text: &str| PathValue {
            text: text.into(),
            kind: REG_SZ,
        };
        key.write("a", REG_SZ).unwrap();
        let old = key.read().unwrap();
        let first = Transaction::begin(&test.0).unwrap();
        let done = first.replace(&key, old.as_ref(), &value("first"), || {
            let second = Transaction::begin(&test.0)
                .map_or_else(
                    |e| if is_conflict(&e) { Ok(false) } else { Err(e) },
                    |second| second.replace(&key, old.as_ref(), &value("second"), || {}),
                )
                .unwrap();
            assert!(!second);
        });
        assert!(done.unwrap());
        assert_eq!(key.read().unwrap().unwrap().text, "first");
    }

    #[test]
    fn compares_without_transactions_too() {
        let test = TestKey::new("plain");
        let key = Key::open(&test.0, KEY_QUERY_VALUE | KEY_SET_VALUE).unwrap();
        let value = |text: &str| PathValue {
            text: text.into(),
            kind: REG_SZ,
        };
        assert!(replace_plainly(&key, None, &value("a")).unwrap());
        assert!(!replace_plainly(&key, None, &value("b")).unwrap());
        assert!(!replace_plainly(&key, Some(&value("x")), &value("b")).unwrap());
        assert!(replace_plainly(&key, Some(&value("a")), &value("b")).unwrap());
        assert_eq!(key.read().unwrap().unwrap().text, "b");
    }
}
