//! The per-user Windows named pipe.
//!
//! Access control works in both directions:
//! * The server creates the pipe with an ACL that contains only the current user, refuses remote
//!   clients and denies low-integrity processes.
//! * The client checks that the pipe is owned by its own user and was not made by a low-integrity
//!   process before it writes anything. The server may identify the client, not impersonate it.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, EqualSid, GetAce, GetSidSubAuthority, GetTokenInformation,
    LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, SYSTEM_MANDATORY_LABEL_ACE, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::SystemServices::{
    SECURITY_MANDATORY_MEDIUM_RID, SYSTEM_MANDATORY_LABEL_ACE_TYPE,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcessToken,
};

/// Lets tests use a private pipe. Release builds ignore it.
#[cfg(debug_assertions)]
pub const TEST_PIPE_ENV: &str = "BARWREN_TEST_PIPE";

/// The current user's SID.
struct UserSid {
    /// `u64` storage keeps the embedded `TOKEN_USER` aligned.
    token_user: Vec<u64>,
}

impl UserSid {
    fn current() -> io::Result<Self> {
        let mut raw: HANDLE = ptr::null_mut();
        // SAFETY: the pseudo handle is always valid and `raw` is a valid out pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call above succeeded, so we own this handle.
        let token = unsafe { OwnedHandle::from_raw_handle(raw as _) };

        let mut size = 0u32;
        // SAFETY: a null buffer of size 0 asks for the required size.
        unsafe {
            GetTokenInformation(
                token.as_raw_handle() as _,
                TokenUser,
                ptr::null_mut(),
                0,
                &mut size,
            )
        };
        if (size as usize) < size_of::<TOKEN_USER>() {
            return Err(io::Error::last_os_error());
        }
        let mut token_user = vec![0u64; (size as usize).div_ceil(size_of::<u64>())];
        // SAFETY: the buffer holds at least `size` writable bytes.
        let ok = unsafe {
            GetTokenInformation(
                token.as_raw_handle() as _,
                TokenUser,
                token_user.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { token_user })
    }

    fn as_psid(&self) -> PSID {
        // SAFETY: the buffer is aligned and was filled with a `TOKEN_USER` in `current`.
        unsafe { (*self.token_user.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn to_sddl(&self) -> io::Result<String> {
        let mut wide: *mut u16 = ptr::null_mut();
        // SAFETY: the SID pointer is valid while `self` lives.
        if unsafe { ConvertSidToStringSidW(self.as_psid(), &mut wide) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let wide = LocalBox(wide.cast());
        let start = wide.0.cast::<u16>();
        // SAFETY: the API returned a null-terminated string that `wide` keeps alive.
        let text = unsafe {
            let len = (0..).take_while(|&i| *start.add(i) != 0).count();
            std::slice::from_raw_parts(start, len)
        };
        Ok(String::from_utf16_lossy(text))
    }
}

/// Memory that must be released with `LocalFree`.
struct LocalBox(*mut c_void);

impl Drop for LocalBox {
    fn drop(&mut self) {
        // SAFETY: the pointer came from an API that documents `LocalFree`.
        unsafe { LocalFree(self.0) };
    }
}

/// `\\.\pipe\barwren-v1-<session>-<SID>`: one app per user and logon session.
pub fn pipe_name() -> io::Result<String> {
    #[cfg(debug_assertions)]
    if let Ok(name) = std::env::var(TEST_PIPE_ENV) {
        return Ok(format!(r"\\.\pipe\barwren-test-{name}"));
    }
    let mut session = 0u32;
    // SAFETY: `session` is a valid out pointer.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = UserSid::current()?.to_sddl()?;
    Ok(format!(r"\\.\pipe\barwren-v1-{session}-{sid}"))
}

/// Creates server instances of the pipe.
pub struct PipeListener {
    name: String,
    descriptor: LocalBox,
}

// SAFETY: the descriptor is never written after creation and has no thread affinity.
unsafe impl Send for PipeListener {}
// SAFETY: as above; shared access only reads it.
unsafe impl Sync for PipeListener {}

impl PipeListener {
    /// Creates the first instance. Fails when the name is already taken by any process, so another
    /// program cannot pre-create the pipe and receive our clients.
    pub fn bind(name: String) -> io::Result<(Self, NamedPipeServer)> {
        let sid = UserSid::current()?.to_sddl()?;
        // Owner: the user. DACL: protected; network logons denied; full access for the user only.
        // SACL: medium integrity label, so low-integrity processes can neither read nor write.
        let sddl = format!("O:{sid}D:P(D;;GA;;;NU)(A;;GA;;;{sid})S:(ML;;NWNR;;;ME)");
        let wide: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `wide` is null-terminated and `descriptor` is a valid out pointer.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let listener = Self {
            name,
            descriptor: LocalBox(descriptor),
        };
        let first = listener.create(true)?;
        Ok((listener, first))
    }

    /// Creates the instance for the next client.
    pub fn next_instance(&self) -> io::Result<NamedPipeServer> {
        self.create(false)
    }

    fn create(&self, first: bool) -> io::Result<NamedPipeServer> {
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.descriptor.0,
            bInheritHandle: 0,
        };
        // SAFETY: `attributes` and the descriptor it points to outlive the call.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    &self.name,
                    (&raw mut attributes).cast::<c_void>(),
                )
        }
    }
}

/// Opens the pipe once and verifies its owner. Does not wait.
pub fn open_client(name: &str) -> io::Result<NamedPipeClient> {
    let client = ClientOptions::new()
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)?;
    if is_trusted(client.as_handle())? {
        Ok(client)
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the pipe belongs to another user or to a sandboxed program",
        ))
    }
}

/// True when the kernel object belongs to the current user and has at least medium integrity.
///
/// The owner alone is not enough: a sandboxed low-integrity process has the same user.
pub fn is_trusted(object: BorrowedHandle<'_>) -> io::Result<bool> {
    let mut owner: PSID = ptr::null_mut();
    let mut label: *mut ACL = ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: the handle is open and all out pointers are valid or null where permitted.
    let status = unsafe {
        GetSecurityInfo(
            object.as_raw_handle() as _,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut label,
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let _descriptor = LocalBox(descriptor);
    let user = UserSid::current()?;
    // SAFETY: `owner` points into the live descriptor and the user's SID into `user`.
    let same_user = !owner.is_null() && unsafe { EqualSid(owner, user.as_psid()) } != 0;
    // SAFETY: `label` is null or points into the live descriptor.
    Ok(same_user && unsafe { integrity(label) }? >= SECURITY_MANDATORY_MEDIUM_RID as u32)
}

/// The integrity level of a label ACL. Windows treats an object without a label as medium.
///
/// # Safety
/// `label` must be null or point to a valid ACL.
unsafe fn integrity(label: *const ACL) -> io::Result<u32> {
    if label.is_null() {
        return Ok(SECURITY_MANDATORY_MEDIUM_RID as u32);
    }
    // SAFETY: guaranteed by the caller.
    let count = unsafe { (*label).AceCount };
    for index in 0..u32::from(count) {
        let mut ace: *mut c_void = ptr::null_mut();
        // SAFETY: the ACL is valid, `index` is in range and `ace` is a valid out pointer.
        if unsafe { GetAce(label, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every ACE starts with a header.
        let kind = unsafe { (*ace.cast::<ACE_HEADER>()).AceType };
        if u32::from(kind) != SYSTEM_MANDATORY_LABEL_ACE_TYPE {
            continue;
        }
        // SAFETY: this ACE type has this layout, and its SID always has one sub authority.
        return Ok(unsafe {
            let sid = &raw const (*ace.cast::<SYSTEM_MANDATORY_LABEL_ACE>()).SidStart;
            *GetSidSubAuthority(sid.cast_mut().cast(), 0)
        });
    }
    Ok(SECURITY_MANDATORY_MEDIUM_RID as u32)
}
