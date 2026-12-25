//! What Linux and Windows do differently. This is the part for Windows.

use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow, FOLDERID_RoamingAppData,
    FOLDERID_SavedGames, SHGetKnownFolderPath,
};

/// Bytes available to the user on the drive of an existing `path`.
pub fn free_space(path: &Path) -> Option<u64> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: `wide` ends with a zero, the numbers nobody asks for may be null.
    let done = unsafe {
        GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (done != 0).then_some(free)
}

pub fn read_exact_at(file: &File, mut data: &mut [u8], mut at: u64) -> Result<()> {
    while !data.is_empty() {
        match file.seek_read(data, at) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                data = &mut data[n..];
                at += n as u64;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn write_all_at(file: &File, mut data: &[u8], mut at: u64) -> Result<()> {
    while !data.is_empty() {
        match file.seek_write(data, at) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => {
                data = &data[n..];
                at += n as u64;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Create a directory. Everything gogtty keeps is below the user's `AppData`,
/// which other users cannot open, and new directories inherit that.
pub fn create_private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)
}

/// Create a file with the access rights of its directory. Fails if it exists.
pub fn create_private_file(path: &Path) -> Result<File> {
    File::options().write(true).create_new(true).open(path)
}

/// Windows goes by the name of a file.
pub fn set_executable(_path: &Path, _executable: bool) -> Result<()> {
    Ok(())
}

/// Only native Linux games contain links, and they do not run here.
pub fn symlink(_target: &str, _link: &Path) -> Result<()> {
    Err(Error::new(ErrorKind::Unsupported, "links need Linux"))
}

/// The folder a variable in the save locations of a game stands for. The user
/// may have moved it, for instance to OneDrive.
pub fn save_folder(variable: &str) -> Option<PathBuf> {
    let id = match variable {
        "SAVED_GAMES" => FOLDERID_SavedGames,
        "DOCUMENTS" => FOLDERID_Documents,
        "APPLICATION_DATA_LOCAL" => FOLDERID_LocalAppData,
        "APPLICATION_DATA_LOCAL_LOW" => FOLDERID_LocalAppDataLow,
        "APPLICATION_DATA_ROAMING" => FOLDERID_RoamingAppData,
        _ => return None,
    };
    let mut raw = std::ptr::null_mut();
    // SAFETY: on success `raw` is a string that ends with a zero. It has to be
    // freed in both cases, null is fine.
    unsafe {
        let result = SHGetKnownFolderPath(&id, 0, std::ptr::null_mut(), &mut raw);
        let path = (result == 0 && !raw.is_null()).then(|| {
            let len = (0..).take_while(|i| *raw.add(*i) != 0).count();
            PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(raw, len)))
        });
        CoTaskMemFree(raw.cast());
        path
    }
}

/// Language and region of the user, such as `de-DE`.
pub fn locale() -> String {
    // The longest name has 85 characters, including the zero.
    let mut name = [0u16; 85];
    // SAFETY: the length belongs to the buffer.
    let len = unsafe { GetUserDefaultLocaleName(name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..usize::try_from(len - 1).unwrap_or(0)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positioned_access() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        let file = File::options().read(true).write(true).create_new(true).open(path).unwrap();
        write_all_at(&file, b"world", 6).unwrap();
        write_all_at(&file, b"hello ", 0).unwrap();
        let mut data = [0; 5];
        read_exact_at(&file, &mut data, 6).unwrap();
        assert_eq!(&data, b"world");
        assert!(read_exact_at(&file, &mut data, 7).is_err());
    }

    #[test]
    fn asks_the_system() {
        assert!(free_space(&std::env::temp_dir()).unwrap() > 0);
        assert!(save_folder("DOCUMENTS").unwrap().is_absolute());
        assert_eq!(save_folder("NOPE"), None);
        assert!(locale().len() >= 2);
    }
}
