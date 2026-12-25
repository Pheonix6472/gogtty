//! What Linux and Windows do differently. This is the part for Linux.

use std::fs::{File, Permissions};
use std::io::Result;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Bytes available to the user on the file system of an existing `path`.
pub fn free_space(path: &Path) -> Option<u64> {
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c` is a valid C string and `st` is written by the call.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(c.as_ptr(), &mut st) == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
    }
}

pub fn read_exact_at(file: &File, data: &mut [u8], at: u64) -> Result<()> {
    file.read_exact_at(data, at)
}

pub fn write_all_at(file: &File, data: &[u8], at: u64) -> Result<()> {
    file.write_all_at(data, at)
}

/// Create a directory that only the user can look into.
pub fn create_private_dir(dir: &Path) -> Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    std::fs::set_permissions(dir, Permissions::from_mode(0o700))
}

/// Create a file that only the user can read. Fails if it exists.
pub fn create_private_file(path: &Path) -> Result<File> {
    File::options().write(true).create_new(true).mode(0o600).open(path)
}

pub fn set_executable(path: &Path, executable: bool) -> Result<()> {
    std::fs::set_permissions(path, Permissions::from_mode(if executable { 0o755 } else { 0o644 }))
}

pub fn symlink(target: &str, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, link)
}
