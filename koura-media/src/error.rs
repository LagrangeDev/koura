use std::borrow::Cow;

use thiserror::Error;

/// Convenience result alias using [`MediaError`].
pub type Result<T> = std::result::Result<T, MediaError>;

/// Unified error type for all `koura-media` audio, video, image, `FFmpeg`, AMR, and SILK
/// operations.
#[derive(Error, Debug)]
#[non_exhaustive]
pub enum MediaError {
    /// Standard I/O error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Underlying `FFmpeg` error.
    #[cfg(feature = "ffmpeg")]
    #[error("ffmpeg error: {0}")]
    Ffmpeg(#[from] ffmpeg_next::Error),
    /// Image probing error.
    #[cfg(feature = "image")]
    #[error("image probe error: {0}")]
    Image(#[from] imagesize::ImageError),
    /// Invalid user-supplied configuration or parameter value.
    #[error("invalid media configuration: {0}")]
    InvalidConfig(Cow<'static, str>),
    /// Input container has no usable audio stream.
    #[error("audio stream not found")]
    NoAudioStream,
    /// Input container has no usable video stream.
    #[error("video stream not found")]
    NoVideoStream,
    /// Media dimensions are missing or out of representable range.
    #[error("media dimensions are unavailable or out of range")]
    MissingDimensions,
    /// No video frame could be decoded from the input.
    #[error("failed to decode a video frame")]
    FrameNotFound,
    /// Required `FFmpeg` encoder was not compiled into the linked libraries.
    #[error("required ffmpeg encoder `{0}` not found")]
    EncoderNotFound(&'static str),
    /// Target `FFmpeg` encoder does not support any of the required pixel formats.
    #[error("ffmpeg encoder `{0}` does not expose a supported pixel format")]
    UnsupportedPixelFormat(&'static str),
    /// Image encoder finished without emitting an encoded packet.
    #[error("ffmpeg encoder produced an empty packet")]
    EmptyEncodedPacket,
    /// AMR container parsing error.
    #[cfg(feature = "voice-inspect")]
    #[error("amr error: {0}")]
    Amr(#[from] crate::amr::AmrError),
    /// Pure-Rust SILK v3 stream inspection error.
    #[cfg(feature = "voice-inspect")]
    #[error("silk inspect error: {0}")]
    SilkInspect(#[from] crate::silk::SilkInspectError),
    /// Input voice stream is neither a recognized SILK nor AMR format.
    #[cfg(feature = "voice-inspect")]
    #[error("unsupported or unrecognized voice format")]
    UnsupportedVoiceFormat,
    /// SILK codec error.
    #[cfg(feature = "silk")]
    #[error("silk codec error: {0}")]
    Silk(#[from] silk_codec::SilkError),
    /// Tokio blocking task panicked or was cancelled.
    #[cfg(feature = "tokio")]
    #[error("blocking media task failed: {0}")]
    TaskJoin(#[from] tokio::task::JoinError),
}

impl MediaError {
    #[inline]
    pub(crate) fn invalid_config(message: impl Into<Cow<'static, str>>) -> Self {
        Self::InvalidConfig(message.into())
    }
}
