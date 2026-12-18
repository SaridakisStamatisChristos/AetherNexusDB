//! Platform durability primitives shared by every module that publishes files.
//!
//! - `sync_dir` makes directory entries (creates, renames, deletes) durable. Unix: fsync on
//!   the directory. Windows: FlushFileBuffers on a directory handle opened with
//!   FILE_FLAG_BACKUP_SEMANTICS. Other targets return `Unsupported` rather than pretend.
//! - `replace_durably` atomically replaces `to` with `from`. Unix: rename then directory
//!   fsync. Windows: MoveFileExW with REPLACE_EXISTING | WRITE_THROUGH, then directory flush.
//!
//! These calls are necessary, not sufficient: device write caches and filesystem options can
//! still reorder or drop writes. Power-loss qualification is tracked under F5 and T4.
use crate::Result;
use std::path::Path;

#[cfg(unix)]
pub fn sync_dir(p: &Path) -> Result<()> {
    std::fs::File::open(p)?.sync_all()?;
    Ok(())
}

#[cfg(windows)]
pub fn sync_dir(p: &Path) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let dir = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(p)?;
    dir.sync_all()?;
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub fn sync_dir(_: &Path) -> Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "directory sync is not implemented for this platform",
    )
    .into())
}

#[cfg(not(windows))]
pub fn replace_durably(from: &Path, to: &Path) -> Result<()> {
    std::fs::rename(from, to)?;
    sync_dir(to.parent().unwrap_or(Path::new(".")))
}

#[cfg(windows)]
pub fn replace_durably(from: &Path, to: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    let a: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let b: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    if a[..a.len() - 1].contains(&0) || b[..b.len() - 1].contains(&0) {
        return Err(crate::Error::Bounds);
    }
    // SAFETY: both buffers are NUL-terminated UTF-16 paths without interior NULs and outlive
    // the call; MoveFileExW does not retain them.
    if unsafe {
        MoveFileExW(
            a.as_ptr(),
            b.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    sync_dir(to.parent().unwrap_or(Path::new(".")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs on every CI platform: the durability calls must really execute, not be skipped.
    #[test]
    fn sync_dir_and_replace_work_on_this_platform() {
        let dir = std::env::temp_dir().join(format!("nexus-platform-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        sync_dir(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, b"new").unwrap();
        std::fs::write(&b, b"old").unwrap();
        replace_durably(&a, &b).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"new");
        assert!(!a.exists());
        assert!(sync_dir(&dir.join("missing")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
