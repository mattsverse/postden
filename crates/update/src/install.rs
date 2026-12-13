//! How this copy of Postden was installed, and putting a release in its place.
//!
//! Only copies Postden manages itself are replaced: an app bundle on macOS, a binary unpacked
//! from a release archive on Linux and Windows, or a copy the Windows installer put in place,
//! which the next release's installer updates. Homebrew, apt and dnf track the files they
//! installed, so for those the update is left to them.

#[cfg(any(target_os = "linux", windows))]
mod archive;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod setup;

use std::path::{Path, PathBuf};

use crate::{Error, Result, Version};

/// The operating systems Postden ships for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Platform {
    MacOs,
    Linux,
    Windows,
}

impl Platform {
    /// The platform this build runs on, if Postden ships for it.
    pub(crate) const CURRENT: Option<Self> = if cfg!(target_os = "macos") {
        Some(Self::MacOs)
    } else if cfg!(target_os = "linux") {
        Some(Self::Linux)
    } else if cfg!(windows) {
        Some(Self::Windows)
    } else {
        None
    };
}

/// The Rust target the Linux and Windows release archives are named after, for this build.
const TARGET: Option<&str> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("x86_64-unknown-linux-gnu")
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Some("aarch64-unknown-linux-gnu")
} else if cfg!(all(windows, target_arch = "x86_64")) {
    Some("x86_64-pc-windows-msvc")
} else if cfg!(all(windows, target_arch = "aarch64")) {
    Some("aarch64-pc-windows-msvc")
} else {
    None
};

/// How this copy of Postden was installed, which decides how it's updated.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Install {
    /// A macOS app bundle outside Homebrew, such as one dragged from the DMG to Applications.
    /// Postden replaces it.
    App { bundle: PathBuf },
    /// A binary unpacked from a release archive. Postden replaces it.
    Binary { exe: PathBuf },
    /// Installed by the Windows installer. The next release's installer replaces it, so the
    /// installed version Windows lists stays right.
    Installer { exe: PathBuf },
    /// Installed by Homebrew, which updates it.
    Homebrew,
    /// Installed from a .deb or .rpm, which the system's package manager updates.
    Package,
    /// Built from source, or for a platform with no releases: updates aren't installed.
    Unsupported,
}

impl Install {
    /// How the running copy was installed.
    #[must_use]
    pub fn detect() -> Self {
        // A build from source would be replaced by a release, so it's never updated.
        if cfg!(debug_assertions) {
            return Self::Unsupported;
        }
        let (Some(platform), Ok(exe)) = (Platform::CURRENT, std::env::current_exe()) else {
            return Self::Unsupported;
        };
        // Through any symlink, such as Homebrew's in its bin directory.
        let exe = exe.canonicalize().unwrap_or(exe);
        let installed = exe
            .parent()
            .is_some_and(|dir| dir.join(INSTALLER_MARKER).is_file());
        classify(&exe, platform, installed)
    }

    /// Whether Postden can put an update in place itself.
    #[must_use]
    pub const fn can_install(&self) -> bool {
        matches!(
            self,
            Self::App { .. } | Self::Binary { .. } | Self::Installer { .. }
        )
    }

    /// What the user does to update, when Postden can't do it for them.
    #[must_use]
    pub const fn instructions(&self) -> Option<&'static str> {
        match self {
            Self::App { .. } | Self::Binary { .. } | Self::Installer { .. } => None,
            Self::Homebrew => {
                Some("Postden was installed with Homebrew. To update, run: brew upgrade postden")
            }
            Self::Package => Some(
                "Postden was installed from a package. Download the new .deb or .rpm from the \
                 release page and install it as you did the first.",
            ),
            Self::Unsupported => Some(
                "This copy of Postden can't update itself. Download the new version from the \
                 release page.",
            ),
        }
    }
}

/// The file Postden's Windows installer puts next to the program (`assets/windows`).
const INSTALLER_MARKER: &str = "Postden-installer.txt";

/// How the executable at `exe`, with symlinks resolved, was installed on `platform`;
/// `installed` when the Windows installer's marker sits next to it.
fn classify(exe: &Path, platform: Platform, installed: bool) -> Install {
    if exe.components().any(|c| c.as_os_str() == "Cellar") {
        return Install::Homebrew;
    }
    match platform {
        Platform::MacOs => app_bundle(exe).map_or(Install::Unsupported, |bundle| Install::App {
            bundle: bundle.to_owned(),
        }),
        // The packages install to /usr/bin; /usr/local is the administrator's.
        Platform::Linux if exe.starts_with("/usr") && !exe.starts_with("/usr/local") => {
            Install::Package
        }
        Platform::Windows if installed => Install::Installer {
            exe: exe.to_owned(),
        },
        Platform::Linux | Platform::Windows => Install::Binary {
            exe: exe.to_owned(),
        },
    }
}

/// The `.app` an executable in `Contents/MacOS` belongs to.
fn app_bundle(exe: &Path) -> Option<&Path> {
    let macos = exe.parent().filter(|p| p.ends_with("Contents/MacOS"))?;
    macos
        .parent()?
        .parent()
        .filter(|b| b.extension().is_some_and(|e| e == "app"))
}

/// The release asset holding `version` for `install` on `platform`, as `release.yml` names it.
pub(crate) fn asset_name(
    version: Version,
    platform: Platform,
    install: &Install,
) -> Option<String> {
    match (platform, install) {
        (Platform::Windows, Install::Installer { .. }) => {
            TARGET.map(|t| format!("postden-{version}-{t}-setup.exe"))
        }
        (Platform::MacOs, _) => Some(format!("Postden-{version}-universal.zip")),
        (Platform::Linux, _) => TARGET.map(|t| format!("postden-{version}-{t}.tar.gz")),
        (Platform::Windows, _) => TARGET.map(|t| format!("postden-{version}-{t}.zip")),
    }
}

/// The SHA-256 of `name` in a `sha256sum` listing.
pub(crate) fn expected_sum<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let (sum, file) = line.trim().split_once(char::is_whitespace)?;
        // `sha256sum` marks binary-mode files with `*`.
        let file = file.trim_start();
        let file = file.strip_prefix('*').unwrap_or(file);
        (file == name && sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(sum)
    })
}

/// The lowercase hex SHA-256 of `data`.
pub(crate) fn sha256(data: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .iter()
        .flat_map(|b| [b >> 4, b & 0xf])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

/// Puts the downloaded, verified release `archive` in place of `install`, or for an installed
/// copy, keeps the release's installer for [`finish`] to run. Blocking.
pub(crate) fn replace(install: &Install, archive: &[u8]) -> Result<()> {
    match install {
        #[cfg(target_os = "macos")]
        Install::App { bundle } => macos::replace_bundle(bundle, archive),
        #[cfg(any(target_os = "linux", windows))]
        Install::Binary { exe } => archive::replace_binary(exe, archive),
        #[cfg(windows)]
        Install::Installer { .. } => setup::stage(archive),
        _ => {
            let _ = archive;
            Err(Error::CantInstall)
        }
    }
}

/// How the app gets to the update [`crate::install`] put in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Finish {
    /// The new version is in place: restart the app.
    Relaunch,
    /// The installer is running: quit the app, so it can replace it and start the new one.
    Quit,
}

/// Starts finishing the update put in place for `install`: an installed copy's update runs the
/// release's installer, which needs the app to quit.
#[cfg_attr(
    not(windows),
    expect(
        clippy::missing_const_for_fn,
        reason = "starting the installer, on Windows, isn't const"
    )
)]
pub(crate) fn finish(install: &Install) -> Result<Finish> {
    match install {
        #[cfg(windows)]
        Install::Installer { .. } => setup::run().map(|()| Finish::Quit),
        #[cfg(not(windows))]
        Install::Installer { .. } => Err(Error::CantInstall),
        _ => Ok(Finish::Relaunch),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn homebrew_installs_are_left_to_homebrew() {
        for exe in [
            "/opt/homebrew/Cellar/postden/0.1.0/Postden.app/Contents/MacOS/postden",
            "/usr/local/Cellar/postden/0.1.0/Postden.app/Contents/MacOS/postden",
        ] {
            assert_eq!(
                classify(Path::new(exe), Platform::MacOs, false),
                Install::Homebrew
            );
        }
        let linuxbrew = "/home/linuxbrew/.linuxbrew/Cellar/postden/0.1.0/bin/postden";
        assert_eq!(
            classify(Path::new(linuxbrew), Platform::Linux, false),
            Install::Homebrew
        );
    }

    #[test]
    fn mac_apps_outside_homebrew_are_replaced_whole() {
        let exe = Path::new("/Applications/Postden.app/Contents/MacOS/postden");
        assert_eq!(
            classify(exe, Platform::MacOs, false),
            Install::App {
                bundle: "/Applications/Postden.app".into()
            }
        );
        assert_eq!(
            classify(Path::new("/Users/me/bin/postden"), Platform::MacOs, false),
            Install::Unsupported,
            "a bare binary isn't what macOS releases ship"
        );
    }

    #[test]
    fn linux_packages_are_left_to_the_package_manager() {
        assert_eq!(
            classify(Path::new("/usr/bin/postden"), Platform::Linux, false),
            Install::Package
        );
        for exe in ["/usr/local/bin/postden", "/home/me/.local/bin/postden"] {
            assert_eq!(
                classify(Path::new(exe), Platform::Linux, false),
                Install::Binary { exe: exe.into() }
            );
        }
    }

    #[test]
    fn windows_copies_the_installer_marked_update_through_it() {
        let exe = Path::new(r"C:\Users\me\AppData\Local\Programs\Postden\postden.exe");
        assert_eq!(
            classify(exe, Platform::Windows, true),
            Install::Installer { exe: exe.into() }
        );
        assert_eq!(
            classify(exe, Platform::Windows, false),
            Install::Binary { exe: exe.into() },
            "unpacked from the archive"
        );
        assert_eq!(
            classify(Path::new("/home/me/bin/postden"), Platform::Linux, true),
            Install::Binary {
                exe: "/home/me/bin/postden".into()
            },
            "only Windows has an installer"
        );
    }

    #[test]
    fn only_self_managed_copies_install_and_the_rest_say_how() {
        let app = Install::App {
            bundle: "/Applications/Postden.app".into(),
        };
        assert!(app.can_install(), "an app bundle");
        assert_eq!(app.instructions(), None);
        let installed = Install::Installer {
            exe: "postden.exe".into(),
        };
        assert!(
            installed.can_install(),
            "installed by the Windows installer"
        );
        assert_eq!(installed.instructions(), None);
        for other in [Install::Homebrew, Install::Package, Install::Unsupported] {
            assert!(!other.can_install(), "{other:?}");
            assert!(other.instructions().is_some(), "{other:?}");
        }
    }

    #[test]
    fn assets_are_named_as_the_release_names_them() {
        let v = "0.2.0".parse().unwrap();
        let binary = Install::Binary {
            exe: "postden".into(),
        };
        let installed = Install::Installer {
            exe: "postden.exe".into(),
        };
        assert_eq!(
            asset_name(v, Platform::MacOs, &binary).as_deref(),
            Some("Postden-0.2.0-universal.zip")
        );
        if let Some(target) = TARGET {
            assert_eq!(
                asset_name(v, Platform::Linux, &binary),
                Some(format!("postden-0.2.0-{target}.tar.gz"))
            );
            assert_eq!(
                asset_name(v, Platform::Windows, &binary),
                Some(format!("postden-0.2.0-{target}.zip"))
            );
            assert_eq!(
                asset_name(v, Platform::Windows, &installed),
                Some(format!("postden-0.2.0-{target}-setup.exe"))
            );
        }
    }

    #[test]
    fn sums_are_found_by_file_name() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let sums = format!("{a}  Postden-0.2.0-universal.zip\n{b} *postden-0.2.0.zip\nshort  x\n");
        assert_eq!(
            expected_sum(&sums, "Postden-0.2.0-universal.zip"),
            Some(a.as_str())
        );
        assert_eq!(expected_sum(&sums, "postden-0.2.0.zip"), Some(b.as_str()));
        assert_eq!(expected_sum(&sums, "x"), None, "not a SHA-256");
        assert_eq!(expected_sum(&sums, "missing"), None);
    }

    #[test]
    fn sha256_is_lowercase_hex() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
