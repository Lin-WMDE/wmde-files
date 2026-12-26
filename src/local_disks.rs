// SPDX-License-Identifier: GPL-3.0-only

//! WMDE: the fixed local disks of the sidebar.
//!
//! GIO lists a mount of a fixed disk only under /media, /run/media or the home directory, or
//! when fstab marks it `x-gvfs-show`, so a second internal disk mounted at /data or /mnt/...
//! never reaches the mounters. These are read from the kernel's mount table instead, the way
//! Windows lists every fixed disk under This PC.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

/// A mounted filesystem of a fixed local disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDisk {
    /// The filesystem label, or the name of the mount point without one.
    pub name: String,
    pub mount_point: PathBuf,
}

/// One line of /proc/self/mountinfo, the fields used here and in `item::tree_totals`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mount {
    /// The directory of the filesystem mounted here: `/` for the whole filesystem, a
    /// subdirectory for a bind mount or a btrfs subvolume.
    root: PathBuf,
    pub(crate) mount_point: PathBuf,
    pub(crate) fs_type: String,
    source: PathBuf,
}

#[cfg(test)]
impl Mount {
    /// A whole filesystem of the type `fs_type` mounted at `mount_point`.
    pub(crate) fn at(mount_point: PathBuf, fs_type: &str) -> Self {
        Self {
            root: PathBuf::from("/"),
            mount_point,
            fs_type: fs_type.to_string(),
            source: PathBuf::from("none"),
        }
    }
}

/// Mount points of the system itself and everything under them: boot partitions, runtime and
/// pseudo filesystems (the live system's boot medium sits under /run), container storage.
const SERVICE_MOUNT_POINTS: &[&str] = &[
    "/boot",
    "/efi",
    "/run",
    "/proc",
    "/sys",
    "/dev",
    "/var/lib/docker",
    "/var/lib/containers",
    "/var/lib/flatpak",
    "/snap",
];

/// Block devices that never hold a user's disk: loop images (the live system's squashfs,
/// snaps), compressed RAM and RAM disks.
const SERVICE_DEVICES: &[&str] = &["/dev/loop", "/dev/zram", "/dev/ram"];

/// Everything mounted now, in the order it was mounted. Empty when the table cannot be read.
pub(crate) fn mounts() -> Vec<Mount> {
    match std::fs::read("/proc/self/mountinfo") {
        Ok(mountinfo) => parse_mountinfo(&mountinfo),
        Err(err) => {
            log::warn!("failed to read /proc/self/mountinfo: {err}");
            Vec::new()
        }
    }
}

/// The fixed local disks mounted now, sorted by mount point. `shown` are the mount points the
/// mounters already list; they are left to them.
pub fn scan(shown: &HashSet<PathBuf>) -> Vec<LocalDisk> {
    let mut skip = shown.clone();
    match std::fs::read("/etc/fstab") {
        Ok(fstab) => skip.extend(fstab_gvfs_marked(&fstab)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => log::warn!("failed to read /etc/fstab: {err}"),
    }
    let labels = labels();
    let mut disks: Vec<LocalDisk> = select(&mounts(), block_device, &skip)
        .into_iter()
        .map(|(mount_point, device)| LocalDisk {
            name: labels.get(&device).cloned().unwrap_or_else(|| {
                mount_point.file_name().map_or_else(
                    || mount_point.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                )
            }),
            mount_point,
        })
        .collect();
    disks.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
    disks
}

/// The mounts worth a sidebar row, with their device numbers. A mount is shown when its source
/// is a real block device other than the root filesystem's, its mount point is not a service
/// one, and neither fstab (`x-gvfs-hide`, `x-gvfs-show`) nor the mounters (`skip`) decide it.
/// A device mounted more than once gets one row: its whole filesystem rather than a subvolume
/// or a bind mount of a part of it.
fn select(
    mounts: &[Mount],
    device_of: impl Fn(&Path) -> Option<u64>,
    skip: &HashSet<PathBuf>,
) -> Vec<(PathBuf, u64)> {
    // A mount point mounted over again shows only its last mount.
    let last: HashMap<&Path, usize> = mounts
        .iter()
        .enumerate()
        .map(|(index, mount)| (mount.mount_point.as_path(), index))
        .collect();
    let root_device = last
        .get(Path::new("/"))
        .and_then(|&index| device_of(&mounts[index].source));
    let mut chosen: Vec<(usize, u64)> = Vec::new();
    for (index, mount) in mounts.iter().enumerate() {
        if last.get(mount.mount_point.as_path()) != Some(&index)
            || mount.mount_point == Path::new("/")
            || SERVICE_MOUNT_POINTS
                .iter()
                .any(|service| mount.mount_point.starts_with(service))
            || SERVICE_DEVICES.iter().any(|service| {
                mount
                    .source
                    .as_os_str()
                    .as_encoded_bytes()
                    .starts_with(service.as_bytes())
            })
            || skip.contains(&mount.mount_point)
        {
            continue;
        }
        let Some(device) = device_of(&mount.source) else {
            continue;
        };
        if Some(device) == root_device {
            continue;
        }
        match chosen
            .iter_mut()
            .find(|(_, chosen_device)| *chosen_device == device)
        {
            Some(entry) => {
                if mounts[entry.0].root != Path::new("/") && mount.root == Path::new("/") {
                    entry.0 = index;
                }
            }
            None => chosen.push((index, device)),
        }
    }
    chosen
        .into_iter()
        .map(|(index, device)| (mounts[index].mount_point.clone(), device))
        .collect()
}

/// The device number of a block device node, following symlinks such as /dev/disk/by-uuid/...
fn block_device(path: &Path) -> Option<u64> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    if !path.starts_with("/dev") {
        return None;
    }
    let metadata = std::fs::metadata(path).ok()?;
    metadata
        .file_type()
        .is_block_device()
        .then(|| metadata.rdev())
}

/// Filesystem labels by device number, from udev's /dev/disk/by-label.
fn labels() -> HashMap<u64, String> {
    let Ok(entries) = std::fs::read_dir("/dev/disk/by-label") else {
        return HashMap::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let device = block_device(&entry.path())?;
            Some((device, unescape_udev(entry.file_name().as_encoded_bytes())))
        })
        .collect()
}

fn parse_mountinfo(text: &[u8]) -> Vec<Mount> {
    text.split(|&byte| byte == b'\n')
        .filter_map(|line| {
            // The optional fields end with a lone "-"; the filesystem type and source follow.
            let separator = line.windows(3).position(|window| window == b" - ")?;
            let mut left = line[..separator].split(|&byte| byte == b' ');
            let root = left.nth(3)?;
            let mount_point = left.next()?;
            let mut right = line[separator + 3..].split(|&byte| byte == b' ');
            let fs_type = right.next()?;
            let source = right.next()?;
            Some(Mount {
                root: unescape_octal(root),
                mount_point: unescape_octal(mount_point),
                fs_type: String::from_utf8_lossy(fs_type).into_owned(),
                source: unescape_octal(source),
            })
        })
        .collect()
}

/// Mount points fstab hands to GIO: `x-gvfs-show` ones GIO lists itself, `x-gvfs-hide` ones
/// stay hidden. Matched as GIO does, anywhere in the options (`comment=x-gvfs-hide` too).
fn fstab_gvfs_marked(text: &[u8]) -> HashSet<PathBuf> {
    text.split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let mut fields = line
                .split(|&byte| byte == b' ' || byte == b'\t')
                .filter(|field| !field.is_empty());
            let source = fields.next()?;
            if source.starts_with(b"#") {
                return None;
            }
            let mount_point = fields.next()?;
            let _fstype = fields.next()?;
            let options = fields.next()?;
            let marked = [b"x-gvfs-hide".as_slice(), b"x-gvfs-show".as_slice()]
                .iter()
                .any(|mark| options.windows(mark.len()).any(|window| window == *mark));
            marked.then(|| unescape_octal(mount_point))
        })
        .collect()
}

/// mountinfo and fstab write a space, tab, newline or backslash in a path as `\NNN`, octal.
fn unescape_octal(field: &[u8]) -> PathBuf {
    let mut out = Vec::with_capacity(field.len());
    let mut index = 0;
    while index < field.len() {
        if field[index] == b'\\'
            && let Some(digits) = field.get(index + 1..index + 4)
            && digits.iter().all(|digit| (b'0'..=b'7').contains(digit))
        {
            let value = digits
                .iter()
                .fold(0u32, |value, digit| value * 8 + u32::from(digit - b'0'));
            if let Ok(byte) = u8::try_from(value) {
                out.push(byte);
                index += 4;
                continue;
            }
        }
        out.push(field[index]);
        index += 1;
    }
    PathBuf::from(OsString::from_vec(out))
}

/// udev writes an unsafe byte of a label, a space or a slash among them, as `\xHH`.
fn unescape_udev(name: &[u8]) -> String {
    let mut out = Vec::with_capacity(name.len());
    let mut index = 0;
    while index < name.len() {
        if name[index] == b'\\'
            && name.get(index + 1) == Some(&b'x')
            && let Some(hex) = name.get(index + 2..index + 4)
            && let Ok(hex) = std::str::from_utf8(hex)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            index += 4;
            continue;
        }
        out.push(name[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Device numbers of the sample block devices; anything else is not a block device.
    fn device_of(path: &Path) -> Option<u64> {
        match path.to_str()? {
            "/dev/sda2" | "/dev/mapper/root" => Some(1),
            "/dev/sda1" => Some(2),
            "/dev/sdb" => Some(3),
            "/dev/sdc1" => Some(4),
            "/dev/sdd1" => Some(5),
            "/dev/sr0" => Some(6),
            "/dev/loop0" => Some(7),
            "/dev/zram0" => Some(8),
            _ => None,
        }
    }

    fn shown(mountinfo: &str, skip: &[&str]) -> Vec<String> {
        let skip = skip.iter().map(PathBuf::from).collect();
        select(&parse_mountinfo(mountinfo.as_bytes()), device_of, &skip)
            .into_iter()
            .map(|(mount_point, _)| mount_point.display().to_string())
            .collect()
    }

    /// A btrfs root with subvolumes and a second disk: only the second disk is a row.
    #[test]
    fn btrfs_root_subvolumes_and_service_mounts_are_hidden() {
        let mountinfo = "\
22 1 0:21 /@ / rw,relatime shared:1 - btrfs /dev/sda2 rw,subvol=/@
23 22 0:22 /@home /home rw,relatime shared:2 - btrfs /dev/sda2 rw,subvol=/@home
24 22 0:23 /@log /var/log rw,relatime shared:3 - btrfs /dev/sda2 rw,subvol=/@log
25 22 0:24 /@snapshots /.snapshots rw,relatime shared:4 - btrfs /dev/sda2 rw,subvol=/@snapshots
26 22 8:1 / /boot rw,relatime shared:5 - vfat /dev/sda1 rw
27 22 0:25 / /tmp rw,nosuid shared:6 - tmpfs tmpfs rw
28 22 0:5 / /dev rw,nosuid shared:7 - devtmpfs devtmpfs rw
29 22 0:26 / /run rw,nosuid shared:8 - tmpfs tmpfs rw
30 22 8:16 / /data rw,relatime shared:9 - ext4 /dev/sdb rw
31 22 0:27 / /var/lib/docker/overlay2/abc/merged rw,relatime - overlay overlay rw
32 22 0:28 / /mnt/share rw,relatime - nfs4 server:/export rw
";
        assert_eq!(shown(mountinfo, &[]), ["/data"]);
    }

    /// The root on LVM or LUKS: other filesystems on the same device mapper node are hidden.
    #[test]
    fn root_device_matches_by_number() {
        let mountinfo = "\
22 1 254:0 / / rw,relatime - ext4 /dev/mapper/root rw
23 22 254:0 /srv /srv rw,relatime - ext4 /dev/sda2 rw
24 22 8:33 / /home rw,relatime - ext4 /dev/sdc1 rw
";
        assert_eq!(shown(mountinfo, &[]), ["/home"]);
    }

    /// A bind mount of a part of a disk gives way to the whole disk; a subvolume alone stays.
    #[test]
    fn one_row_per_device() {
        let mountinfo = "\
22 1 8:2 / / rw - ext4 /dev/sda2 rw
23 22 8:16 /projects /srv/projects rw - ext4 /dev/sdb rw
24 22 8:16 / /data rw - ext4 /dev/sdb rw
25 22 0:40 /@vms /mnt/vms rw - btrfs /dev/sdc1 rw,subvol=/@vms
26 22 0:41 /@iso /mnt/iso rw - btrfs /dev/sdc1 rw,subvol=/@iso
";
        assert_eq!(shown(mountinfo, &[]), ["/data", "/mnt/vms"]);
    }

    /// The live system: its overlay root, squashfs on loop and boot medium under /run.
    #[test]
    fn live_system_mounts_are_hidden() {
        let mountinfo = "\
22 1 0:30 / / rw - overlay airootfs rw,lowerdir=/run/archiso/airootfs
23 22 11:0 / /run/archiso/bootmnt ro - iso9660 /dev/sr0 ro
24 22 7:0 / /run/archiso/airootfs ro - squashfs /dev/loop0 ro
25 22 252:0 / /var/swapdisk rw - ext4 /dev/zram0 rw
26 22 8:49 / /mnt/usb\\040disk rw - ext4 /dev/sdd1 rw
";
        assert_eq!(shown(mountinfo, &[]), ["/mnt/usb disk"]);
    }

    /// GIO's own and fstab-marked mount points are left out; an overmounted point shows its
    /// last mount only.
    #[test]
    fn skipped_and_overmounted_points() {
        let mountinfo = "\
22 1 8:2 / / rw - ext4 /dev/sda2 rw
23 22 8:16 / /data rw - ext4 /dev/sdb rw
24 22 8:33 / /media/stick rw - ext4 /dev/sdc1 rw
25 22 0:50 / /data rw - tmpfs tmpfs rw
26 22 8:49 / /mnt/backup rw - ext4 /dev/sdd1 rw
";
        assert_eq!(shown(mountinfo, &["/media/stick"]), ["/mnt/backup"]);
        assert!(shown(mountinfo, &["/media/stick", "/mnt/backup"]).is_empty());
    }

    #[test]
    fn fstab_gvfs_marks() {
        let fstab = b"\
# <file system> <dir> <type> <options> <dump> <pass>
UUID=1 / btrfs rw,subvol=/@ 0 0
LABEL=qvirt-data /data ext4 defaults 0 2
/dev/sdc1\t/mnt/hidden\text4\tdefaults,x-gvfs-hide\t0 2
/dev/sdd1 /mnt/my\\040disk ext4 defaults,x-gvfs-show,x-gvfs-name=Disk 0 2
/dev/sde1 /mnt/old ext4 comment=x-gvfs-hide 0 2
#/dev/sdf1 /mnt/commented ext4 x-gvfs-hide 0 2
";
        let marked = fstab_gvfs_marked(fstab);
        let expected: HashSet<PathBuf> = ["/mnt/hidden", "/mnt/my disk", "/mnt/old"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(marked, expected);
    }

    #[test]
    fn escapes() {
        assert_eq!(
            unescape_octal(b"/mnt/a\\040b\\134c"),
            PathBuf::from("/mnt/a b\\c")
        );
        assert_eq!(unescape_octal(b"/mnt/a\\09"), PathBuf::from("/mnt/a\\09"));
        assert_eq!(unescape_octal(b"/mnt/end\\"), PathBuf::from("/mnt/end\\"));
        assert_eq!(unescape_udev(b"qvirt\\x20data"), "qvirt data");
        assert_eq!(unescape_udev(b"a\\x2fb"), "a/b");
        assert_eq!(unescape_udev("Диск".as_bytes()), "Диск");
        assert_eq!(unescape_udev(b"bad\\xZZ"), "bad\\xZZ");
    }
}
