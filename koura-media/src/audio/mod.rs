#[cfg(feature = "ffmpeg")]
mod pcm;

#[cfg(all(feature = "ffmpeg", feature = "tokio"))]
use std::future::IntoFuture;
#[cfg(feature = "ffmpeg")]
use std::{io::Write, path::PathBuf};
use std::{path::Path, time::Duration};

use bytes::Bytes;

#[cfg(all(feature = "ffmpeg", feature = "tokio"))]
use crate::task::{MediaFuture, spawn_blocking};
#[cfg(feature = "ffmpeg")]
use crate::source::MediaSource;
use crate::error::{MediaError, Result};

const PCM_BYTES_PER_SAMPLE: u64 = 2;

/// Target PCM audio specification (signed 16-bit little-endian interleaved `s16le`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmSpec {
    /// Target sample rate in Hz (default: `24_000`).
    pub sample_rate: u32,
    /// Target channel count in `1..=8` (default: `1`, mono).
    pub channels: u16,
}

impl Default for PcmSpec {
    fn default() -> Self {
        Self::SILK
    }
}

impl PcmSpec {
    /// Default SILK-compatible PCM spec: 24 kHz, mono, `s16le`.
    pub const SILK: Self = Self {
        sample_rate: 24_000,
        channels: 1,
    };

    /// Creates a custom PCM spec with the given sample rate and channel count.
    #[must_use]
    pub const fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
        }
    }

    /// Overrides the target sample rate in Hz.
    #[must_use]
    pub const fn sample_rate(mut self, sample_rate: u32) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// Overrides the target channel count.
    #[must_use]
    pub const fn channels(mut self, channels: u16) -> Self {
        self.channels = channels;
        self
    }

    /// Returns the number of `s16le` PCM bytes per second of audio.
    #[must_use]
    pub const fn bytes_per_second(self) -> u64 {
        (self.sample_rate as u64) * (self.channels as u64) * PCM_BYTES_PER_SAMPLE
    }

    /// Validates that sample rate and channel count are supported.
    ///
    /// # Errors
    ///
    /// Returns [`MediaError::InvalidConfig`] if `sample_rate == 0` or `channels` is outside `1..=8`.
    pub fn validate(self) -> Result<()> {
        if self.sample_rate == 0 {
            return Err(MediaError::invalid_config(
                "pcm sample_rate must be greater than zero",
            ));
        }
        if !(1..=8).contains(&self.channels) {
            return Err(MediaError::invalid_config(format!(
                "pcm channels must be in 1..=8, got {}",
                self.channels
            )));
        }
        Ok(())
    }
}

/// Metadata extracted from an audio stream.
#[cfg(feature = "ffmpeg")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioMetadata {
    /// Stream or container duration, if available.
    pub duration: Option<Duration>,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Number of channels.
    pub channels: u16,
    /// Stream bit rate in bits per second, if reported.
    pub bit_rate: Option<u64>,
    /// Short `FFmpeg` decoder/codec name (e.g. `"mp3"`, `"aac"`, `"pcm_s16le"`).
    pub codec: Option<String>,
}

/// Decoded raw `s16le` PCM audio payload together with its [`PcmSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmAudio {
    /// Raw little-endian signed 16-bit interleaved PCM bytes.
    pub data: Bytes,
    /// Sample rate and channel specification of [`data`](Self::data).
    pub spec: PcmSpec,
}

impl PcmAudio {
    /// Returns the raw PCM byte slice.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    /// Computes the exact playback duration of this PCM buffer from its byte length and [`PcmSpec`].
    #[must_use]
    pub fn duration(&self) -> Duration {
        let bps = self.spec.bytes_per_second();
        if bps == 0 {
            return Duration::ZERO;
        }
        let len = u64::try_from(self.data.len()).unwrap_or(u64::MAX);
        let secs = len / bps;
        let rem = len % bps;
        let nanos = u32::try_from((u128::from(rem) * 1_000_000_000) / u128::from(bps)).unwrap_or(0);
        Duration::new(secs, nanos)
    }

    /// Writes the raw `s16le` PCM bytes to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`MediaError::Io`] if writing the file fails.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        std::fs::write(path, &self.data)?;
        Ok(())
    }
}

/// Probes audio stream metadata from a [`MediaSource`].
///
/// Execute synchronously via [`.run()`](AudioProbe::run), or asynchronously via `.await` when the
/// `tokio` feature is enabled.
#[cfg(feature = "ffmpeg")]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub fn probe(source: impl Into<MediaSource>) -> AudioProbe {
    AudioProbe {
        source: source.into(),
    }
}

/// Decodes and resamples an audio [`MediaSource`] into `s16le` PCM (defaults to [`PcmSpec::SILK`]).
///
/// Configure with [`.spec()`](PcmConversion::spec), [`.sample_rate()`](PcmConversion::sample_rate),
/// or [`.channels()`](PcmConversion::channels), then execute via [`.run()`](PcmConversion::run),
/// `.await`, [`.write_to()`](PcmConversion::write_to), or [`.save()`](PcmConversion::save).
#[cfg(feature = "ffmpeg")]
#[must_use = "request builders do nothing unless `.run()`, `.await`, `.write_to()`, or `.save()` is called"]
pub fn to_pcm(source: impl Into<MediaSource>) -> PcmConversion {
    PcmConversion {
        source: source.into(),
        spec: PcmSpec::default(),
    }
}

/// Request builder returned by [`probe`].
#[cfg(feature = "ffmpeg")]
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub struct AudioProbe {
    source: MediaSource,
}

#[cfg(feature = "ffmpeg")]
impl AudioProbe {
    /// Executes the audio probe synchronously on the current thread.
    ///
    /// # Errors
    ///
    /// Returns an error if the source cannot be opened or contains no audio stream.
    pub fn run(self) -> Result<AudioMetadata> {
        pcm::probe_audio(&self.source)
    }
}

#[cfg(all(feature = "ffmpeg", feature = "tokio"))]
impl IntoFuture for AudioProbe {
    type Output = Result<AudioMetadata>;
    type IntoFuture = MediaFuture<AudioMetadata>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}

/// Request builder returned by [`to_pcm`].
#[cfg(feature = "ffmpeg")]
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()`, `.await`, `.write_to()`, or `.save()` is called"]
pub struct PcmConversion {
    source: MediaSource,
    spec: PcmSpec,
}

#[cfg(feature = "ffmpeg")]
impl PcmConversion {
    /// Applies a complete [`PcmSpec`].
    pub const fn spec(mut self, spec: PcmSpec) -> Self {
        self.spec = spec;
        self
    }

    /// Sets the target output sample rate in Hz.
    pub const fn sample_rate(mut self, sample_rate: u32) -> Self {
        self.spec.sample_rate = sample_rate;
        self
    }

    /// Sets the target output channel count (`1..=8`).
    pub const fn channels(mut self, channels: u16) -> Self {
        self.spec.channels = channels;
        self
    }

    /// Executes the conversion synchronously and returns [`PcmAudio`] in memory.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration is invalid, the source has no audio stream, or
    /// `FFmpeg` decoding/resampling fails.
    pub fn run(self) -> Result<PcmAudio> {
        let mut out = Vec::new();
        pcm::convert_to_writer(&self.source, self.spec, &mut out)?;
        Ok(PcmAudio {
            data: Bytes::from(out),
            spec: self.spec,
        })
    }

    /// Decodes and resamples synchronously, streaming raw `s16le` PCM bytes directly into `writer`.
    ///
    /// # Errors
    ///
    /// Returns an error if decoding, resampling, or writing to `writer` fails.
    pub fn write_to<W: Write>(self, writer: &mut W) -> Result<()> {
        pcm::convert_to_writer(&self.source, self.spec, writer)
    }

    /// Converts this request into a file export task targeting `output_path`.
    pub fn save(self, output_path: impl AsRef<Path>) -> PcmFileExport {
        PcmFileExport {
            source: self.source,
            spec: self.spec,
            output_path: output_path.as_ref().to_path_buf(),
        }
    }
}

#[cfg(all(feature = "ffmpeg", feature = "tokio"))]
impl IntoFuture for PcmConversion {
    type Output = Result<PcmAudio>;
    type IntoFuture = MediaFuture<PcmAudio>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}

/// Request builder returned by [`PcmConversion::save`].
#[cfg(feature = "ffmpeg")]
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub struct PcmFileExport {
    source: MediaSource,
    spec: PcmSpec,
    output_path: PathBuf,
}

#[cfg(feature = "ffmpeg")]
impl PcmFileExport {
    /// Executes the PCM file export synchronously on the current thread.
    ///
    /// # Errors
    ///
    /// Returns an error if decoding, resampling, or writing the output file fails.
    pub fn run(self) -> Result<()> {
        pcm::convert_to_file(&self.source, self.spec, &self.output_path)
    }
}

#[cfg(all(feature = "ffmpeg", feature = "tokio"))]
impl IntoFuture for PcmFileExport {
    type Output = Result<()>;
    type IntoFuture = MediaFuture<()>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}
