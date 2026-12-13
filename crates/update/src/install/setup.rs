//! Updating a copy the Windows installer put in place: the release's installer is kept in the
//! temporary directory, then run silently once the app is ready to quit. It closes what's left of
//! the app, replaces it, and starts the new version (`assets/windows/postden.iss`).

use std::path::PathBuf;

use crate::{Error, Result};

/// Where the downloaded installer waits to run.
fn staged() -> PathBuf {
    std::env::temp_dir().join("postden-update-setup.exe")
}

/// Keeps the downloaded, verified `installer` until [`run`].
pub(super) fn stage(installer: &[u8]) -> Result<()> {
    let path = staged();
    std::fs::write(&path, installer).map_err(|e| Error::not_writable(&path, e))
}

/// Starts the kept installer: silently, without asking to restart Windows, and with `/update=1`
/// so it starts Postden again once done. The app quits right after.
pub(super) fn run() -> Result<()> {
    std::process::Command::new(staged())
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/update=1",
        ])
        .spawn()
        .map(drop)
        .map_err(|e| Error::Install(format!("couldn't start the installer: {e}")))
}
