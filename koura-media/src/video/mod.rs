pub(crate) mod frame;

#[cfg(feature = "tokio")]
use std::future::IntoFuture;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use bytes::Bytes;
use ffmpeg_next as ffmpeg;

#[cfg(feature = "tokio")]
use crate::task::{MediaFuture, spawn_blocking};
use crate::{
    error::{MediaError, Result},
    ffmpeg::{
        format_duration_to_duration, open_input, rational_to_f64, stream_duration_to_duration,
    },
    source::MediaSource,
};

/// Metadata extracted from a video stream.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoMetadata {
    /// Video width in pixels.
    pub width: u32,
    /// Video height in pixels.
    pub height: u32,
    /// Stream or container duration, if available.
    pub duration: Option<Duration>,
    /// Average or nominal frame rate in frames per second, if available.
    pub frame_rate: Option<f64>,
    /// Short `FFmpeg` decoder/codec name (e.g. `"h264"`, `"hevc"`, `"vp9"`).
    pub codec: Option<String>,
}

/// Output image format for extracted video frames and covers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageFormat {
    #[default]
    Png,
    Jpeg,
}

/// Options controlling video cover/frame extraction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoverOptions {
    /// Target image format (default: [`ImageFormat::Png`]).
    pub format: ImageFormat,
    /// Optional maximum output width in pixels (preserves aspect ratio; never upscales).
    pub max_width: Option<u32>,
    /// Optional maximum output height in pixels (preserves aspect ratio; never upscales).
    pub max_height: Option<u32>,
    /// Optional target timestamp to seek to before decoding (falls back to the first frame if
    /// seeking yields no decodable frame).
    pub timestamp: Option<Duration>,
    /// Optional JPEG quality in `1..=100` (higher is better; ignored for PNG).
    pub jpeg_quality: Option<u8>,
}

impl CoverOptions {
    /// PNG cover at the original video resolution.
    #[must_use]
    pub const fn png() -> Self {
        Self {
            format: ImageFormat::Png,
            max_width: None,
            max_height: None,
            timestamp: None,
            jpeg_quality: None,
        }
    }

    /// JPEG cover at the original video resolution.
    #[must_use]
    pub const fn jpeg() -> Self {
        Self {
            format: ImageFormat::Jpeg,
            max_width: None,
            max_height: None,
            timestamp: None,
            jpeg_quality: None,
        }
    }

    /// Sets the target image format.
    #[must_use]
    pub const fn format(mut self, format: ImageFormat) -> Self {
        self.format = format;
        self
    }

    /// Constrains the maximum output width in pixels (preserves aspect ratio; never upscales).
    #[must_use]
    pub const fn max_width(mut self, max_width: u32) -> Self {
        self.max_width = Some(max_width);
        self
    }

    /// Constrains the maximum output height in pixels (preserves aspect ratio; never upscales).
    #[must_use]
    pub const fn max_height(mut self, max_height: u32) -> Self {
        self.max_height = Some(max_height);
        self
    }

    /// Constrains the output image to fit inside `max_width x max_height` while preserving aspect
    /// ratio.
    #[must_use]
    pub const fn max_dimensions(mut self, max_width: u32, max_height: u32) -> Self {
        self.max_width = Some(max_width);
        self.max_height = Some(max_height);
        self
    }

    /// Seeks to `timestamp` before decoding a frame (falls back to the first frame on EOF).
    #[must_use]
    pub const fn at(mut self, timestamp: Duration) -> Self {
        self.timestamp = Some(timestamp);
        self
    }

    /// Sets the JPEG encoding quality in `1..=100` (higher is better; ignored for PNG).
    #[must_use]
    pub const fn jpeg_quality(mut self, quality: u8) -> Self {
        self.jpeg_quality = Some(quality);
        self
    }

    /// Validates all configured cover options.
    ///
    /// # Errors
    ///
    /// Returns [`MediaError::InvalidConfig`] if dimensions are invalid or `jpeg_quality` is
    /// outside `1..=100`.
    pub fn validate(self) -> Result<()> {
        if let Some(0) = self.max_width {
            return Err(MediaError::invalid_config(
                "cover max_width must be greater than zero",
            ));
        }
        if let Some(0) = self.max_height {
            return Err(MediaError::invalid_config(
                "cover max_height must be greater than zero",
            ));
        }
        if let Some(quality) = self.jpeg_quality
            && !(1..=100).contains(&quality)
        {
            return Err(MediaError::invalid_config(format!(
                "jpeg_quality must be in 1..=100, got {quality}"
            )));
        }
        Ok(())
    }
}

/// Encoded image payload produced from a decoded video frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedImage {
    /// Encoded PNG or JPEG bytes.
    pub data: Bytes,
    /// Image encoding format.
    pub format: ImageFormat,
    /// Output image width in pixels.
    pub width: u32,
    /// Output image height in pixels.
    pub height: u32,
}

impl EncodedImage {
    /// Returns the encoded image byte slice.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    /// Writes the encoded image bytes to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`MediaError::Io`] if writing the file fails.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        std::fs::write(path, &self.data)?;
        Ok(())
    }
}

/// Combined video metadata and extracted cover image returned by single-pass inspection.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoCover {
    /// Stream metadata probed from the video container.
    pub metadata: VideoMetadata,
    /// Extracted cover image.
    pub image: EncodedImage,
}

/// Stateful single-pass video session that allows probing metadata and extracting one or more
/// frames without reopening the container.
pub struct Video {
    format_context: ffmpeg::format::context::Input,
    stream_index: usize,
    decoder: ffmpeg::codec::decoder::Video,
    at_start: bool,
}

impl Video {
    /// Opens a video stream from a [`MediaSource`].
    ///
    /// # Errors
    ///
    /// Returns an error if the source cannot be opened or contains no video stream.
    pub fn open(source: impl Into<MediaSource>) -> Result<Self> {
        let source = source.into();
        let format_context = open_input(&source)?;
        let (stream_index, parameters) = {
            let input_stream = format_context
                .streams()
                .best(ffmpeg::media::Type::Video)
                .ok_or(MediaError::NoVideoStream)?;
            (input_stream.index(), input_stream.parameters())
        };

        let codec_context = ffmpeg::codec::context::Context::from_parameters(parameters)?;
        let decoder = codec_context.decoder().video()?;

        Ok(Self {
            format_context,
            stream_index,
            decoder,
            at_start: true,
        })
    }

    /// Extracts dimensions, duration, frame rate, and codec name from the opened video stream.
    ///
    /// # Errors
    ///
    /// Returns [`MediaError::MissingDimensions`] if video dimensions are zero.
    pub fn metadata(&self) -> Result<VideoMetadata> {
        let width = self.decoder.width();
        let height = self.decoder.height();
        if width == 0 || height == 0 {
            return Err(MediaError::MissingDimensions);
        }

        let input_stream = self
            .format_context
            .stream(self.stream_index)
            .ok_or(MediaError::NoVideoStream)?;
        let duration = stream_duration_to_duration(&input_stream)
            .or_else(|| format_duration_to_duration(self.format_context.duration()));
        let frame_rate = rational_to_f64(input_stream.avg_frame_rate())
            .or_else(|| rational_to_f64(input_stream.rate()));
        let codec = self.decoder.codec().map(|c| c.name().to_owned());

        Ok(VideoMetadata {
            width,
            height,
            duration,
            frame_rate,
            codec,
        })
    }

    /// Decodes a video frame according to `options` (rewinding or seeking as needed) and encodes
    /// it into an [`EncodedImage`].
    ///
    /// Safe to call multiple times on the same [`Video`] instance.
    ///
    /// # Errors
    ///
    /// Returns an error if `options` are invalid, no frame can be decoded, or image encoding fails.
    pub fn extract_cover(&mut self, options: CoverOptions) -> Result<EncodedImage> {
        options.validate()?;

        let decoded = self.decode_frame(options.timestamp)?;
        frame::encode_video_frame(&decoded, options)
    }

    /// Probes metadata and extracts a cover image in a single pass.
    ///
    /// # Errors
    ///
    /// Returns an error if metadata extraction, frame decoding, or image encoding fails.
    pub fn inspect_with_cover(&mut self, options: CoverOptions) -> Result<VideoCover> {
        let metadata = self.metadata()?;
        let image = self.extract_cover(options)?;
        Ok(VideoCover { metadata, image })
    }

    fn decode_frame(&mut self, timestamp: Option<Duration>) -> Result<ffmpeg::util::frame::Video> {
        if let Some(ts) = timestamp
            && !ts.is_zero()
        {
            let target_us = i64::try_from(ts.as_micros()).unwrap_or(i64::MAX);
            if self.format_context.seek(target_us, ..target_us).is_ok() {
                self.decoder.flush();
                self.at_start = false;
                if let Ok(decoded) = frame::decode_next_video_frame(
                    &mut self.format_context,
                    &mut self.decoder,
                    self.stream_index,
                ) {
                    return Ok(decoded);
                }
            }
            // Fall back to the beginning of the stream when seek fails or lands past EOF.
            let _ = self.format_context.seek(0, ..0);
            self.decoder.flush();
            self.at_start = false;
            return frame::decode_next_video_frame(
                &mut self.format_context,
                &mut self.decoder,
                self.stream_index,
            );
        }

        if !self.at_start {
            let _ = self.format_context.seek(0, ..0);
            self.decoder.flush();
        }
        self.at_start = false;
        frame::decode_next_video_frame(
            &mut self.format_context,
            &mut self.decoder,
            self.stream_index,
        )
    }
}

/// Probes video metadata from a [`MediaSource`].
///
/// Execute synchronously via [`.run()`](VideoProbe::run), or asynchronously via `.await` when the
/// `tokio` feature is enabled.
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub fn probe(source: impl Into<MediaSource>) -> VideoProbe {
    VideoProbe {
        source: source.into(),
    }
}

/// Extracts a cover image from a video [`MediaSource`] (defaults to full-resolution PNG of the
/// first frame).
#[must_use = "request builders do nothing unless `.run()`, `.await`, or `.save()` is called"]
pub fn cover(source: impl Into<MediaSource>) -> CoverExtraction {
    CoverExtraction {
        source: source.into(),
        options: CoverOptions::default(),
    }
}

/// Probes video metadata and extracts a cover image in a single pass.
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub fn inspect(source: impl Into<MediaSource>) -> VideoInspection {
    VideoInspection {
        source: source.into(),
        options: CoverOptions::default(),
    }
}

/// Request builder returned by [`probe`].
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub struct VideoProbe {
    source: MediaSource,
}

impl VideoProbe {
    /// Executes the video probe synchronously on the current thread.
    ///
    /// # Errors
    ///
    /// Returns an error if the source cannot be opened or has no valid video stream.
    pub fn run(self) -> Result<VideoMetadata> {
        Video::open(self.source)?.metadata()
    }
}

#[cfg(feature = "tokio")]
impl IntoFuture for VideoProbe {
    type Output = Result<VideoMetadata>;
    type IntoFuture = MediaFuture<VideoMetadata>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}

/// Request builder returned by [`cover`].
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()`, `.await`, or `.save()` is called"]
pub struct CoverExtraction {
    source: MediaSource,
    options: CoverOptions,
}

impl CoverExtraction {
    /// Applies a complete [`CoverOptions`] struct.
    pub const fn options(mut self, options: CoverOptions) -> Self {
        self.options = options;
        self
    }

    /// Sets output format to PNG.
    pub const fn png(mut self) -> Self {
        self.options.format = ImageFormat::Png;
        self
    }

    /// Sets output format to JPEG.
    pub const fn jpeg(mut self) -> Self {
        self.options.format = ImageFormat::Jpeg;
        self
    }

    /// Sets output image format.
    pub const fn format(mut self, format: ImageFormat) -> Self {
        self.options.format = format;
        self
    }

    /// Constrains maximum output width in pixels.
    pub const fn max_width(mut self, max_width: u32) -> Self {
        self.options.max_width = Some(max_width);
        self
    }

    /// Constrains maximum output height in pixels.
    pub const fn max_height(mut self, max_height: u32) -> Self {
        self.options.max_height = Some(max_height);
        self
    }

    /// Constrains output image to fit inside `max_width x max_height`.
    pub const fn max_dimensions(mut self, max_width: u32, max_height: u32) -> Self {
        self.options.max_width = Some(max_width);
        self.options.max_height = Some(max_height);
        self
    }

    /// Seeks to `timestamp` before decoding the cover frame.
    pub const fn at(mut self, timestamp: Duration) -> Self {
        self.options.timestamp = Some(timestamp);
        self
    }

    /// Sets JPEG encoding quality in `1..=100`.
    pub const fn jpeg_quality(mut self, quality: u8) -> Self {
        self.options.jpeg_quality = Some(quality);
        self
    }

    /// Executes cover extraction synchronously and returns [`EncodedImage`].
    ///
    /// # Errors
    ///
    /// Returns an error if opening the video, decoding a frame, or encoding the image fails.
    pub fn run(self) -> Result<EncodedImage> {
        Video::open(self.source)?.extract_cover(self.options)
    }

    /// Converts this request into a file export task writing the cover image to `output_path`.
    pub fn save(self, output_path: impl AsRef<Path>) -> CoverFileExport {
        CoverFileExport {
            source: self.source,
            options: self.options,
            output_path: output_path.as_ref().to_path_buf(),
        }
    }
}

#[cfg(feature = "tokio")]
impl IntoFuture for CoverExtraction {
    type Output = Result<EncodedImage>;
    type IntoFuture = MediaFuture<EncodedImage>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}

/// Request builder returned by [`CoverExtraction::save`].
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub struct CoverFileExport {
    source: MediaSource,
    options: CoverOptions,
    output_path: PathBuf,
}

impl CoverFileExport {
    /// Executes cover extraction and writes the image file synchronously.
    ///
    /// # Errors
    ///
    /// Returns an error if extraction or file writing fails.
    pub fn run(self) -> Result<EncodedImage> {
        let image = Video::open(self.source)?.extract_cover(self.options)?;
        image.save(&self.output_path)?;
        Ok(image)
    }
}

#[cfg(feature = "tokio")]
impl IntoFuture for CoverFileExport {
    type Output = Result<EncodedImage>;
    type IntoFuture = MediaFuture<EncodedImage>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}

/// Request builder returned by [`inspect`].
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub struct VideoInspection {
    source: MediaSource,
    options: CoverOptions,
}

impl VideoInspection {
    /// Applies a complete [`CoverOptions`] struct.
    pub const fn options(mut self, options: CoverOptions) -> Self {
        self.options = options;
        self
    }

    /// Sets output format to PNG.
    pub const fn png(mut self) -> Self {
        self.options.format = ImageFormat::Png;
        self
    }

    /// Sets output format to JPEG.
    pub const fn jpeg(mut self) -> Self {
        self.options.format = ImageFormat::Jpeg;
        self
    }

    /// Sets output image format.
    pub const fn format(mut self, format: ImageFormat) -> Self {
        self.options.format = format;
        self
    }

    /// Constrains maximum output width in pixels.
    pub const fn max_width(mut self, max_width: u32) -> Self {
        self.options.max_width = Some(max_width);
        self
    }

    /// Constrains maximum output height in pixels.
    pub const fn max_height(mut self, max_height: u32) -> Self {
        self.options.max_height = Some(max_height);
        self
    }

    /// Constrains output image to fit inside `max_width x max_height`.
    pub const fn max_dimensions(mut self, max_width: u32, max_height: u32) -> Self {
        self.options.max_width = Some(max_width);
        self.options.max_height = Some(max_height);
        self
    }

    /// Seeks to `timestamp` before decoding the cover frame.
    pub const fn at(mut self, timestamp: Duration) -> Self {
        self.options.timestamp = Some(timestamp);
        self
    }

    /// Sets JPEG encoding quality in `1..=100`.
    pub const fn jpeg_quality(mut self, quality: u8) -> Self {
        self.options.jpeg_quality = Some(quality);
        self
    }

    /// Executes single-pass metadata probing and cover extraction synchronously.
    ///
    /// # Errors
    ///
    /// Returns an error if opening the video, reading metadata, or extracting the cover fails.
    pub fn run(self) -> Result<VideoCover> {
        Video::open(self.source)?.inspect_with_cover(self.options)
    }
}

#[cfg(feature = "tokio")]
impl IntoFuture for VideoInspection {
    type Output = Result<VideoCover>;
    type IntoFuture = MediaFuture<VideoCover>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}
