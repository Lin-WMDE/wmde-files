// SPDX-License-Identifier: GPL-3.0-only

//! WMDE: renaming that never takes the place of another file. Plain `rename()` does: a file
//! already called by the new name is gone without a question.

use std::path::Path;
use std::{fs, io};

use crate::fl;

/// Why the file or folder `from` cannot be called `name`, or `None` when it can. The name it
/// already has is fine.
pub fn rename_problem(from: &Path, name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." {
        return Some(fl!("name-invalid", filename = name));
    }
    if name.contains('/') {
        return Some(fl!("name-no-slashes"));
    }
    let to = from.with_file_name(name);
    name_taken(from, &to).then(|| name_taken_text(&to))
}

/// Renames `from` to `to` unless that name is in use, which is an error of the kind
/// `AlreadyExists`.
pub(super) fn rename_to_free_name(from: &Path, to: &Path) -> io::Result<()> {
    // The kernel checks the name and takes it in one step, so nothing can appear in between.
    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let c_from = CString::new(from.as_os_str().as_bytes())?;
        let c_to = CString::new(to.as_os_str().as_bytes())?;
        // SAFETY: both are NUL terminated strings that outlive the call.
        let result = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                c_from.as_ptr(),
                libc::AT_FDCWD,
                c_to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if result == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            // Either the name is taken or only its case changes, or the filesystem cannot do
            // it in one step. The checks below tell which.
            Some(libc::EEXIST | libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) => (),
            _ => return Err(err),
        }
    }

    if name_taken(from, to) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    if from != to && fs::symlink_metadata(to).is_ok() {
        return change_case(from, to);
    }
    fs::rename(from, to)
}

/// Renames `from` to `to` when only the case of letters differs and both lead to one entry. On
/// FAT the kernel takes the two for one name, reports success and changes nothing, so the entry
/// goes through a third name.
fn change_case(from: &Path, to: &Path) -> io::Result<()> {
    let mut number = 1;
    let between = loop {
        // Close to the real name: this is what the file is left with if the disk goes away here.
        let mut name = to.file_name().unwrap_or_default().to_owned();
        name.push(format!(".{number}"));
        let between = to.with_file_name(name);
        match rename_to_free_name(from, &between) {
            Ok(()) => break between,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && number < 100 => number += 1,
            Err(err) => return Err(err),
        }
    };
    rename_to_free_name(&between, to).inspect_err(|_| {
        if let Err(err) = rename_to_free_name(&between, from) {
            log::error!(
                "failed to rename {} back to {}: {err}",
                between.display(),
                from.display()
            );
        }
    })
}

/// What a failed rename to `to` is told as.
pub(super) fn rename_error_text(err: &io::Error, to: &Path) -> String {
    if err.kind() == io::ErrorKind::AlreadyExists {
        name_taken_text(to)
    } else {
        io_error_text(err)
    }
}

/// An IO error the way a person reads it: the system's own words are English.
pub(super) fn io_error_text(err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::PermissionDenied => fl!("error-permission-denied"),
        io::ErrorKind::ReadOnlyFilesystem => fl!("error-read-only-filesystem"),
        io::ErrorKind::NotFound => fl!("error-not-found"),
        io::ErrorKind::InvalidFilename => fl!("error-name-too-long"),
        _ => err.to_string(),
    }
}

/// Whether something other than `from` itself is already called `to`. A link that leads
/// nowhere is something too.
fn name_taken(from: &Path, to: &Path) -> bool {
    fs::symlink_metadata(to).is_ok() && !same_but_for_case(from, to)
}

fn name_taken_text(to: &Path) -> String {
    if to.is_dir() {
        fl!("folder-already-exists")
    } else {
        fl!("file-already-exists")
    }
}

/// Whether both names lead to one entry, as `a` and `A` do on a filesystem that ignores the
/// case of letters. Changing the case of a name there is not taking another's.
fn same_but_for_case(from: &Path, to: &Path) -> bool {
    let lower = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
    };
    if from.parent() != to.parent() || lower(from) != lower(to) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (fs::symlink_metadata(from), fs::symlink_metadata(to)) {
            (Ok(from), Ok(to)) => (from.dev(), from.ino()) == (to.dev(), to.ino()),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        from == to
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_free_name_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        fs::write(&from, "text").unwrap();

        assert_eq!(rename_problem(&from, "to"), None);
        rename_to_free_name(&from, &to).unwrap();

        assert!(!from.exists());
        assert_eq!(fs::read_to_string(&to).unwrap(), "text");
    }

    #[test]
    fn a_name_in_use_is_an_error_and_nothing_is_lost() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fs::write(&from, "mine").unwrap();
        fs::write(dir.path().join("file"), "other").unwrap();
        symlink("nowhere", dir.path().join("link")).unwrap();

        for name in ["file", "link"] {
            let to = dir.path().join(name);
            let err = rename_to_free_name(&from, &to).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{name}");
            assert_eq!(
                rename_problem(&from, name),
                Some(rename_error_text(&err, &to)),
                "{name}"
            );
        }

        assert_eq!(fs::read_to_string(&from).unwrap(), "mine");
        assert_eq!(
            fs::read_to_string(dir.path().join("file")).unwrap(),
            "other"
        );
        assert!(fs::symlink_metadata(dir.path().join("link")).is_ok());
    }

    /// `rename()` puts a folder in the place of an empty one.
    #[test]
    fn an_empty_folder_keeps_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        fs::create_dir(&from).unwrap();
        fs::create_dir(&to).unwrap();

        let err = rename_to_free_name(&from, &to).unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(rename_error_text(&err, &to), fl!("folder-already-exists"));
        assert!(from.exists());
    }

    #[test]
    fn the_same_name_is_no_problem() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fs::write(&from, "text").unwrap();

        assert_eq!(rename_problem(&from, "from"), None);
        rename_to_free_name(&from, &from).unwrap();

        assert_eq!(fs::read_to_string(&from).unwrap(), "text");
    }

    /// Here case matters, so the two names are two files.
    #[test]
    fn a_name_of_another_case_can_be_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("name"), dir.path().join("Name"));
        fs::write(&from, "small").unwrap();
        fs::write(&to, "capital").unwrap();

        assert!(rename_to_free_name(&from, &to).is_err());

        assert_eq!(fs::read_to_string(&to).unwrap(), "capital");
    }

    /// Two hard links of one file look like one entry of a filesystem that ignores case. The
    /// second name is still in use, and both files stay as they were.
    #[test]
    fn a_hard_link_of_another_case_keeps_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("name"), dir.path().join("Name"));
        fs::write(&from, "text").unwrap();
        fs::hard_link(&from, &to).unwrap();

        let err = rename_to_free_name(&from, &to).unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(from.exists() && to.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn the_case_changes_through_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("name"), dir.path().join("Name"));
        fs::write(&from, "text").unwrap();
        fs::write(dir.path().join("Name.1"), "other").unwrap();

        change_case(&from, &to).unwrap();

        assert!(!from.exists());
        assert_eq!(fs::read_to_string(&to).unwrap(), "text");
        assert_eq!(
            fs::read_to_string(dir.path().join("Name.1")).unwrap(),
            "other"
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn names_that_are_not_names_are_refused() {
        let from = Path::new("/nowhere/from");
        for name in ["", ".", "..", "a/b"] {
            assert!(rename_problem(from, name).is_some(), "{name:?}");
        }
        assert_eq!(rename_problem(from, ".hidden"), None);
    }
}
