//! One app per user and logon session. A second start asks the first one to show itself.

use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::{Duration, Instant};

use barwren_protocol::pipe;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, ResetEvent, SetEvent,
    WaitForSingleObject,
};
use windows::core::{HSTRING, PWSTR};

/// How often a second start looks whether the first one has ended meanwhile.
const RETRY: Duration = Duration::from_millis(250);

pub struct Instance {
    /// A second start wants to see the app.
    show: OwnedHandle,
    /// The first instance has done it. Stays set, so that every waiting process sees it.
    shown: OwnedHandle,
}

pub enum Claim {
    /// This process is the app.
    First(Instance),
    /// The app already runs and has shown itself.
    Shown,
    /// The app already runs, but it does not react.
    NoAnswer,
    /// The name belongs to another user or to a sandboxed program.
    Blocked,
}

impl Instance {
    /// `before_show` runs once, before a running app is asked to show itself.
    pub fn claim(
        pipe_name: &str,
        timeout: Duration,
        before_show: impl FnOnce(),
    ) -> io::Result<Claim> {
        // The name of the pipe already contains the session and the user.
        let unique = pipe_name.rsplit('\\').next().unwrap_or(pipe_name);
        let show_name = format!(r"Local\{unique}-show");
        let descriptor = Descriptor::for_user(&user_sid()?)?;

        // First, so that nobody can answer a request before this handle exists.
        let (shown, exists) = descriptor.event(&format!(r"Local\{unique}-shown"), true)?;
        if exists && !pipe::is_trusted(shown.as_handle())? {
            return Ok(Claim::Blocked);
        }
        let mut before_show = Some(before_show);
        let end = Instant::now() + timeout;
        loop {
            let (show, exists) = descriptor.event(&show_name, false)?;
            if !exists {
                return Ok(Claim::First(Self { show, shown }));
            }
            if !pipe::is_trusted(show.as_handle())? {
                return Ok(Claim::Blocked);
            }
            if let Some(before_show) = before_show.take() {
                before_show();
                // SAFETY: both handles are open.
                unsafe {
                    ResetEvent(raw(&shown))?;
                    SetEvent(raw(&show))?;
                }
            }
            // Without our handle the event goes away together with the first instance. This
            // process then takes over, for example after a quit and a quick new start.
            drop(show);
            if wait(&shown, RETRY) {
                return Ok(Claim::Shown);
            }
            if Instant::now() >= end {
                return Ok(Claim::NoAnswer);
            }
        }
    }

    /// Calls `show` for every second start. It must lead to [`Instance::confirm_shown`].
    pub fn on_second_start(self, show: impl Fn(&Arc<Self>) + Send + 'static) -> io::Result<()> {
        let instance = Arc::new(self);
        std::thread::Builder::new()
            .name("second-start".into())
            .spawn(move || {
                // SAFETY: `instance` keeps the handle open.
                while unsafe { WaitForSingleObject(raw(&instance.show), INFINITE) } == WAIT_OBJECT_0
                {
                    show(&instance);
                }
            })?;
        Ok(())
    }

    pub fn confirm_shown(&self) {
        // SAFETY: the handle is open.
        let _ = unsafe { SetEvent(raw(&self.shown)) };
    }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

fn wait(event: &OwnedHandle, timeout: Duration) -> bool {
    // SAFETY: the handle is open.
    unsafe { WaitForSingleObject(raw(event), timeout.as_millis() as u32) == WAIT_OBJECT_0 }
}

/// Memory that must be released with `LocalFree`.
struct Local(*mut core::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from an API that documents `LocalFree`.
        unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

struct Descriptor(Local);

impl Descriptor {
    /// Full access for the user only, and none for low-integrity processes. The explicit owner
    /// matters for an elevated app: Windows would make the Administrators group the owner.
    fn for_user(sid: &str) -> io::Result<Self> {
        Self::parse(&format!("O:{sid}D:P(A;;GA;;;{sid})S:(ML;;NWNR;;;ME)"))
    }

    fn parse(sddl: &str) -> io::Result<Self> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the string lives during the call and `descriptor` is a valid out pointer.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(sddl),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }?;
        Ok(Self(Local(descriptor.0)))
    }

    /// Opens or creates an event. The flag tells whether it existed before.
    fn event(&self, name: &str, manual_reset: bool) -> io::Result<(OwnedHandle, bool)> {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: false.into(),
        };
        let name = HSTRING::from(name);
        // SAFETY: the attributes, their descriptor and the name live during the call. The error
        // code is read directly after the call that has set it. We own the new handle.
        unsafe {
            let event = CreateEventW(Some(&attributes), manual_reset, false, &name)?;
            let exists = GetLastError() == ERROR_ALREADY_EXISTS;
            Ok((OwnedHandle::from_raw_handle(event.0), exists))
        }
    }
}

/// The user of this process as text.
fn user_sid() -> io::Result<String> {
    // `u64`: the buffer needs the alignment of `TOKEN_USER`. A SID has at most 68 bytes.
    let mut buffer = [0u64; 16];
    let mut length = 0;
    let mut text = PWSTR::null();
    // SAFETY: all out pointers are valid, the size is that of `buffer`, and the SID points into
    // `buffer`, which is not touched before the conversion.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let result = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut length,
        );
        let _ = CloseHandle(token);
        result?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        ConvertSidToStringSidW(user.User.Sid, &mut text)?;
    }
    let text = Local(text.0.cast());
    // SAFETY: the API has returned a null-terminated string that `text` keeps alive.
    unsafe { PWSTR(text.0.cast()).to_string() }.map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const SHORT: Duration = Duration::from_millis(600);

    /// Every test has its own name, so a running app and other tests do not matter.
    fn name(test: &str) -> String {
        format!(r"\\.\pipe\barwren-instance-{}-{test}", std::process::id())
    }

    fn first(name: &str) -> Instance {
        match Instance::claim(name, SHORT, || panic!("nobody to ask")) {
            Ok(Claim::First(instance)) => instance,
            Ok(_) => panic!("the name is in use"),
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn a_second_start_shows_the_first_one() {
        let name = name("second");
        let (sender, shows) = std::sync::mpsc::channel();
        first(&name)
            .on_second_start(move |instance| {
                sender.send(()).unwrap();
                instance.confirm_shown();
            })
            .unwrap();
        for _ in 0..2 {
            let asked = Cell::new(0);
            let claim = Instance::claim(&name, Duration::from_secs(10), || {
                asked.set(asked.get() + 1);
            });
            assert!(matches!(claim, Ok(Claim::Shown)));
            assert_eq!(asked.get(), 1);
        }
        assert_eq!(shows.try_iter().count(), 2);
    }

    #[test]
    fn reports_a_first_instance_that_does_not_answer() {
        let name = name("silent");
        let silent = first(&name);
        // An old answer does not count.
        silent.confirm_shown();
        let claim = Instance::claim(&name, SHORT, || {});
        assert!(matches!(claim, Ok(Claim::NoAnswer)));
    }

    #[test]
    fn takes_over_when_the_first_instance_ends() {
        let name = name("ends");
        let old = first(&name);
        let end = std::thread::spawn(move || {
            std::thread::sleep(SHORT);
            drop(old);
        });
        let claim = Instance::claim(&name, Duration::from_secs(10), || {});
        assert!(matches!(claim, Ok(Claim::First(_))));
        end.join().unwrap();
    }

    #[test]
    fn does_not_trust_an_event_of_a_sandboxed_process() {
        let sid = user_sid().unwrap();
        let low = Descriptor::parse(&format!("O:{sid}D:(A;;GA;;;{sid})S:(ML;;NW;;;LW)")).unwrap();
        for event in ["show", "shown"] {
            let name = name(&format!("low-{event}"));
            let unique = name.rsplit('\\').next().unwrap();
            let _planted = low
                .event(&format!(r"Local\{unique}-{event}"), false)
                .unwrap();
            let claim = Instance::claim(&name, SHORT, || panic!("must not be asked"));
            assert!(matches!(claim, Ok(Claim::Blocked)), "{event}");
        }
    }
}
