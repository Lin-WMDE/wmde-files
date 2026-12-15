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

/// What a drag out of a wmde-archiver window offers first: the window's unique name on the
/// session bus and a token, each on a line. A contract with `src/drag.rs` there.
pub const DRAG_MIME: &str = "application/x-wmde-archiver-extract";

/// A drag out of an archive window: the window and which drag it is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Extract {
    pub bus: String,
    pub token: u64,
}

impl Extract {
    pub fn parse(data: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(data).ok()?;
        let mut lines = text.lines();
        let bus = lines.next()?.trim();
        let token = lines.next()?.trim().parse().ok()?;
        (!bus.is_empty()).then(|| Extract {
            bus: bus.to_owned(),
            token,
        })
    }
}

/// Asks the archive window the drag came from to unpack it into `folder`. The window does
/// the rest: its progress window, its questions; nothing is copied here.
#[cfg(feature = "archiver")]
pub async fn extract_to(request: Extract, folder: PathBuf) {
    if let Err(err) = call(&request, &folder).await {
        log::warn!("wmde-archiver {} did not take the drop into {}: {err}", request.bus, folder.display());
    }
}

#[cfg(feature = "archiver")]
async fn call(request: &Extract, folder: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    // The interface takes a string: a folder whose name is not UTF-8 cannot be named to it.
    let folder = folder.to_str().ok_or("the folder name is not UTF-8")?;
    let connection = zbus::Connection::session().await?;
    connection
        .call_method(
            Some(request.bus.as_str()),
            "/fun/wmde/Archiver",
            Some("fun.wmde.Archiver.Drop"),
            "ExtractTo",
            &(request.token, folder),
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Extract;

    #[test]
    fn a_drag_label_is_read() {
        assert_eq!(
            Extract::parse(b":1.42\n7\n"),
            Some(Extract {
                bus: ":1.42".to_owned(),
                token: 7
            })
        );
        assert_eq!(Extract::parse(b""), None);
        assert_eq!(Extract::parse(b":1.42\n"), None);
        assert_eq!(Extract::parse(b"\n7\n"), None);
        assert_eq!(Extract::parse(b":1.42\nseven\n"), None);
    }
}
