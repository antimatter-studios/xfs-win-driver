//! The files a mount has open, by the path each is at now.
//!
//! A handle belongs to its file, not to the name it was opened by, but the
//! overlay and the image are both looked up by path. So a rename has to tell
//! every handle at or below the old path where its file went (#74).
//!
//! Outside the WinFsp adapter so that it is tested on every host.

use std::sync::{Arc, Mutex, Weak};

use crate::overlay::{is_beneath, normalize_path};

/// One open handle's file: its path, and what the image has there, `None`
/// when only the overlay has it.
#[derive(Debug)]
pub struct OpenFile<T> {
    at: Mutex<(String, Option<T>)>,
}

impl<T: Clone> OpenFile<T> {
    /// Where the file is now.
    pub fn path(&self) -> String {
        self.at.lock().unwrap().0.clone()
    }

    /// What the image has at [`Self::path`].
    pub fn underlay(&self) -> Option<T> {
        self.at.lock().unwrap().1.clone()
    }
}

/// Every open handle of a mount. A handle leaves when its `Arc` is dropped.
#[derive(Debug)]
pub struct OpenFiles<T> {
    files: Mutex<Vec<Weak<OpenFile<T>>>>,
}

impl<T> Default for OpenFiles<T> {
    fn default() -> Self {
        Self {
            files: Mutex::new(Vec::new()),
        }
    }
}

impl<T: Clone> OpenFiles<T> {
    /// A new handle on the file at `path`.
    pub fn open(&self, path: String, underlay: Option<T>) -> Arc<OpenFile<T>> {
        let file = Arc::new(OpenFile {
            at: Mutex::new((path, underlay)),
        });
        let mut files = self.files.lock().unwrap();
        files.retain(|f| f.strong_count() > 0);
        files.push(Arc::downgrade(&file));
        file
    }

    /// `from` has been renamed to `to`: every handle on it, or on anything
    /// beneath it, follows.
    ///
    /// A rename stages all it moves in the overlay, so what the image has at
    /// the old path no longer describes the file and is dropped.
    pub fn renamed(&self, from: &str, to: &str) {
        let (from, to) = (normalize_path(from), normalize_path(to));
        if from == to {
            return;
        }
        for file in self.files.lock().unwrap().iter().filter_map(Weak::upgrade) {
            let mut at = file.at.lock().unwrap();
            let path = normalize_path(&at.0);
            if path == from || is_beneath(&path, &from) {
                *at = (format!("{to}{}", &path[from.len()..]), None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_handle_on_a_renamed_file_follows_it() {
        let open = OpenFiles::default();
        let first = open.open("/a.txt".into(), Some(1));
        let second = open.open("/a.txt".into(), Some(1));
        open.renamed("/a.txt", "/dir/b.txt");
        for file in [&first, &second] {
            assert_eq!(file.path(), "/dir/b.txt");
            assert_eq!(file.underlay(), None);
        }
        open.renamed("/dir/b.txt", "/c.txt");
        assert_eq!(first.path(), "/c.txt");
    }

    #[test]
    fn a_handle_below_a_renamed_directory_follows_it() {
        let open = OpenFiles::default();
        let dir = open.open("/dir".into(), Some(1));
        let file = open.open("/dir/nested/one.txt".into(), Some(2));
        open.renamed("/dir", "/new");
        assert_eq!(dir.path(), "/new");
        assert_eq!(file.path(), "/new/nested/one.txt");
    }

    #[test]
    fn a_handle_elsewhere_stays() {
        let open = OpenFiles::default();
        let same_start = open.open("/dir2/one.txt".into(), Some(1));
        let above = open.open("/".into(), Some(2));
        open.renamed("/dir", "/new");
        assert_eq!(same_start.path(), "/dir2/one.txt");
        assert_eq!(same_start.underlay(), Some(1));
        assert_eq!(above.path(), "/");
        assert_eq!(above.underlay(), Some(2));
    }

    #[test]
    fn a_rename_to_the_same_path_changes_nothing() {
        let open = OpenFiles::default();
        let file = open.open("/a.txt".into(), Some(1));
        open.renamed("/a.txt", "/a.txt");
        assert_eq!(file.path(), "/a.txt");
        assert_eq!(file.underlay(), Some(1));
    }

    #[test]
    fn a_closed_handle_is_forgotten() {
        let open = OpenFiles::default();
        drop(open.open("/a.txt".into(), Some(1)));
        let _kept = open.open("/b.txt".into(), Some(2));
        assert_eq!(open.files.lock().unwrap().len(), 1);
    }
}
