use std::ffi::{CStr, CString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub struct InvokingUser {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
}

pub fn invoking_user() -> Option<InvokingUser> {
    let name = std::env::var("SUDO_USER").ok()?;
    if name == "root" || name.is_empty() {
        return None;
    }
    let uid = std::env::var("SUDO_UID").ok()?.parse().ok()?;
    let gid = std::env::var("SUDO_GID").ok()?.parse().ok()?;
    Some(InvokingUser { name, uid, gid })
}

pub fn home_dir_for(user: &str) -> Option<PathBuf> {
    let c_name = CString::new(user).ok()?;
    unsafe {
        let pwd = libc::getpwnam(c_name.as_ptr());
        if pwd.is_null() {
            return None;
        }
        let dir_ptr = (*pwd).pw_dir;
        if dir_ptr.is_null() {
            return None;
        }
        let bytes = CStr::from_ptr(dir_ptr).to_bytes();
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
}

pub fn chown_recursive(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    chown_one(path, uid, gid)?;
    if path.is_dir() {
        for entry in std::fs::read_dir(path)? {
            chown_recursive(&entry?.path(), uid, gid)?;
        }
    }
    Ok(())
}

fn chown_one(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    let c = CString::new(path.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let rc = unsafe { libc::chown(c.as_ptr(), uid, gid) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
