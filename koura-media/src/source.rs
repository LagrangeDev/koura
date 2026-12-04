use std::path::{Path, PathBuf};

use bytes::Bytes;

#[derive(Debug, Clone)]
pub(crate) enum MediaSourceInner {
    Path(PathBuf),
    Bytes {
        data: Bytes,
        filename_hint: Option<String>,
    },
}

/// Input source for `FFmpeg` audio and video operations.
///
/// Can be constructed from a filesystem path via [`MediaSource::path`] or from in-memory bytes via
/// [`MediaSource::bytes`]. Standard conversions from [`PathBuf`], [`&Path`](Path), [`Bytes`],
/// [`Vec<u8>`], and `&[u8]` are also implemented.
#[derive(Debug, Clone)]
pub struct MediaSource {
    pub(crate) inner: MediaSourceInner,
}

impl MediaSource {
    /// Creates a [`MediaSource`] backed by a local filesystem path.
    #[must_use]
    pub fn path(path: impl AsRef<Path>) -> Self {
        Self {
            inner: MediaSourceInner::Path(path.as_ref().to_path_buf()),
        }
    }

    /// Creates a [`MediaSource`] backed by in-memory encoded media bytes.
    #[must_use]
    pub fn bytes(data: impl Into<Bytes>) -> Self {
        Self {
            inner: MediaSourceInner::Bytes {
                data: data.into(),
                filename_hint: None,
            },
        }
    }

    /// Attaches a filename hint (for example `"clip.mp4"` or `"voice.ogg"`) to assist `FFmpeg`
    /// format probing when reading from in-memory bytes.
    ///
    /// Has no effect on path-backed sources.
    #[must_use]
    pub fn with_hint(mut self, filename_hint: impl Into<String>) -> Self {
        if let MediaSourceInner::Bytes {
            filename_hint: slot,
            ..
        } = &mut self.inner
        {
            *slot = Some(filename_hint.into());
        }
        self
    }

    /// Returns the underlying filesystem path if this source is path-backed.
    #[must_use]
    pub fn as_path(&self) -> Option<&Path> {
        match &self.inner {
            MediaSourceInner::Path(path) => Some(path.as_path()),
            MediaSourceInner::Bytes { .. } => None,
        }
    }

    /// Returns the underlying in-memory bytes if this source is byte-backed.
    #[must_use]
    pub fn as_bytes(&self) -> Option<&Bytes> {
        match &self.inner {
            MediaSourceInner::Path(_) => None,
            MediaSourceInner::Bytes { data, .. } => Some(data),
        }
    }
}

impl From<PathBuf> for MediaSource {
    fn from(path: PathBuf) -> Self {
        Self {
            inner: MediaSourceInner::Path(path),
        }
    }
}

impl From<&Path> for MediaSource {
    fn from(path: &Path) -> Self {
        Self::path(path)
    }
}

impl From<Bytes> for MediaSource {
    fn from(data: Bytes) -> Self {
        Self::bytes(data)
    }
}

impl From<Vec<u8>> for MediaSource {
    fn from(data: Vec<u8>) -> Self {
        Self::bytes(data)
    }
}

impl From<&[u8]> for MediaSource {
    fn from(data: &[u8]) -> Self {
        Self::bytes(Bytes::copy_from_slice(data))
    }
}
