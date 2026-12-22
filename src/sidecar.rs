//! Keeps `--scratch-sidecar` away from the disk being mounted (#50).
//!
//! Nothing here depends on the filesystem or on the overlay.

use anyhow::{bail, Context, Result};
use std::io::ErrorKind;
use std::path::Path;

/// Refuse a sidecar path that is `disk`, or that is a device.
///
/// The dismount replaces whatever is at the sidecar path, so this is to be
/// called before anything is mounted. Files are compared by identity (volume
/// and file index on Windows, device and inode elsewhere), so the spelling of
/// the paths and the links in them do not matter.
///
/// A device is refused whichever disk is mounted: a partition and the disk it
/// is on have different names and identities, and share their bytes.
///
/// Whatever exists and cannot be told apart from the disk is refused.
pub fn refuse_the_disk(disk: &Path, sidecar: &Path) -> Result<()> {
    match std::fs::metadata(sidecar) {
        // The dismount will create it, so it is no file that exists now.
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        // Windows has no metadata for a raw device, and answers with an error.
        Err(e) => {
            return Err(e).with_context(|| {
                format!(
                    "--scratch-sidecar {} is not a file that can be replaced; \
                     nothing was mounted",
                    sidecar.display()
                )
            })
        }
        Ok(found) if !found.is_file() => bail!(
            "--scratch-sidecar {} is not a regular file; nothing was mounted",
            sidecar.display()
        ),
        Ok(_) => {}
    }
    // The sidecar is a regular file, and a device is not one.
    if is_device(disk) {
        return Ok(());
    }
    match same_file::is_same_file(disk, sidecar) {
        Ok(false) => Ok(()),
        Ok(true) => bail!(
            "--scratch-sidecar {} is the disk being mounted, and the dismount \
             would overwrite it; nothing was mounted",
            sidecar.display()
        ),
        // A disk that is not there is reported by whoever opens it.
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| {
            format!(
                "--scratch-sidecar {} cannot be told apart from the disk {}; \
                 nothing was mounted",
                sidecar.display(),
                disk.display()
            )
        }),
    }
}

#[cfg(not(windows))]
pub(crate) fn is_device(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|found| !found.is_file())
}

/// `\\.\PhysicalDrive1`, `\\.\X:` or `\\?\Volume{...}`: a device namespace
/// path with nothing after the device. `\\.\C:\disk.img` is a file.
#[cfg(windows)]
pub(crate) fn is_device(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    text.strip_prefix(r"\\.\")
        .or_else(|| text.strip_prefix(r"\\?\"))
        .is_some_and(|device| !device.is_empty() && !device.contains('\\'))
}
