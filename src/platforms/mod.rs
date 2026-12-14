//! Operating system backends.

pub mod linux;
pub mod windows;

/// Running as root through `sudo`: the home of the user who ran it.
#[cfg(target_os = "linux")]
pub fn sudo_user_home() -> Option<std::path::PathBuf> {
    sudo_user().map(|(_, _, home)| home)
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn sudo_user_home() -> Option<std::path::PathBuf> {
    None
}

/// `(uid, gid, home)` of the user behind `sudo`, when running as root through it.
#[cfg(target_os = "linux")]
pub fn sudo_user() -> Option<(u32, u32, std::path::PathBuf)> {
    use std::ffi::{CStr, CString, OsStr};
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return None;
    }
    let name = CString::new(std::env::var("SUDO_USER").ok()?).ok()?;
    // SAFETY: NUL-terminated name; the entry is copied out before any other getpw* call.
    unsafe {
        let entry = libc::getpwnam(name.as_ptr());
        if entry.is_null() || (*entry).pw_uid == 0 {
            return None;
        }
        let home = OsStr::from_bytes(CStr::from_ptr((*entry).pw_dir).to_bytes());
        Some(((*entry).pw_uid, (*entry).pw_gid, home.into()))
    }
}
