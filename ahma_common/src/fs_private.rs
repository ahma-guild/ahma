//! Files and directories only the user may read: ahma's logs, audit trails,
//! saved conversations and configuration (SPEC R-LOG.13).
//!
//! On Unix a file is created `0600` and a directory `0700`. The mode is part of
//! the call that creates it, so there is no moment at which another user could
//! open it, and ahma never changes the process umask, which every command it
//! runs would inherit. One that already exists with wider permissions is
//! narrowed when ahma next opens it; one the user made narrower stays so.
//! A symlink is never narrowed through: what it points at is not ahma's.
//! Elsewhere the modes are ignored (on Windows the profile's own access list
//! covers the home directory).

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// Create `path` as a directory of ahma's own, or narrow it if it exists. Only
/// for a directory that holds nothing but these files: never a workspace, its
/// `.ahma/`, or a directory the user named
/// ([`create_dir_if_missing`] is for that one).
pub fn create_dir(path: &Path) -> io::Result<()> {
    create_dir_if_missing(path)?;
    narrow(path, DIR_MODE);
    Ok(())
}

/// Create `path` owner-only if it is missing, and leave it as it is if not.
/// Missing parents are created with ordinary permissions.
pub fn create_dir_if_missing(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() || path.is_dir() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(DIR_MODE);
    }
    match builder.create(path) {
        // Another process made it first.
        Err(_) if path.is_dir() => Ok(()),
        result => result,
    }
}

/// [`create_dir`] from async code, on the blocking pool.
pub async fn create_dir_async(path: &Path) -> io::Result<()> {
    let path = path.to_path_buf();
    blocking(move || create_dir(&path)).await
}

/// Open `path` for appending, creating it if needed. The directory must exist.
pub fn open_append(path: &Path) -> io::Result<File> {
    open(path, OpenOptions::new().append(true).create(true))
}

/// [`open_append`] from async code, on the blocking pool.
pub async fn open_append_async(path: &Path) -> io::Result<tokio::fs::File> {
    let path = path.to_path_buf();
    blocking(move || open_append(&path))
        .await
        .map(tokio::fs::File::from_std)
}

/// Open `path` for writing from the start, dropping what it held. The
/// directory must exist.
pub fn create(path: &Path) -> io::Result<File> {
    open(
        path,
        OpenOptions::new().write(true).create(true).truncate(true),
    )
}

/// [`create`] from async code, on the blocking pool.
pub async fn create_async(path: &Path) -> io::Result<tokio::fs::File> {
    let path = path.to_path_buf();
    blocking(move || create(&path))
        .await
        .map(tokio::fs::File::from_std)
}

/// Replace the contents of `path` in one step ([`crate::fs_atomic`]). A file
/// the user made narrower than `0600` keeps its mode.
pub fn write(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    crate::fs_atomic::write_staged(path, bytes.as_ref(), Some(mode_to_keep(path)), false)
}

/// Narrow `path` to its owner if it exists and is wider. Best-effort: a file
/// that belongs to someone else keeps its mode.
pub fn narrow_file(path: &Path) {
    narrow(path, FILE_MODE);
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

fn open(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(FILE_MODE);
    }
    let file = options.open(path)?;
    // One `fstat` on the open file; the path is looked at again only when the
    // file turns out to be wider than it should be.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if file
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
        {
            narrow(path, FILE_MODE);
        }
    }
    Ok(file)
}

/// The mode a rewritten `path` gets: `0600`, less what the user took away.
#[cfg(unix)]
fn mode_to_keep(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta.permissions().mode() & FILE_MODE,
        _ => FILE_MODE,
    }
}

#[cfg(not(unix))]
fn mode_to_keep(_path: &Path) -> u32 {
    FILE_MODE
}

/// Take away every permission of `path` that `keep` does not have, if group or
/// others have any.
#[cfg(unix)]
fn narrow(path: &Path, keep: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    let mode = meta.permissions().mode();
    // A device or a pipe (`/dev/null`) is no more ahma's than a link's target.
    if !(meta.is_file() || meta.is_dir()) || mode & 0o077 == 0 {
        return;
    }
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & keep)) {
        tracing::debug!(
            "{} can be read by other users and could not be narrowed: {e}",
            path.display()
        );
    }
}

#[cfg(not(unix))]
fn narrow(_path: &Path, _keep: u32) {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_new_directory_is_private_and_its_parents_are_ordinary() {
        let dir = tempfile::tempdir().unwrap();
        // What the umask of this process gives a directory.
        let ordinary = dir.path().join("ordinary");
        std::fs::create_dir(&ordinary).unwrap();

        let logs = dir.path().join(".ahma").join("logs");
        create_dir(&logs).unwrap();
        assert_eq!(mode(&logs), 0o700);
        assert_eq!(mode(&dir.path().join(".ahma")), mode(&ordinary));
    }

    #[test]
    fn an_existing_directory_is_narrowed_only_when_it_is_ahmas() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared");
        std::fs::create_dir(&path).unwrap();
        set_mode(&path, 0o755);

        create_dir_if_missing(&path).unwrap();
        assert_eq!(mode(&path), 0o755, "the user's directory");
        create_dir(&path).unwrap();
        assert_eq!(mode(&path), 0o700, "ahma's directory");
    }

    #[test]
    fn a_new_file_is_private_through_every_way_of_making_one() {
        let dir = tempfile::tempdir().unwrap();
        let [appended, created, written] = ["a", "b", "c"].map(|n| dir.path().join(n));
        open_append(&appended).unwrap();
        create(&created).unwrap();
        write(&written, "x").unwrap();
        for path in [appended, created, written] {
            assert_eq!(mode(&path), 0o600, "{}", path.display());
        }
    }

    #[test]
    fn an_existing_wide_file_is_narrowed_through_every_way_of_opening_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, "old\n").unwrap();

        set_mode(&path, 0o644);
        open_append(&path).unwrap().write_all(b"new\n").unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old\nnew\n");

        set_mode(&path, 0o664);
        write(&path, "written").unwrap();
        assert_eq!(mode(&path), 0o600);

        set_mode(&path, 0o644);
        create(&path).unwrap();
        assert_eq!(mode(&path), 0o600);

        set_mode(&path, 0o644);
        narrow_file(&path);
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn a_file_the_user_made_narrower_is_not_widened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "old").unwrap();
        set_mode(&path, 0o400);
        write(&path, "new").unwrap();
        assert_eq!(mode(&path), 0o400);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        narrow_file(&path);
        assert_eq!(mode(&path), 0o400);
    }

    #[test]
    fn what_a_symlink_points_at_keeps_its_mode() {
        let dir = tempfile::tempdir().unwrap();
        let (file, folder) = (dir.path().join("file"), dir.path().join("folder"));
        std::fs::write(&file, "").unwrap();
        std::fs::create_dir(&folder).unwrap();
        set_mode(&file, 0o644);
        set_mode(&folder, 0o755);
        let (to_file, to_folder) = (dir.path().join("lf"), dir.path().join("ld"));
        std::os::unix::fs::symlink(&file, &to_file).unwrap();
        std::os::unix::fs::symlink(&folder, &to_folder).unwrap();

        open_append(&to_file).unwrap();
        narrow_file(&to_file);
        create_dir(&to_folder).unwrap();
        assert_eq!(mode(&file), 0o644);
        assert_eq!(mode(&folder), 0o755);
    }
}
