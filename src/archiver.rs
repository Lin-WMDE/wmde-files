// SPDX-License-Identifier: GPL-3.0-only

//! WMDE: archives belong to wmde-archiver. Files offers the commands in its menu and starts
//! the archiver with the selection; it has no archive code of its own.

use std::path::PathBuf;
use std::process::Command;

use crate::spawn_detached::spawn_detached;

/// The types the menu offers "Extract" for: what wmde-archiver opens. The same list as
/// `MimeType=` in its `fun.wmde.Archiver.desktop`, aliases included, since an alias is what
/// the shared MIME database hands out for some names. The build fails when the two disagree
/// (`archiver_mime_check` in tools/build-packages.sh).
pub const MIME_TYPES: &[&str] = &[
    "application/gzip",
    "application/vnd.debian.binary-package",
    "application/vnd.ms-cab-compressed",
    "application/vnd.rar",
    "application/x-7z-compressed",
    "application/x-archive",
    "application/x-bzip",
    "application/x-bzip-compressed-tar",
    "application/x-bzip2",
    "application/x-bzip2-compressed-tar",
    "application/x-cd-image",
    "application/x-compress",
    "application/x-compressed-tar",
    "application/x-cpio",
    "application/x-gzip",
    "application/x-java-archive",
    "application/x-lha",
    "application/x-lz4",
    "application/x-lz4-compressed-tar",
    "application/x-lzip",
    "application/x-lzip-compressed-tar",
    "application/x-lzma",
    "application/x-lzma-compressed-tar",
    "application/x-rar",
    "application/x-rar-compressed",
    "application/x-rpm",
    "application/x-tar",
    "application/x-tarz",
    "application/x-xz",
    "application/x-xz-compressed-tar",
    "application/x-zip",
    "application/x-zip-compressed",
    "application/x-zstd-compressed-tar",
    "application/zip",
    "application/zstd",
];

/// Starts `wmde-archiver <mode> -- <paths>`; see its command line in wmde-archiver's
/// `src/cli.rs`.
pub fn spawn(mode: &str, paths: impl IntoIterator<Item = PathBuf>) {
    let paths: Vec<PathBuf> = paths.into_iter().collect();
    if paths.is_empty() {
        return;
    }
    let mut command = Command::new("wmde-archiver");
    command.arg(mode).arg("--").args(&paths);
    if let Err(err) = spawn_detached(&mut command) {
        log::warn!("failed to start wmde-archiver {mode}: {err}");
    }
}
