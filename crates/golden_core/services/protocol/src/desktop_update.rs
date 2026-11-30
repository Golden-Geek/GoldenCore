//! Types exchanged with the desktop host's updater commands.

use serde::Serialize;
use ts_rs::TS;

/// A newer release with a package matching the current desktop target.
#[derive(Clone, Serialize, TS)]
pub struct DesktopUpdateRelease {
    /// Semantic version of the offered release.
    pub version: String,
    /// Markdown changelog from the release publisher.
    pub notes: String,
    /// Whether a signed package is available to install within the app.
    pub can_install: bool,
}

/// Events emitted by an active download.
#[derive(Clone, Serialize, TS)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DesktopUpdateProgress {
    /// The download has received another chunk of the package.
    Downloading {
        /// Bytes received so far.
        #[ts(type = "number")]
        bytes: u64,
        /// Expected size when the server sent a content length.
        #[ts(type = "number | null")]
        total: Option<u64>,
    },
    /// The updater is checking the package signature.
    Verifying,
}
