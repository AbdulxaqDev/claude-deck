//! Careful file-system helpers: private directories and atomic, permission-
//! preserving writes that never follow symlinks for the files they create.

use std::fs::{DirBuilder, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

fn uid() -> u32 {
    // SAFETY: getuid never fails.
    unsafe { libc::getuid() }
}

/// A random hex suffix for temp files.
pub fn random_suffix() -> String {
    // SAFETY: arc4random needs no seeding and never fails.
    let (a, b) = unsafe { (libc::arc4random(), libc::arc4random()) };
    format!("{a:08x}{b:08x}")
}

/// Create `dir` (and missing parents) with mode 0700, then verify it is a real
/// directory (not a symlink) owned by us and not writable by group/other,
/// tightening its mode if needed. Errors if it can't be made private.
pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let md = std::fs::symlink_metadata(dir)?;
    let bad = |msg: &str| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{}: {msg}", dir.display()),
        )
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        return Err(bad("is not a plain directory"));
    }
    if md.uid() != uid() {
        return Err(bad("is not owned by the current user"));
    }
    if md.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, Permissions::from_mode(0o700))?;
        if std::fs::symlink_metadata(dir)?.mode() & 0o077 != 0 {
            return Err(bad("could not be made private"));
        }
    }
    Ok(())
}

/// Atomically replace `target` with `bytes`: write a uniquely named temp file
/// in the same directory (create_new, O_NOFOLLOW, explicit `mode`), fsync it,
/// optionally run `before_rename` (e.g. a concurrency check), then rename.
pub fn atomic_write(
    target: &Path,
    bytes: &[u8],
    mode: u32,
    before_rename: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let dir = target.parent().ok_or("invalid path")?;
    let name = target.file_name().ok_or("invalid path")?.to_string_lossy();
    let tmp: PathBuf = dir.join(format!(".{name}.{}.tmp", random_suffix()));
    let result = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .map_err(|e| format!("create {}: {e}", tmp.display()))?;
        // The umask may have narrowed `mode`; set it explicitly.
        f.set_permissions(Permissions::from_mode(mode))
            .map_err(|e| e.to_string())?;
        f.write_all(bytes)
            .map_err(|e| format!("write {}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| e.to_string())?;
        drop(f);
        before_rename()?;
        std::fs::rename(&tmp, target).map_err(|e| format!("replace {}: {e}", target.display()))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Create `path` with `bytes` only if it does not exist yet (O_EXCL, O_NOFOLLOW,
/// mode 0600). Returns Ok(false) if it already existed.
pub fn create_new_private(path: &Path, bytes: &[u8]) -> Result<bool, String> {
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(mut f) => {
            f.set_permissions(Permissions::from_mode(0o600))
                .map_err(|e| e.to_string())?;
            f.write_all(bytes).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(format!("create {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_dirs_are_0700_and_tightened() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b");
        ensure_private_dir(&p).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o700);
        std::fs::set_permissions(&p, Permissions::from_mode(0o777)).unwrap();
        ensure_private_dir(&p).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o700);
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&p, &link).unwrap();
        assert!(ensure_private_dir(&link).is_err(), "symlinked dir rejected");
    }

    #[test]
    fn atomic_write_sets_mode_and_cleans_up_on_abort() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("f.json");
        atomic_write(&t, b"one", 0o600, || Ok(())).unwrap();
        assert_eq!(std::fs::read(&t).unwrap(), b"one");
        assert_eq!(std::fs::metadata(&t).unwrap().mode() & 0o777, 0o600);
        atomic_write(&t, b"two", 0o640, || Ok(())).unwrap();
        assert_eq!(std::fs::metadata(&t).unwrap().mode() & 0o777, 0o640);
        assert!(atomic_write(&t, b"three", 0o600, || Err("conflict".into())).is_err());
        assert_eq!(std::fs::read(&t).unwrap(), b"two");
        assert_eq!(
            std::fs::read_dir(d.path()).unwrap().count(),
            1,
            "temp file removed"
        );
    }

    #[test]
    fn create_new_private_never_overwrites_or_follows_links() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("bak");
        assert!(create_new_private(&p, b"first").unwrap());
        assert!(!create_new_private(&p, b"second").unwrap());
        assert_eq!(std::fs::read(&p).unwrap(), b"first");
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o600);
        let victim = d.path().join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        assert!(!create_new_private(&link, b"x").unwrap_or(true));
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    }
}
