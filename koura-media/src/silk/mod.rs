#[cfg(feature = "tokio")]
use std::future::IntoFuture;
use std::{
    fs::File,
    io::{self, BufReader, Read},
    path::Path,
    time::Duration,
};

use bytes::Bytes;
pub use silk_codec::{
    DecoderBuilder, EncoderBuilder, FRAME_DURATION_MS, MAX_INTERNAL_FRAMES, MAX_PAYLOAD_BYTES,
    SILK_HEADER, SUPPORTED_SAMPLE_RATES, SilkDecoder, SilkEncoder, SilkError, SilkFormat, SilkInfo,
    TENCENT_PREFIX, TailPolicy,
};

#[cfg(feature = "ffmpeg")]
use crate::{audio, source::MediaSource};
#[cfg(feature = "tokio")]
use crate::task::{MediaFuture, spawn_blocking};
use crate::{
    audio::{PcmAudio, PcmSpec},
    error::{MediaError, Result},
};

const DEFAULT_SILK_SAMPLE_RATE: u32 = 24_000;
const DEFAULT_SILK_BIT_RATE: u32 = 24_000;
const MIN_SILK_BIT_RATE: u32 = 5_000;
const MAX_SILK_BIT_RATE: u32 = 100_000;
const MAX_SILK_COMPLEXITY: u8 = 2;

/// Configuration for encoding audio into SILK v3 streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilkEncodeOptions {
    /// Sample rate in Hz (default: `24_000`). Must be in [`SUPPORTED_SAMPLE_RATES`].
    pub sample_rate: u32,
    /// Target bit rate in bits per second within `5_000..=100_000` (default: `24_000`).
    pub bit_rate: u32,
    /// Output container format (default: [`SilkFormat::Tencent`] for QQ/WeChat voice messages).
    pub format: SilkFormat,
    /// Encoder complexity in `0..=2` (default: `2`).
    pub complexity: u8,
    /// Trailing partial-frame policy (default: [`TailPolicy::PadWithSilence`]).
    pub tail_policy: TailPolicy,
    /// Enable in-band FEC (default: `false`).
    pub use_in_band_fec: bool,
    /// Enable DTX (default: `false`).
    pub use_dtx: bool,
}

impl Default for SilkEncodeOptions {
    fn default() -> Self {
        Self {
            sample_rate: DEFAULT_SILK_SAMPLE_RATE,
            bit_rate: DEFAULT_SILK_BIT_RATE,
            format: SilkFormat::Tencent,
            complexity: MAX_SILK_COMPLEXITY,
            tail_policy: TailPolicy::PadWithSilence,
            use_in_band_fec: false,
            use_dtx: false,
        }
    }
}

impl SilkEncodeOptions {
    /// Sets the target sample rate in Hz.
    #[must_use]
    pub const fn sample_rate(mut self, sample_rate: u32) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// Sets the target bit rate in bits per second (`5_000..=100_000`).
    #[must_use]
    pub const fn bit_rate(mut self, bit_rate: u32) -> Self {
        self.bit_rate = bit_rate;
        self
    }

    /// Sets the SILK container format ([`SilkFormat::Tencent`] or [`SilkFormat::Standard`]).
    #[must_use]
    pub const fn format(mut self, format: SilkFormat) -> Self {
        self.format = format;
        self
    }

    /// Sets encoder complexity (`0..=2`).
    #[must_use]
    pub const fn complexity(mut self, complexity: u8) -> Self {
        self.complexity = complexity;
        self
    }

    /// Sets how trailing incomplete 20 ms frames are handled.
    #[must_use]
    pub const fn tail_policy(mut self, tail_policy: TailPolicy) -> Self {
        self.tail_policy = tail_policy;
        self
    }

    /// Enables or disables in-band FEC.
    #[must_use]
    pub const fn use_in_band_fec(mut self, enabled: bool) -> Self {
        self.use_in_band_fec = enabled;
        self
    }

    /// Enables or disables DTX.
    #[must_use]
    pub const fn use_dtx(mut self, enabled: bool) -> Self {
        self.use_dtx = enabled;
        self
    }

    /// Validates all SILK encoding options before touching `FFmpeg` or the SILK SDK.
    ///
    /// # Errors
    ///
    /// Returns [`MediaError::InvalidConfig`] if `sample_rate`, `bit_rate`, or `complexity` is out
    /// of the supported range.
    pub fn validate(self) -> Result<()> {
        validate_silk_sample_rate(self.sample_rate)?;
        if !(MIN_SILK_BIT_RATE..=MAX_SILK_BIT_RATE).contains(&self.bit_rate) {
            return Err(MediaError::invalid_config(format!(
                "silk bit_rate must be in {MIN_SILK_BIT_RATE}..={MAX_SILK_BIT_RATE}, got {}",
                self.bit_rate
            )));
        }
        if self.complexity > MAX_SILK_COMPLEXITY {
            return Err(MediaError::invalid_config(format!(
                "silk complexity must be in 0..={MAX_SILK_COMPLEXITY}, got {}",
                self.complexity
            )));
        }
        Ok(())
    }

    fn build_encoder(self) -> Result<SilkEncoder> {
        self.validate()?;
        let sample_rate = i32::try_from(self.sample_rate)
            .map_err(|_| MediaError::invalid_config("silk sample_rate out of range"))?;
        let bit_rate = i32::try_from(self.bit_rate)
            .map_err(|_| MediaError::invalid_config("silk bit_rate out of range"))?;

        Ok(SilkEncoder::builder()
            .sample_rate(sample_rate)
            .bit_rate(bit_rate)
            .complexity(i32::from(self.complexity))
            .tail_policy(self.tail_policy)
            .use_in_band_fec(self.use_in_band_fec)
            .use_dtx(self.use_dtx)
            .build()?)
    }
}

/// Output of encoding audio into a SILK v3 stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedSilk {
    /// Encoded SILK v3 stream bytes.
    pub data: Bytes,
    /// Parsed SILK stream metadata (container format, frame count, and exact duration).
    pub info: SilkInfo,
}

impl EncodedSilk {
    /// Returns the encoded SILK bytes slice.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    /// Returns the exact encoded voice duration.
    #[must_use]
    pub const fn duration(&self) -> Duration {
        self.info.duration
    }

    /// Returns the SILK container format.
    #[must_use]
    pub const fn format(&self) -> SilkFormat {
        self.info.format
    }

    /// Returns the number of encoded 20 ms SILK frames.
    #[must_use]
    pub const fn frame_count(&self) -> usize {
        self.info.frame_count
    }

    /// Writes the encoded SILK stream to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`MediaError::Io`] if writing the file fails.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        std::fs::write(path, &self.data)?;
        Ok(())
    }
}

/// Decodes an arbitrary `FFmpeg`-supported audio source into mono PCM and encodes it directly
/// into a SILK v3 stream without temporary files.
///
/// Execute synchronously via [`.run()`](SilkEncode::run), or asynchronously via `.await` when the
/// `tokio` feature is enabled.
#[cfg(feature = "ffmpeg")]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub fn encode(source: impl Into<MediaSource>) -> SilkEncode {
    SilkEncode {
        source: source.into(),
        options: SilkEncodeOptions::default(),
    }
}

/// Encodes raw `s16le` mono PCM bytes directly into a SILK v3 stream without invoking `FFmpeg`.
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub fn encode_pcm(pcm: impl Into<Bytes>) -> SilkPcmEncode {
    SilkPcmEncode {
        pcm: pcm.into(),
        options: SilkEncodeOptions::default(),
    }
}

/// Decodes a SILK v3 stream into mono `s16le` [`PcmAudio`] (defaults to `24_000` Hz).
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub fn decode(data: impl Into<Bytes>) -> SilkDecode {
    SilkDecode {
        data: data.into(),
        sample_rate: DEFAULT_SILK_SAMPLE_RATE,
    }
}

/// Inspects a SILK v3 stream and returns its container format, frame count, and exact duration.
///
/// Delegates to [`silk_codec::inspect_silk`], using the SILK SDK's TOC parser so multi-frame
/// packets (40/60/80/100 ms) and DTX frames are counted accurately.
///
/// # Errors
///
/// Returns [`MediaError::Silk`] if the buffer is not a valid SILK v3 stream.
pub fn inspect(data: impl AsRef<[u8]>) -> Result<SilkInfo> {
    Ok(silk_codec::inspect_silk(data.as_ref())?)
}

/// Inspects a SILK v3 stream directly from any [`Read`] in `O(1)` memory.
///
/// Parses the stream header and packet framing incrementally, delegating per-packet TOC decoding
/// to [`silk_codec::inspect_silk`] so multi-frame packets and DTX frames are accounted for
/// identically to [`inspect`].
///
/// # Errors
///
/// Returns [`MediaError::Io`] on underlying read failures, or [`MediaError::Silk`] if the stream
/// is malformed.
pub fn inspect_reader<R: Read>(reader: &mut R) -> Result<SilkInfo> {
    let format = parse_header_from_reader(reader)?;

    let mut packet_buf = [0u8; SILK_HEADER.len() + 2 + MAX_PAYLOAD_BYTES];
    packet_buf[..SILK_HEADER.len()].copy_from_slice(SILK_HEADER);

    let mut packet_count = 0usize;
    let mut frame_count = 0usize;
    let mut internal_sample_rate_hz = None;

    while let Some(first_len_byte) = read_optional_byte(reader)? {
        let mut second_len_byte = [0u8; 1];
        read_exact_or_silk_err(reader, &mut second_len_byte, SilkError::TruncatedPayload)?;

        let len_bytes = [first_len_byte, second_len_byte[0]];
        let raw_len = i16::from_le_bytes(len_bytes);
        if raw_len == -1 {
            break;
        }
        if raw_len < 0 {
            return Err(SilkError::InvalidPacketLength.into());
        }

        let len = usize::try_from(raw_len).map_err(|_| SilkError::InvalidPacketLength)?;
        if len > MAX_PAYLOAD_BYTES {
            return Err(SilkError::DecPayloadTooLarge.into());
        }

        let payload_start = SILK_HEADER.len() + 2;
        let payload_end = payload_start + len;
        read_exact_or_silk_err(
            reader,
            &mut packet_buf[payload_start..payload_end],
            SilkError::TruncatedPayload,
        )?;

        packet_count += 1;
        if len == 0 {
            // DTX comfort-noise frame represents one 20 ms frame.
            frame_count = frame_count
                .checked_add(1)
                .ok_or(SilkError::InvalidPacketLength)?;
            continue;
        }

        packet_buf[SILK_HEADER.len()..payload_start].copy_from_slice(&len_bytes);
        let pkt_info = silk_codec::inspect_silk(&packet_buf[..payload_end])?;
        frame_count = frame_count
            .checked_add(pkt_info.frame_count)
            .ok_or(SilkError::InvalidPacketLength)?;
        if internal_sample_rate_hz.is_none() {
            internal_sample_rate_hz = pkt_info.internal_sample_rate_hz;
        }
    }

    let duration_ms = u64::try_from(frame_count)
        .ok()
        .and_then(|frames| frames.checked_mul(FRAME_DURATION_MS))
        .ok_or(SilkError::InvalidPacketLength)?;

    Ok(SilkInfo {
        format,
        packet_count,
        frame_count,
        internal_sample_rate_hz,
        duration: Duration::from_millis(duration_ms),
    })
}

/// Inspects a SILK v3 file from a local filesystem path.
///
/// # Errors
///
/// Returns [`MediaError::Io`] if opening or reading the file fails, or [`MediaError::Silk`] if
/// the file is not a valid SILK v3 stream.
pub fn inspect_path(path: impl AsRef<Path>) -> Result<SilkInfo> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    inspect_reader(&mut reader)
}

/// Computes the exact playback duration of a SILK v3 byte buffer.
///
/// # Errors
///
/// Returns [`MediaError::Silk`] if the buffer is not a valid SILK v3 stream.
pub fn duration(data: impl AsRef<[u8]>) -> Result<Duration> {
    Ok(inspect(data)?.duration)
}

/// Returns `true` if `data` starts with a standard or Tencent SILK v3 header.
#[must_use]
pub fn is_silk(data: impl AsRef<[u8]>) -> bool {
    silk_codec::is_silk(data.as_ref())
}

/// Request builder returned by [`encode`].
#[cfg(feature = "ffmpeg")]
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub struct SilkEncode {
    source: MediaSource,
    options: SilkEncodeOptions,
}

#[cfg(feature = "ffmpeg")]
impl SilkEncode {
    /// Applies a complete [`SilkEncodeOptions`] struct.
    pub const fn options(mut self, options: SilkEncodeOptions) -> Self {
        self.options = options;
        self
    }

    /// Sets the target sample rate in Hz.
    pub const fn sample_rate(mut self, sample_rate: u32) -> Self {
        self.options.sample_rate = sample_rate;
        self
    }

    /// Sets the target bit rate in bits per second (`5_000..=100_000`).
    pub const fn bit_rate(mut self, bit_rate: u32) -> Self {
        self.options.bit_rate = bit_rate;
        self
    }

    /// Sets the SILK container format.
    pub const fn format(mut self, format: SilkFormat) -> Self {
        self.options.format = format;
        self
    }

    /// Sets encoder complexity (`0..=2`).
    pub const fn complexity(mut self, complexity: u8) -> Self {
        self.options.complexity = complexity;
        self
    }

    /// Sets how trailing incomplete 20 ms frames are handled.
    pub const fn tail_policy(mut self, tail_policy: TailPolicy) -> Self {
        self.options.tail_policy = tail_policy;
        self
    }

    /// Enables or disables in-band FEC.
    pub const fn use_in_band_fec(mut self, enabled: bool) -> Self {
        self.options.use_in_band_fec = enabled;
        self
    }

    /// Enables or disables DTX.
    pub const fn use_dtx(mut self, enabled: bool) -> Self {
        self.options.use_dtx = enabled;
        self
    }

    /// Executes audio decoding, resampling, and SILK encoding synchronously.
    ///
    /// # Errors
    ///
    /// Returns an error if options are invalid, `FFmpeg` decoding/resampling fails, or SILK
    /// encoding fails.
    pub fn run(self) -> Result<EncodedSilk> {
        let mut encoder = self.options.build_encoder()?;
        let pcm = audio::to_pcm(self.source)
            .spec(PcmSpec::new(self.options.sample_rate, 1))
            .run()?;
        encode_pcm_with_encoder(&mut encoder, pcm.as_bytes(), self.options.format)
    }
}

#[cfg(all(feature = "ffmpeg", feature = "tokio"))]
impl IntoFuture for SilkEncode {
    type Output = Result<EncodedSilk>;
    type IntoFuture = MediaFuture<EncodedSilk>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}

/// Request builder returned by [`encode_pcm`].
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub struct SilkPcmEncode {
    pcm: Bytes,
    options: SilkEncodeOptions,
}

impl SilkPcmEncode {
    /// Applies a complete [`SilkEncodeOptions`] struct.
    pub const fn options(mut self, options: SilkEncodeOptions) -> Self {
        self.options = options;
        self
    }

    /// Sets the input PCM sample rate in Hz.
    pub const fn sample_rate(mut self, sample_rate: u32) -> Self {
        self.options.sample_rate = sample_rate;
        self
    }

    /// Sets the target bit rate in bits per second (`5_000..=100_000`).
    pub const fn bit_rate(mut self, bit_rate: u32) -> Self {
        self.options.bit_rate = bit_rate;
        self
    }

    /// Sets the SILK container format.
    pub const fn format(mut self, format: SilkFormat) -> Self {
        self.options.format = format;
        self
    }

    /// Sets encoder complexity (`0..=2`).
    pub const fn complexity(mut self, complexity: u8) -> Self {
        self.options.complexity = complexity;
        self
    }

    /// Sets how trailing incomplete 20 ms frames are handled.
    pub const fn tail_policy(mut self, tail_policy: TailPolicy) -> Self {
        self.options.tail_policy = tail_policy;
        self
    }

    /// Enables or disables in-band FEC.
    pub const fn use_in_band_fec(mut self, enabled: bool) -> Self {
        self.options.use_in_band_fec = enabled;
        self
    }

    /// Enables or disables DTX.
    pub const fn use_dtx(mut self, enabled: bool) -> Self {
        self.options.use_dtx = enabled;
        self
    }

    /// Executes SILK encoding from raw `s16le` mono PCM synchronously.
    ///
    /// # Errors
    ///
    /// Returns an error if options are invalid or SILK encoding fails.
    pub fn run(self) -> Result<EncodedSilk> {
        let mut encoder = self.options.build_encoder()?;
        encode_pcm_with_encoder(&mut encoder, &self.pcm, self.options.format)
    }
}

#[cfg(feature = "tokio")]
impl IntoFuture for SilkPcmEncode {
    type Output = Result<EncodedSilk>;
    type IntoFuture = MediaFuture<EncodedSilk>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}

/// Request builder returned by [`decode`].
#[derive(Debug, Clone)]
#[must_use = "request builders do nothing unless `.run()` or `.await` is called"]
pub struct SilkDecode {
    data: Bytes,
    sample_rate: u32,
}

impl SilkDecode {
    /// Sets the output PCM sample rate in Hz (default: `24_000`).
    pub const fn sample_rate(mut self, sample_rate: u32) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// Executes SILK decoding synchronously and returns mono `s16le` [`PcmAudio`].
    ///
    /// # Errors
    ///
    /// Returns an error if `sample_rate` is unsupported or decoding the SILK stream fails.
    pub fn run(self) -> Result<PcmAudio> {
        let rate = validate_silk_sample_rate(self.sample_rate)?;
        let pcm_bytes = silk_codec::decode_silk(&self.data, rate)?;
        Ok(PcmAudio {
            data: Bytes::from(pcm_bytes),
            spec: PcmSpec::new(self.sample_rate, 1),
        })
    }
}

#[cfg(feature = "tokio")]
impl IntoFuture for SilkDecode {
    type Output = Result<PcmAudio>;
    type IntoFuture = MediaFuture<PcmAudio>;

    fn into_future(self) -> Self::IntoFuture {
        spawn_blocking(move || self.run())
    }
}

fn validate_silk_sample_rate(sample_rate: u32) -> Result<i32> {
    let rate = i32::try_from(sample_rate).map_err(|_| {
        MediaError::invalid_config(format!("unsupported silk sample_rate: {sample_rate}"))
    })?;
    if !SUPPORTED_SAMPLE_RATES.contains(&rate) {
        return Err(MediaError::invalid_config(format!(
            "unsupported silk sample_rate: {sample_rate} (supported: {SUPPORTED_SAMPLE_RATES:?})"
        )));
    }
    Ok(rate)
}

fn encode_pcm_with_encoder(
    encoder: &mut SilkEncoder,
    pcm_s16le: &[u8],
    format: SilkFormat,
) -> Result<EncodedSilk> {
    let silk_bytes = encoder.encode_bytes(pcm_s16le, format)?;
    let info = silk_codec::inspect_silk(&silk_bytes)?;
    Ok(EncodedSilk {
        data: Bytes::from(silk_bytes),
        info,
    })
}

fn parse_header_from_reader<R: Read>(reader: &mut R) -> Result<SilkFormat> {
    let Some(first) = read_optional_byte(reader)? else {
        return Err(SilkError::InvalidHeader.into());
    };

    let mut header = [0u8; SILK_HEADER.len()];
    let format = if first == TENCENT_PREFIX {
        read_exact_or_silk_err(reader, &mut header, SilkError::InvalidHeader)?;
        SilkFormat::Tencent
    } else {
        header[0] = first;
        read_exact_or_silk_err(reader, &mut header[1..], SilkError::InvalidHeader)?;
        SilkFormat::Standard
    };

    if header != SILK_HEADER {
        return Err(SilkError::InvalidHeader.into());
    }
    Ok(format)
}

fn read_exact_or_silk_err<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    eof_err: SilkError,
) -> Result<()> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Err(eof_err.into()),
        Err(err) => Err(MediaError::Io(err)),
    }
}

fn read_optional_byte<R: Read>(reader: &mut R) -> io::Result<Option<u8>> {
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(byte[0])),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn inspect_reader_matches_inspect_for_standard_tencent_and_dtx() {
        let pcm = vec![0u8; 9_600]; // 200 ms @ 24 kHz mono s16le

        for format in [SilkFormat::Standard, SilkFormat::Tencent] {
            let encoded = encode_pcm(pcm.clone()).format(format).run().unwrap();
            let from_bytes = inspect(&encoded.data).unwrap();
            let mut cursor = Cursor::new(encoded.data.as_ref());
            let from_reader = inspect_reader(&mut cursor).unwrap();
            assert_eq!(from_reader, from_bytes);
            assert_eq!(duration(&encoded.data).unwrap(), Duration::from_millis(200));
        }

        // Stream containing DTX comfort-noise 0-length frames + terminator
        let mut dtx_stream = SILK_HEADER.to_vec();
        dtx_stream.extend_from_slice(&0i16.to_le_bytes());
        dtx_stream.extend_from_slice(&0i16.to_le_bytes());
        dtx_stream.extend_from_slice(&(-1i16).to_le_bytes());

        let dtx_bytes = inspect(&dtx_stream).unwrap();
        let mut cursor = Cursor::new(dtx_stream.as_slice());
        let dtx_reader = inspect_reader(&mut cursor).unwrap();
        assert_eq!(dtx_reader, dtx_bytes);
        assert_eq!(dtx_reader.frame_count, 2);
        assert_eq!(dtx_reader.duration, Duration::from_millis(40));
    }

    #[test]
    fn inspect_reader_rejects_malformed_streams() {
        let mut bad_header = Cursor::new(b"not silk".as_slice());
        assert!(matches!(
            inspect_reader(&mut bad_header),
            Err(MediaError::Silk(SilkError::InvalidHeader))
        ));

        let mut truncated_len = Cursor::new(b"#!SILK_V3\x05".as_slice());
        assert!(matches!(
            inspect_reader(&mut truncated_len),
            Err(MediaError::Silk(SilkError::TruncatedPayload))
        ));

        let mut truncated_payload = Cursor::new(b"#!SILK_V3\x05\x00\x01\x02".as_slice());
        assert!(matches!(
            inspect_reader(&mut truncated_payload),
            Err(MediaError::Silk(SilkError::TruncatedPayload))
        ));

        let mut negative_len = SILK_HEADER.to_vec();
        negative_len.extend_from_slice(&(-2i16).to_le_bytes());
        assert!(matches!(
            inspect_reader(&mut Cursor::new(negative_len.as_slice())),
            Err(MediaError::Silk(SilkError::InvalidPacketLength))
        ));

        let mut oversized = SILK_HEADER.to_vec();
        let too_big = i16::try_from(MAX_PAYLOAD_BYTES + 1).unwrap();
        oversized.extend_from_slice(&too_big.to_le_bytes());
        assert!(matches!(
            inspect_reader(&mut Cursor::new(oversized.as_slice())),
            Err(MediaError::Silk(SilkError::DecPayloadTooLarge))
        ));
    }
}
