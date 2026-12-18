//! One actor is allowed to own a worktree/session log, across native app instances.
use std::{fs, path::Path};
#[cfg(unix)]
pub struct Lease(fs::File);
#[cfg(unix)]
unsafe extern "C" {
    fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
}
#[cfg(unix)]
impl Drop for Lease {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        // Explicit unlock avoids a transient inherited descriptor delaying a normal release.
        unsafe {
            flock(self.0.as_raw_fd(), 8);
        }
    }
}
#[cfg(unix)]
pub fn acquire(root: &Path) -> std::io::Result<Lease> {
    acquire_named(root, "worker.lock")
}
#[cfg(unix)]
pub fn acquire_named(root: &Path, name: &str) -> std::io::Result<Lease> {
    use std::os::fd::AsRawFd;
    let dir = root.join(".pi");
    fs::create_dir_all(&dir)?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(std::io::Error::other(
            "Workspace state must be a real directory",
        ));
    }
    let path = dir.join(name);
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(std::io::Error::other("Invalid workspace worker lock"));
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    // LOCK_EX | LOCK_NB. Kernel releases the ownership on process exit/crash.
    if unsafe { flock(file.as_raw_fd(), 2 | 4) } != 0 {
        return Err(std::io::Error::other(
            "Another Agent Max worker owns this workspace. Close it before reopening.",
        ));
    }
    Ok(Lease(file))
}
#[cfg(not(unix))]
pub fn acquire(_root: &Path) -> std::io::Result<()> {
    Ok(())
}
#[cfg(not(unix))]
pub fn acquire_named(_root: &Path, _name: &str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn second_writer_refused_and_kernel_releases_lease() {
        let root = std::env::temp_dir().join(format!("desk-lease-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let first = acquire(&root).unwrap();
        assert!(acquire(&root).is_err());
        drop(first);
        assert!(acquire(&root).is_ok());
        fs::remove_dir_all(root).unwrap();
    }
}
