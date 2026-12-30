//! The few registry values that the app needs, all below `HKEY_CURRENT_USER`.

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, Result};

/// Longer values are treated as missing.
const MAX_CHARS: usize = 2_048;

pub fn read_string(key: &str, name: &str) -> Option<String> {
    let mut buffer = [0u16; MAX_CHARS];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: `size` is the size of `buffer` in bytes and both live during the call.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let text = buffer.split(|&c| c == 0).next()?;
    Some(String::from_utf16_lossy(text))
}

pub fn read_number(key: &str, name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `size` is the size of `value` and both live during the call.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    (status == ERROR_SUCCESS).then_some(value)
}

/// The first byte of a short binary value.
pub fn read_first_byte(key: &str, name: &str) -> Option<u8> {
    let mut buffer = [0u8; 64];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: `size` is the size of `buffer` and both live during the call.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            RRF_RT_REG_BINARY,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    (status == ERROR_SUCCESS && size > 0).then_some(buffer[0])
}

/// Creates the key when it is missing.
pub fn write_string(key: &str, name: &str, value: &str) -> Result<()> {
    let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
    // SAFETY: the size is that of `wide`, which is null-terminated and lives during the call.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_SZ.0,
            Some(wide.as_ptr().cast()),
            size_of_val(wide.as_slice()) as u32,
        )
    }
    .ok()
}

pub fn write_number(key: &str, name: &str, value: u32) -> Result<()> {
    // SAFETY: the size is that of `value`, which lives during the call.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_DWORD.0,
            Some((&raw const value).cast()),
            size_of::<u32>() as u32,
        )
    }
    .ok()
}

/// A value that does not exist is not an error.
pub fn delete_value(key: &str, name: &str) -> Result<()> {
    // SAFETY: both strings live during the call.
    let status =
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) };
    if status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        status.ok()
    }
}
