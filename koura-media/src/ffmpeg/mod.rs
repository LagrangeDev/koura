#[cfg(feature = "tracing")]
pub mod tracing;

use std::{io::Cursor, sync::OnceLock, time::Duration};

use ffmpeg_next as ffmpeg;

use crate::{
    error::Result,
    source::{MediaSource, MediaSourceInner},
};

const FALLBACK_FORMAT_TIME_BASE_MICROS: f64 = 1_000_000.0;

/// Log verbosity levels for `FFmpeg`'s internal `av_log` subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FfmpegLogLevel {
    Quiet,
    Panic,
    Fatal,
    #[default]
    Error,
    Warning,
    Info,
    Verbose,
    Debug,
    Trace,
}

impl From<FfmpegLogLevel> for ffmpeg::log::Level {
    fn from(level: FfmpegLogLevel) -> Self {
        match level {
            FfmpegLogLevel::Quiet => Self::Quiet,
            FfmpegLogLevel::Panic => Self::Panic,
            FfmpegLogLevel::Fatal => Self::Fatal,
            FfmpegLogLevel::Error => Self::Error,
            FfmpegLogLevel::Warning => Self::Warning,
            FfmpegLogLevel::Info => Self::Info,
            FfmpegLogLevel::Verbose => Self::Verbose,
            FfmpegLogLevel::Debug => Self::Debug,
            FfmpegLogLevel::Trace => Self::Trace,
        }
    }
}

/// Configures `FFmpeg`'s global log verbosity level.
///
/// Safe to call multiple times; initializes `FFmpeg` if it has not been initialized yet.
///
/// # Errors
///
/// Returns an error if `FFmpeg` global initialization fails.
pub fn set_ffmpeg_log_level(level: FfmpegLogLevel) -> Result<()> {
    ensure_initialized()?;
    ffmpeg::log::set_level(level.into());
    Ok(())
}

/// Ensures `FFmpeg` global state is initialized once per process.
pub(crate) fn ensure_initialized() -> Result<()> {
    static FFMPEG_INIT: OnceLock<std::result::Result<(), ffmpeg::Error>> = OnceLock::new();

    match FFMPEG_INIT.get_or_init(|| {
        ffmpeg::init()?;
        ffmpeg::log::set_level(ffmpeg::log::Level::Error);
        Ok(())
    }) {
        Ok(()) => Ok(()),
        Err(err) => Err((*err).into()),
    }
}

/// Opens an `FFmpeg` input context from either a local path or an in-memory seekable buffer.
pub(crate) fn open_input(source: &MediaSource) -> Result<ffmpeg::format::context::Input> {
    ensure_initialized()?;

    match &source.inner {
        MediaSourceInner::Path(path) => Ok(ffmpeg::format::input(path)?),
        MediaSourceInner::Bytes {
            data,
            filename_hint,
        } => {
            let stream_io =
                ffmpeg::format::context::StreamIo::from_read_seek(Cursor::new(data.clone()))?;
            Ok(ffmpeg::format::input_from_stream(
                stream_io,
                filename_hint.as_deref(),
                None,
            )?)
        }
    }
}

pub(crate) fn stream_duration_to_duration(stream: &ffmpeg::Stream<'_>) -> Option<Duration> {
    let raw_duration = stream.duration();
    if raw_duration <= 0 {
        return None;
    }

    rational_units_to_duration(raw_duration, stream.time_base())
}

pub(crate) fn format_duration_to_duration(raw_duration: i64) -> Option<Duration> {
    if raw_duration <= 0 {
        return None;
    }

    #[allow(clippy::cast_precision_loss)]
    let seconds = raw_duration as f64 / FALLBACK_FORMAT_TIME_BASE_MICROS;
    duration_from_seconds(seconds)
}

pub(crate) fn rational_to_f64(rational: ffmpeg::Rational) -> Option<f64> {
    if rational.numerator() <= 0 || rational.denominator() <= 0 {
        return None;
    }
    let value = f64::from(rational);
    value.is_finite().then_some(value)
}

fn rational_units_to_duration(value: i64, time_base: ffmpeg::Rational) -> Option<Duration> {
    if time_base.denominator() <= 0 {
        return None;
    }

    #[allow(clippy::cast_precision_loss)]
    let seconds = value as f64 * f64::from(time_base);
    duration_from_seconds(seconds)
}

fn duration_from_seconds(seconds: f64) -> Option<Duration> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }

    Duration::try_from_secs_f64(seconds).ok()
}
