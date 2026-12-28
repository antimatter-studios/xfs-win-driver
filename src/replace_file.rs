//! Writes a dismount's output without writing through what is at its path
//! (#53).
//!
//! The path was chosen before the mount. By the dismount it can be a link to
//! the mounted image, and opening it to write would truncate the image. Or its
//! directory can be a link to the image's, and the path the image itself
//! (#59).

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::image_file::ImageFile;

/// Make `path` a new file holding `bytes`.
///
/// The bytes go to a new file in the same directory, which is then renamed
/// over `path`. A link there is replaced, and what it points to is left alone.
/// On an error, whatever was at `path` is still there and whole.
///
/// It is an error if `path` has come to name `image`. That is asked just
/// before the rename. On Windows the directory is held meanwhile, so that it
/// cannot be swapped between the two. Elsewhere, where nothing is mounted, it
/// still could be; so could the file itself, on any platform.
pub(crate) fn replace_file(path: &Path, bytes: &[u8], image: Option<&ImageFile>) -> io::Result<()> {
    let (path, _held) = settle(path)?;
    replace_with(
        &path,
        |file| file.write_all(bytes),
        || image.map_or(Ok(()), |image| image.refuse_to_replace(&path)),
    )
}

/// `path` with the links in its directory resolved once, so that changing one
/// of them no longer changes which directory it names, and a hold on that
/// directory.
fn settle(path: &Path) -> io::Result<(PathBuf, Option<File>)> {
    // On Windows this also drops the trailing dots and spaces that a resolved
    // path would take literally.
    let path = std::path::absolute(path)?;
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "it does not name a file",
        ));
    };
    // Some Windows filesystems cannot resolve a path, and a directory may not
    // allow being held. The check before the rename does not need either.
    let directory = fs::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf());
    let held = hold(&directory);
    Ok((directory.join(name), held))
}

/// While this is open, Windows lets nobody delete or rename the directory or
/// one above it. A directory that is not empty cannot become a junction, and
/// the temporary file is in this one.
#[cfg(windows)]
fn hold(directory: &Path) -> Option<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ_AND_WRITE: u32 = 0x1 | 0x2;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_AND_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(directory)
        .ok()
}

#[cfg(not(windows))]
fn hold(_directory: &Path) -> Option<File> {
    None
}

fn replace_with(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    may_replace: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    // The path itself, not what a link there points to.
    let permissions = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
        Ok(found) if found.is_symlink() => None,
        Ok(found) if found.is_file() => {
            // A rename needs no permission on the file it replaces. Opening
            // it, without truncating it, keeps a write-protected file safe.
            OpenOptions::new().write(true).open(path)?;
            Some(found.permissions())
        }
        Ok(_) => {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "it is not a regular file",
            ))
        }
    };
    let (temporary, mut file) = create_beside(path)?;
    // The permissions come first, so that a private file's new contents are
    // never readable by others.
    let written = permissions
        .map_or(Ok(()), |p| file.set_permissions(p))
        .and_then(|()| write(&mut file))
        // On the disk before the rename, so that a crash cannot leave the
        // new name on missing bytes.
        .and_then(|()| file.sync_all());
    // Windows does not rename every file that is open.
    drop(file);
    let replaced = written
        .and_then(|()| may_replace())
        .and_then(|()| fs::rename(&temporary, path));
    if replaced.is_err() {
        // The first error is the one to report.
        let _ = fs::remove_file(&temporary);
    }
    replaced
}

/// A new, empty file in the directory of `path`: a rename does not cross
/// filesystems. `create_new` never opens a file or a link that exists.
fn create_beside(path: &Path) -> io::Result<(PathBuf, File)> {
    let mut attempt = 0u32;
    loop {
        let name = format!(".xfs-sidecar-{}-{attempt}.tmp", std::process::id());
        let temporary = path.with_file_name(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => return Ok((temporary, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && attempt < 1000 => attempt += 1,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn fail_halfway(file: &mut File) -> io::Result<()> {
        file.write_all(b"half of the")?;
        Err(io::Error::other("the disk is full"))
    }

    #[test]
    fn a_failed_write_leaves_the_earlier_file_whole() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        fs::write(&output, b"earlier").unwrap();
        replace_with(&output, fail_halfway, || Ok(())).expect_err("the write failed");
        assert_eq!(fs::read(&output).unwrap(), b"earlier");
        assert_eq!(names(dir.path()), ["output"]);
    }

    #[test]
    fn a_failed_write_through_a_hard_link_leaves_both_names_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (image, output) = (dir.path().join("image"), dir.path().join("output"));
        fs::write(&image, b"the image").unwrap();
        fs::hard_link(&image, &output).unwrap();
        replace_with(&output, fail_halfway, || Ok(())).expect_err("the write failed");
        assert_eq!(fs::read(&image).unwrap(), b"the image");
        assert_eq!(fs::read(&output).unwrap(), b"the image");
        assert_eq!(names(dir.path()), ["image", "output"]);
    }

    #[test]
    fn a_failed_write_creates_no_file() {
        let dir = tempfile::tempdir().unwrap();
        replace_with(&dir.path().join("output"), fail_halfway, || Ok(()))
            .expect_err("the write failed");
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn a_leftover_temporary_file_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        let (leftover, _) = create_beside(&output).unwrap();
        fs::write(&leftover, b"leftover").unwrap();
        replace_file(&output, b"new", None).unwrap();
        assert_eq!(fs::read(&output).unwrap(), b"new");
        assert_eq!(fs::read(&leftover).unwrap(), b"leftover");
    }

    #[test]
    fn pre_created_predictable_temporary_names_do_not_block_the_replace() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        // The old naming scheme was pid + attempt; an attacker who knows
        // the pid could pre-create all 1001 names and make the replace fail.
        for attempt in 0..=1000 {
            let name = format!(".xfs-sidecar-{}-{attempt}.tmp", std::process::id());
            fs::write(dir.path().join(name), b"placed").unwrap();
        }
        replace_file(&output, b"new", None)
            .expect("a pre-created predictable temp name must not block the replace");
        assert_eq!(fs::read(&output).unwrap(), b"new");
    }

    /// The directory is swapped as late as it can be: after everything but
    /// the check and the rename.
    #[cfg(unix)]
    #[test]
    fn a_directory_swapped_during_the_write_does_not_cost_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let (disk, out) = (dir.path().join("disk.img"), dir.path().join("out"));
        fs::write(&disk, b"the image").unwrap();
        fs::create_dir(&out).unwrap();
        let image = ImageFile::new(&disk).unwrap();
        let output = out.join("disk.img");
        let swap = |_: &mut File| {
            fs::rename(&out, dir.path().join("old"))?;
            std::os::unix::fs::symlink(dir.path(), &out)
        };
        replace_with(&output, swap, || image.refuse_to_replace(&output))
            .expect_err("the path names the image");
        assert_eq!(fs::read(&disk).unwrap(), b"the image");
    }

    /// The hold is what keeps the check true until the rename.
    #[cfg(windows)]
    #[test]
    fn a_directory_cannot_be_swapped_while_it_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let (out, old) = (dir.path().join("out"), dir.path().join("old"));
        fs::create_dir(&out).unwrap();
        let (_, held) = settle(&out.join("disk.img")).unwrap();
        assert!(held.is_some());
        fs::rename(&out, &old).expect_err("it is held");
        fs::remove_dir(&out).expect_err("it is held");
        drop(held);
        fs::rename(&out, &old).expect("it is not held");
    }

    #[cfg(unix)]
    #[test]
    fn an_earlier_file_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output");
        fs::write(&output, b"earlier").unwrap();
        fs::set_permissions(&output, fs::Permissions::from_mode(0o600)).unwrap();
        replace_file(&output, b"new", None).unwrap();
        let mode = fs::metadata(&output).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
