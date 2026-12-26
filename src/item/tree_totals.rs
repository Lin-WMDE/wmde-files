// SPDX-License-Identifier: GPL-3.0-only

//! WMDE: one walk over files and folders that measures all of it: the details pane takes the
//! size from it, the properties window the rest as well.

use rustc_hash::{FxHashMap, FxHashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::{fs, io};

use super::FsKind;
use crate::local_disks::{self, Mount};
use crate::operation::{Controller, OperationError};

/// Filesystems the kernel makes up. Their files take no space, whatever length they claim:
/// /proc/kcore alone claims 128 TB. They are not entered on the way, and a root on one of them
/// adds its files without their size.
const SERVICE_FILESYSTEMS: &[&str] = &[
    "binder",
    "binfmt_misc",
    "bpf",
    "cgroup",
    "cgroup2",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "fusectl",
    "hugetlbfs",
    "mqueue",
    "nfsd",
    "proc",
    "pstore",
    "resctrl",
    "rpc_pipefs",
    "securityfs",
    "selinuxfs",
    "smackfs",
    "sysfs",
    "tracefs",
];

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
/// A root inside another one is part of it and is not counted twice. Of the filesystems mounted
/// under a root, those `is_left_out` names are not entered. `on_progress` gets the sums after
/// every entry. Stops with an error once `controller` is cancelled.
pub async fn tree_totals(
    roots: &[PathBuf],
    controller: &Controller,
    on_progress: impl FnMut(&TreeTotals),
) -> Result<TreeTotals, OperationError> {
    totals_with_mounts(&local_disks::mounts(), roots, controller, on_progress).await
}

async fn totals_with_mounts(
    mounts: &[Mount],
    roots: &[PathBuf],
    controller: &Controller,
    mut on_progress: impl FnMut(&TreeTotals),
) -> Result<TreeTotals, OperationError> {
    let mut totals = TreeTotals::default();
    let mut linked = FxHashSet::default();

    for root in outermost(roots) {
        // Mount points are known by their real paths. A link that leads nowhere has none and is
        // counted as itself.
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let sizeless_dev = is_on_service_filesystem(mounts, &root)
            .then(|| fs::symlink_metadata(&root).ok())
            .flatten()
            .map(|metadata| metadata.dev());
        for found in Walk::new(root, mounts) {
            controller
                .check()
                .await
                .map_err(|s| OperationError::from_state(s, controller))?;

            match found {
                Ok(Found::LeftOut) => totals.dirs += 1,
                Ok(Found::Entry(metadata)) => {
                    if metadata.is_dir() {
                        totals.dirs += 1;
                    } else {
                        totals.files += 1;
                    }
                    if metadata.is_file() && Some(metadata.dev()) != sizeless_dev {
                        totals.size += metadata.len();
                    }

                    let first_link = metadata.is_dir()
                        || metadata.nlink() < 2
                        || linked.insert((metadata.dev(), metadata.ino()));
                    if first_link {
                        // `st_blocks` is in units of 512 bytes whatever the filesystem.
                        totals.disk += metadata.blocks() * 512;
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

/// What the walk meets.
enum Found {
    Entry(fs::Metadata),
    /// A folder with a filesystem mounted on it that is not to be entered.
    LeftOut,
}

/// A folder and everything under it, one entry at a time.
///
/// Not `WalkDir`: that one opens a folder before it gives it out, and opening the mount point
/// of a server that is gone already waits for it.
struct Walk {
    start: Option<PathBuf>,
    /// The folder being read.
    reading: Option<fs::ReadDir>,
    /// Folders met and not read yet.
    ahead: Vec<PathBuf>,
    left_out: FxHashSet<PathBuf>,
}

impl Walk {
    fn new(root: PathBuf, mounts: &[Mount]) -> Self {
        Self {
            left_out: left_out(mounts, &root),
            start: Some(root),
            reading: None,
            ahead: Vec::new(),
        }
    }

    fn enter(&mut self, entry: &fs::DirEntry) -> io::Result<Found> {
        // The directory being read knows the type, so that a mount point is not touched.
        if entry.file_type()?.is_dir() {
            let path = entry.path();
            if self.left_out.contains(&path) {
                return Ok(Found::LeftOut);
            }
            self.ahead.push(path);
        }
        entry.metadata().map(Found::Entry)
    }
}

impl Iterator for Walk {
    type Item = io::Result<Found>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(start) = self.start.take() {
            let metadata = fs::symlink_metadata(&start);
            if metadata.as_ref().is_ok_and(fs::Metadata::is_dir) {
                self.ahead.push(start);
            }
            return Some(metadata.map(Found::Entry));
        }
        loop {
            if let Some(reading) = &mut self.reading {
                match reading.next() {
                    Some(Ok(entry)) => return Some(self.enter(&entry)),
                    Some(Err(err)) => return Some(Err(err)),
                    None => self.reading = None,
                }
            }
            match fs::read_dir(self.ahead.pop()?) {
                Ok(reading) => self.reading = Some(reading),
                Err(err) => return Some(Err(err)),
            }
        }
    }
}

fn is_on_service_filesystem(mounts: &[Mount], path: &Path) -> bool {
    mounts
        .iter()
        .filter(|mount| path.starts_with(&mount.mount_point))
        // The innermost one, and of several on one mount point the last.
        .max_by_key(|mount| mount.mount_point.components().count())
        .is_some_and(|mount| SERVICE_FILESYSTEMS.contains(&mount.fs_type.as_str()))
}

/// The mount points under `root` that are not to be entered.
fn left_out(mounts: &[Mount], root: &Path) -> FxHashSet<PathBuf> {
    // A mount point mounted over again shows only its last mount.
    let last: FxHashMap<&Path, &str> = mounts
        .iter()
        .map(|mount| (mount.mount_point.as_path(), mount.fs_type.as_str()))
        .collect();
    last.into_iter()
        .filter(|(mount_point, fs_type)| {
            mount_point.starts_with(root) && *mount_point != root && is_left_out(fs_type)
        })
        .map(|(mount_point, _)| mount_point.to_path_buf())
        .collect()
}

/// Whether the count passes by a filesystem of this type mounted somewhere under its root.
/// Everything else is entered: disks, btrfs subvolumes, tmpfs.
fn is_left_out(fs_type: &str) -> bool {
    SERVICE_FILESYSTEMS.contains(&fs_type)
        // Nothing is mounted there until somebody looks inside.
        || fs_type == "autofs"
        // The document portal shows files that lie elsewhere.
        || fs_type == "fuse.portal"
        // The size of a network folder is not counted on its own either, and its server may
        // never answer.
        || FsKind::of_type(fs_type) != FsKind::Local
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
    use std::os::unix::fs::symlink;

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
    async fn a_link_that_leads_nowhere_is_counted_as_itself() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        symlink(dir.path().join("missing"), &link).unwrap();

        let totals = totals_of(&[link]).await;

        assert_eq!((totals.files, totals.size, totals.unreadable), (1, 0, 0));
    }

    /// `mounted` are folders under `dir` with the types of the filesystems mounted there.
    async fn totals_with(root: &Path, dir: &Path, mounted: &[(&str, &str)]) -> TreeTotals {
        let dir = dir.canonicalize().unwrap();
        let mounts: Vec<Mount> = [("/", "btrfs")]
            .iter()
            .chain(mounted)
            .map(|(path, fs_type)| Mount::at(dir.join(path), fs_type))
            .collect();
        totals_with_mounts(
            &mounts,
            &[root.to_path_buf()],
            &Controller::default(),
            |_| {},
        )
        .await
        .expect("nothing cancels the walk")
    }

    #[tokio::test]
    async fn disks_mounted_inside_are_counted_and_made_up_ones_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let mounted = [
            // Counted, by a file of a length of its own each.
            ("root/home", "btrfs"),
            ("root/disk", "ext4"),
            ("root/stick", "vfat"),
            ("root/windows", "fuseblk"),
            ("root/tmp", "tmpfs"),
            // Not counted.
            ("root/proc", "proc"),
            ("root/sys", "sysfs"),
            ("root/dev", "devtmpfs"),
            ("root/run/user/gvfs", "fuse.gvfsd-fuse"),
            ("root/run/user/doc", "fuse.portal"),
            ("root/nas", "nfs4"),
            ("root/share", "cifs"),
            ("root/server", "fuse.sshfs"),
            ("root/later", "autofs"),
        ];
        for (index, (path, _)) in mounted.iter().enumerate() {
            let path = dir.path().join(path);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("file"), vec![1; 1 << index]).unwrap();
        }
        let root = dir.path().join("root");

        let totals = totals_with(&root, dir.path(), &mounted).await;

        assert_eq!(totals.size, 0b11111);
        assert_eq!(totals.files, 5);
        // The mount points are there to be seen, so all of them count as folders.
        assert_eq!(totals.dirs, 1 + 14 + 2);
        assert_eq!(totals.unreadable, 0);

        // The same through a link: the mount table knows only the real paths.
        let link = dir.path().join("link");
        symlink(&root, &link).unwrap();
        assert_eq!(totals_with(&link, dir.path(), &mounted).await, totals);
    }

    /// A look inside is what waits for a server that is gone.
    #[tokio::test]
    async fn what_is_not_counted_is_not_opened() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        fs::create_dir(&share).unwrap();
        fs::set_permissions(&share, fs::Permissions::from_mode(0o000)).unwrap();
        let root_user = fs::read_dir(&share).is_ok();

        let left_out = totals_with(dir.path(), dir.path(), &[("share", "cifs")]).await;
        let entered = totals_with(dir.path(), dir.path(), &[]).await;
        // For the temporary folder to be deleted.
        fs::set_permissions(&share, fs::Permissions::from_mode(0o700)).unwrap();

        assert_eq!((left_out.dirs, left_out.unreadable), (2, 0));
        assert_eq!(
            (entered.dirs, entered.unreadable),
            (2, u64::from(!root_user))
        );
    }

    #[tokio::test]
    async fn the_last_mount_on_a_folder_decides() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("boot")).unwrap();
        fs::write(dir.path().join("boot/file"), vec![1; 10]).unwrap();
        // systemd puts the disk over its own automount.
        let mounted = [("boot", "autofs"), ("boot", "vfat")];

        let totals = totals_with(dir.path(), dir.path(), &mounted).await;

        assert_eq!(totals.size, 10);
    }

    /// Chosen by itself, such a folder shows what it holds, but not the length it claims.
    #[tokio::test]
    async fn a_root_on_a_service_filesystem_has_no_size() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("proc/1")).unwrap();
        fs::write(dir.path().join("proc/kcore"), vec![1; 10]).unwrap();
        fs::write(dir.path().join("proc/1/status"), vec![1; 10]).unwrap();
        let mounted = [("proc", "proc")];

        let proc = totals_with(&dir.path().join("proc"), dir.path(), &mounted).await;
        let inside = totals_with(&dir.path().join("proc/1"), dir.path(), &mounted).await;

        assert_eq!((proc.size, proc.files, proc.dirs), (0, 2, 2));
        assert_eq!((inside.size, inside.files, inside.dirs), (0, 1, 1));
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
