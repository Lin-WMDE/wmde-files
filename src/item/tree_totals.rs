// SPDX-License-Identifier: GPL-3.0-only

//! WMDE: one walk over files and folders that measures all of it: the details pane takes the
//! size from it, the properties window the rest as well.

use rustc_hash::FxHashSet;
use std::path::{Path, PathBuf};
use std::{fs, io};
use walkdir::WalkDir;

use crate::operation::{Controller, OperationError};

/// What a walk over files and folders adds up to. The places it started from are counted too.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TreeTotals {
    /// Length of the regular files. A file with several hard links counts by every link, as it
    /// would when copied.
    pub size: u64,
    /// Space allotted on the disk to everything met, folders and links included. A file with
    /// several hard links counts once, as in `du`.
    pub disk: u64,
    /// Everything that is not a folder.
    pub files: u64,
    pub dirs: u64,
    /// Entries that could not be read, so that nothing under them is in the sums.
    pub unreadable: u64,
}

/// Measures `roots` and everything under them. Links met on the way are not followed; a root
/// that is itself a link stands for what it leads to, as its item in the list does.
///
/// A root inside another one is part of it and is not counted twice. `on_progress` gets the
/// sums after every entry. Stops with an error once `controller` is cancelled.
pub async fn tree_totals(
    roots: &[PathBuf],
    controller: &Controller,
    mut on_progress: impl FnMut(&TreeTotals),
) -> Result<TreeTotals, OperationError> {
    let mut totals = TreeTotals::default();
    let mut linked = FxHashSet::default();

    for root in outermost(roots) {
        for entry_res in WalkDir::new(root) {
            controller
                .check()
                .await
                .map_err(|s| OperationError::from_state(s, controller))?;

            let metadata_res = entry_res
                .and_then(|entry| {
                    if entry.depth() == 0 {
                        // A link that leads nowhere is counted as itself.
                        Ok(fs::metadata(root).or_else(|_| fs::symlink_metadata(root)))
                    } else {
                        entry.metadata().map(Ok)
                    }
                })
                .map_err(io::Error::from)
                .flatten();
            match metadata_res {
                Ok(metadata) => {
                    if metadata.is_dir() {
                        totals.dirs += 1;
                    } else {
                        totals.files += 1;
                    }
                    if metadata.is_file() {
                        totals.size += metadata.len();
                    }

                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt;
                        let first_link = metadata.is_dir()
                            || metadata.nlink() < 2
                            || linked.insert((metadata.dev(), metadata.ino()));
                        if first_link {
                            // `st_blocks` is in units of 512 bytes whatever the filesystem.
                            totals.disk += metadata.blocks() * 512;
                        }
                    }
                }
                Err(err) => {
                    log::debug!("not counted: {err}");
                    totals.unreadable += 1;
                }
            }
            on_progress(&totals);

            // Yield in case this process takes a while.
            tokio::task::yield_now().await;
        }
    }
    Ok(totals)
}

/// `paths` without the ones that lie inside another of them.
fn outermost(paths: &[PathBuf]) -> Vec<&Path> {
    let mut sorted: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    // Paths compare by component, so what is inside a folder comes right after it.
    sorted.sort_unstable();
    let mut kept: Vec<&Path> = Vec::with_capacity(sorted.len());
    for path in sorted {
        if !kept.last().is_some_and(|last| path.starts_with(last)) {
            kept.push(path);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, symlink};

    async fn totals_of(roots: &[PathBuf]) -> TreeTotals {
        tree_totals(roots, &Controller::default(), |_| {})
            .await
            .expect("nothing cancels the walk")
    }

    fn disk_of(path: &Path) -> u64 {
        fs::symlink_metadata(path).unwrap().blocks() * 512
    }

    #[tokio::test]
    async fn counts_everything_nested() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("one"), vec![1; 10]).unwrap();
        fs::write(root.join("a/two"), vec![2; 5000]).unwrap();
        fs::write(root.join("a/b/.three"), vec![3; 100_000]).unwrap();

        let totals = totals_of(&[root.clone()]).await;

        assert_eq!(totals.size, 105_010);
        assert_eq!(totals.files, 3);
        assert_eq!(totals.dirs, 3, "the root is counted with the two inside it");
        assert_eq!(totals.unreadable, 0);
        let disk = ["", "one", "a", "a/two", "a/b", "a/b/.three"]
            .iter()
            .map(|name| disk_of(&root.join(name)))
            .sum::<u64>();
        assert_eq!(totals.disk, disk);
    }

    #[tokio::test]
    async fn a_hard_link_takes_disk_space_once() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fs::write(first.join("file"), vec![1; 50_000]).unwrap();
        fs::hard_link(first.join("file"), first.join("link")).unwrap();
        fs::hard_link(first.join("file"), second.join("link")).unwrap();

        // Also across the places the walk starts from.
        let totals = totals_of(&[first.clone(), second.clone()]).await;

        assert_eq!(totals.files, 3);
        assert_eq!(totals.size, 150_000);
        assert_eq!(
            totals.disk,
            disk_of(&first) + disk_of(&second) + disk_of(&first.join("file"))
        );
    }

    #[tokio::test]
    async fn a_symlink_is_counted_and_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (root, outside) = (dir.path().join("root"), dir.path().join("outside"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("big"), vec![1; 50_000]).unwrap();
        symlink(&outside, root.join("folder")).unwrap();
        symlink(outside.join("big"), root.join("file")).unwrap();
        symlink(&root, root.join("loop")).unwrap();

        let totals = totals_of(&[root.clone()]).await;

        assert_eq!((totals.files, totals.dirs), (3, 1));
        assert_eq!(totals.size, 0);
    }

    #[tokio::test]
    async fn a_root_that_is_a_link_stands_for_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, link) = (dir.path().join("folder"), dir.path().join("link"));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("file"), vec![1; 5000]).unwrap();
        symlink(&folder, &link).unwrap();

        assert_eq!(totals_of(&[link]).await, totals_of(&[folder]).await);
    }

    #[tokio::test]
    async fn a_root_inside_another_is_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/file"), vec![1; 10]).unwrap();
        // Not inside `root`, though the text of its path begins the same.
        let neighbour = dir.path().join("root-2");
        fs::write(&neighbour, vec![1; 7]).unwrap();

        let totals =
            totals_of(&[root.join("a/file"), neighbour, root.clone(), root.join("a")]).await;

        assert_eq!((totals.files, totals.dirs), (2, 2));
        assert_eq!(totals.size, 17);
    }

    #[tokio::test]
    async fn what_cannot_be_read_is_reported() {
        let dir = tempfile::tempdir().unwrap();

        let totals = totals_of(&[dir.path().join("missing")]).await;

        assert_eq!(
            totals,
            TreeTotals {
                unreadable: 1,
                ..Default::default()
            }
        );
    }

    #[tokio::test]
    async fn cancelling_stops_the_walk() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..100 {
            fs::write(dir.path().join(i.to_string()), "x").unwrap();
        }
        let controller = Controller::default();
        let mut entries = 0;

        let result = tree_totals(&[dir.path().to_path_buf()], &controller, |_| {
            entries += 1;
            if entries == 10 {
                controller.cancel();
            }
        })
        .await;

        assert!(result.is_err());
        assert_eq!(entries, 10, "not one entry is read after the cancel");
    }

    /// What closing the window does: the walk holds a clone, the window the original.
    #[tokio::test]
    async fn dropping_the_owner_stops_the_walk() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..100 {
            fs::write(dir.path().join(i.to_string()), "x").unwrap();
        }
        let owner = Controller::default();
        let clone = owner.clone();
        let mut owner = Some(owner);
        let mut entries = 0;

        let result = tree_totals(&[dir.path().to_path_buf()], &clone, |_| {
            entries += 1;
            if entries == 10 {
                owner = None;
            }
        })
        .await;

        assert!(result.is_err());
        assert_eq!(entries, 10);
    }
}
