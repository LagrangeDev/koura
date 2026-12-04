use std::{
    fs::File,
    io::{self, BufReader, Cursor, Read},
    path::Path,
    time::Duration,
};

use thiserror::Error;

use crate::error::{MediaError, Result};

/// Duration of one AMR speech/SID/NO_DATA frame in milliseconds (RFC 4867).
pub const FRAME_DURATION_MS: u64 = 20;

/// Single-channel AMR-NB file storage magic header.
pub const AMR_NB_HEADER: &[u8] = b"#!AMR\n";

/// Single-channel AMR-WB file storage magic header.
pub const AMR_WB_HEADER: &[u8] = b"#!AMR-WB\n";

/// Multi-channel AMR-NB file storage magic header (followed by a 4-byte LE channel count).
pub const AMR_NB_MC_HEADER: &[u8] = b"#!AMR_MC1.0\n";

/// Multi-channel AMR-WB file storage magic header (followed by a 4-byte LE channel count).
pub const AMR_WB_MC_HEADER: &[u8] = b"#!AMR-WB_MC1.0\n";

/// Maximum channels allowed by RFC 4867 Section 5.2 multi-channel storage format.
const MAX_AMR_CHANNELS: u32 = 6;

/// Maximum single-frame speech payload bytes (AMR-WB 23.85 kbps = 60 bytes).
const MAX_AMR_PAYLOAD_BYTES: usize = 60;

/// Errors produced when inspecting AMR-NB / AMR-WB storage streams.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmrError {
    /// Input does not begin with a recognized RFC 4867 AMR magic header.
    #[error("invalid or unrecognized AMR header")]
    InvalidHeader,
    /// Multi-channel AMR header specifies an unsupported channel count (must be `1..=6`).
    #[error("invalid AMR channel count: {0} (must be in 1..=6)")]
    InvalidChannelCount(u32),
    /// Encountered a reserved or unsupported 4-bit frame type (`FT`) value.
    #[error("invalid or reserved AMR frame type: {0}")]
    InvalidFrameType(u8),
    /// Stream ended unexpectedly in the middle of a frame or multi-channel frame-block.
    #[error("truncated AMR frame payload")]
    TruncatedPayload,
    /// Frame count multiplied by 20 ms overflowed `u64`.
    #[error("AMR stream duration overflow")]
    DurationOverflow,
}

/// AMR codec variant detected from the RFC 4867 container header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmrFormat {
    /// AMR Narrowband (8 kHz, `#!AMR\n` or `#!AMR_MC1.0\n`).
    Narrowband,
    /// AMR Wideband (16 kHz, `#!AMR-WB\n` or `#!AMR-WB_MC1.0\n`).
    Wideband,
}

impl AmrFormat {
    /// Returns the nominal audio sample rate in Hz (`8_000` for AMR-NB, `16_000` for AMR-WB).
    #[must_use]
    pub const fn sample_rate(self) -> u32 {
        match self {
            Self::Narrowband => 8_000,
            Self::Wideband => 16_000,
        }
    }

    /// Returns the payload byte count (excluding the 1-byte frame header) for a 4-bit frame type
    /// (`FT`), or `None` if `ft` is reserved/invalid per RFC 4867 / 3GPP TS 26.101 & TS 26.201.
    #[must_use]
    pub const fn payload_size(self, ft: u8) -> Option<usize> {
        match self {
            Self::Narrowband => match ft {
                0 => Some(12),  // 4.75 kbps (95 bits)
                1 => Some(13),  // 5.15 kbps (103 bits)
                2 => Some(15),  // 5.90 kbps (118 bits)
                3 => Some(17),  // 6.70 kbps (134 bits)
                4 => Some(19),  // 7.40 kbps (148 bits)
                5 => Some(20),  // 7.95 kbps (159 bits)
                6 => Some(26),  // 10.2 kbps (204 bits)
                7 => Some(31),  // 12.2 kbps (244 bits)
                8 => Some(5),   // AMR SID (39 bits)
                15 => Some(0),  // NO_DATA (0 bits)
                _ => None,      // 9..=14 reserved / invalid in AMR-NB storage format
            },
            Self::Wideband => match ft {
                0 => Some(17),  // 6.60 kbps (132 bits)
                1 => Some(23),  // 8.85 kbps (177 bits)
                2 => Some(32),  // 12.65 kbps (253 bits)
                3 => Some(36),  // 14.25 kbps (285 bits)
                4 => Some(40),  // 15.85 kbps (317 bits)
                5 => Some(46),  // 18.25 kbps (365 bits)
                6 => Some(50),  // 19.85 kbps (397 bits)
                7 => Some(58),  // 23.05 kbps (461 bits)
                8 => Some(60),  // 23.85 kbps (477 bits)
                9 => Some(5),   // AMR-WB SID (40 bits)
                14 => Some(0),  // SPEECH_LOST (0 bits)
                15 => Some(0),  // NO_DATA (0 bits)
                _ => None,      // 10..=13 reserved
            },
        }
    }
}

/// Parsed metadata of an AMR-NB or AMR-WB storage stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmrInfo {
    /// Detected AMR variant (narrowband or wideband).
    pub format: AmrFormat,
    /// Number of audio channels (`1` for single-channel, or the declared count for `_MC1.0`).
    pub channels: u32,
    /// Total number of 20 ms frame-blocks in the stream.
    pub frame_count: usize,
    /// Exact stream duration (`frame_count * 20 ms`).
    pub duration: Duration,
}

/// Returns `true` if `data` starts with a recognized RFC 4867 AMR-NB or AMR-WB storage header.
#[must_use]
pub fn is_amr(data: impl AsRef<[u8]>) -> bool {
    let bytes = data.as_ref();
    bytes.starts_with(AMR_NB_HEADER)
        || bytes.starts_with(AMR_WB_HEADER)
        || bytes.starts_with(AMR_NB_MC_HEADER)
        || bytes.starts_with(AMR_WB_MC_HEADER)
}

/// Inspects an AMR-NB or AMR-WB storage buffer by walking RFC 4867 frame headers, returning
/// format, channel count, frame count, and exact duration.
///
/// # Errors
///
/// Returns [`MediaError::Amr`] if the header is unrecognized, a frame type is invalid, or a
/// frame is truncated.
pub fn inspect(data: impl AsRef<[u8]>) -> Result<AmrInfo> {
    let mut cursor = Cursor::new(data.as_ref());
    inspect_reader(&mut cursor)
}

/// Inspects an AMR-NB or AMR-WB stream directly from any [`Read`] in `O(1)` memory.
///
/// # Errors
///
/// Returns [`MediaError::Io`] on underlying read failures, or [`MediaError::Amr`] if the stream
/// header or frame structure is invalid.
pub fn inspect_reader<R: Read>(reader: &mut R) -> Result<AmrInfo> {
    let (format, channels) = parse_header(reader)?;
    let mut frame_count = 0usize;
    let mut scratch = [0u8; MAX_AMR_PAYLOAD_BYTES];

    while let Some(first_header) = read_optional_byte(reader)? {
        skip_frame_payload(reader, format, first_header, &mut scratch)?;

        for _ in 1..channels {
            let Some(ch_header) = read_optional_byte(reader)? else {
                return Err(AmrError::TruncatedPayload.into());
            };
            skip_frame_payload(reader, format, ch_header, &mut scratch)?;
        }

        frame_count = frame_count
            .checked_add(1)
            .ok_or(AmrError::DurationOverflow)?;
    }

    let duration_ms = u64::try_from(frame_count)
        .ok()
        .and_then(|frames| frames.checked_mul(FRAME_DURATION_MS))
        .ok_or(AmrError::DurationOverflow)?;

    Ok(AmrInfo {
        format,
        channels,
        frame_count,
        duration: Duration::from_millis(duration_ms),
    })
}

/// Inspects an AMR-NB or AMR-WB file from a local filesystem path.
///
/// # Errors
///
/// Returns [`MediaError::Io`] if opening or reading the file fails, or [`MediaError::Amr`] if
/// the file is not a valid AMR stream.
pub fn inspect_path(path: impl AsRef<Path>) -> Result<AmrInfo> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    inspect_reader(&mut reader)
}

/// Computes the exact playback duration of an AMR-NB or AMR-WB byte buffer.
///
/// # Errors
///
/// Returns [`MediaError::Amr`] if the buffer is not a valid AMR stream.
pub fn duration(data: impl AsRef<[u8]>) -> Result<Duration> {
    Ok(inspect(data)?.duration)
}

fn parse_header<R: Read>(reader: &mut R) -> Result<(AmrFormat, u32)> {
    let mut prefix = [0u8; 6];
    read_exact_or_invalid_header(reader, &mut prefix)?;

    if prefix == AMR_NB_HEADER {
        return Ok((AmrFormat::Narrowband, 1));
    }

    if &prefix == b"#!AMR-" {
        let mut rest = [0u8; 3];
        read_exact_or_invalid_header(reader, &mut rest)?;
        if &rest == b"WB\n" {
            return Ok((AmrFormat::Wideband, 1));
        }
        if &rest == b"WB_" {
            let mut mc = [0u8; 6];
            read_exact_or_invalid_header(reader, &mut mc)?;
            if &mc == b"MC1.0\n" {
                let channels = read_mc_channels(reader)?;
                return Ok((AmrFormat::Wideband, channels));
            }
        }
        return Err(AmrError::InvalidHeader.into());
    }

    if &prefix == b"#!AMR_" {
        let mut mc = [0u8; 6];
        read_exact_or_invalid_header(reader, &mut mc)?;
        if &mc == b"MC1.0\n" {
            let channels = read_mc_channels(reader)?;
            return Ok((AmrFormat::Narrowband, channels));
        }
    }

    Err(AmrError::InvalidHeader.into())
}

fn read_mc_channels<R: Read>(reader: &mut R) -> Result<u32> {
    let mut raw = [0u8; 4];
    read_exact_or_invalid_header(reader, &mut raw)?;
    let channels = u32::from_le_bytes(raw);
    if channels == 0 || channels > MAX_AMR_CHANNELS {
        return Err(AmrError::InvalidChannelCount(channels).into());
    }
    Ok(channels)
}

fn read_exact_or_invalid_header<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<()> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
            Err(AmrError::InvalidHeader.into())
        }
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

fn skip_frame_payload<R: Read>(
    reader: &mut R,
    format: AmrFormat,
    frame_header: u8,
    scratch: &mut [u8; MAX_AMR_PAYLOAD_BYTES],
) -> Result<()> {
    let ft = (frame_header >> 3) & 0x0F;
    let payload_len = format
        .payload_size(ft)
        .ok_or(AmrError::InvalidFrameType(ft))?;

    if payload_len == 0 {
        return Ok(());
    }

    match reader.read_exact(&mut scratch[..payload_len]) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
            Err(AmrError::TruncatedPayload.into())
        }
        Err(err) => Err(MediaError::Io(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_frame(ft: u8, payload_len: usize) -> Vec<u8> {
        let mut frame = Vec::with_capacity(1 + payload_len);
        // Header byte: P(0) | FT(4 bits) | Q(1) | P(00)
        frame.push((ft << 3) | 0x04);
        frame.resize(1 + payload_len, 0xAB);
        frame
    }

    #[test]
    fn inspect_amr_nb_mixed_bitrates_sid_and_no_data() {
        let mut data = AMR_NB_HEADER.to_vec();
        let fts = [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 15];
        for ft in fts {
            let payload_len = AmrFormat::Narrowband.payload_size(ft).unwrap();
            data.extend_from_slice(&make_frame(ft, payload_len));
        }

        assert!(is_amr(&data));
        let info = inspect(&data).unwrap();
        assert_eq!(
            info,
            AmrInfo {
                format: AmrFormat::Narrowband,
                channels: 1,
                frame_count: fts.len(),
                duration: Duration::from_millis(200),
            }
        );
        assert_eq!(info.format.sample_rate(), 8_000);
        assert_eq!(duration(&data).unwrap(), Duration::from_millis(200));
    }

    #[test]
    fn inspect_amr_wb_all_valid_modes() {
        let mut data = AMR_WB_HEADER.to_vec();
        let fts = [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 14, 15];
        for ft in fts {
            let payload_len = AmrFormat::Wideband.payload_size(ft).unwrap();
            data.extend_from_slice(&make_frame(ft, payload_len));
        }

        assert!(is_amr(&data));
        let info = inspect(&data).unwrap();
        assert_eq!(
            info,
            AmrInfo {
                format: AmrFormat::Wideband,
                channels: 1,
                frame_count: fts.len(),
                duration: Duration::from_millis(240),
            }
        );
        assert_eq!(info.format.sample_rate(), 16_000);
    }

    #[test]
    fn inspect_multichannel_amr_nb_and_wb() {
        // Stereo AMR-NB: 3 frame-blocks (6 channel frames) = 60 ms
        let mut nb = AMR_NB_MC_HEADER.to_vec();
        nb.extend_from_slice(&2u32.to_le_bytes());
        for _ in 0..3 {
            nb.extend_from_slice(&make_frame(7, 31));
            nb.extend_from_slice(&make_frame(0, 12));
        }
        assert!(is_amr(&nb));
        assert_eq!(
            inspect(&nb).unwrap(),
            AmrInfo {
                format: AmrFormat::Narrowband,
                channels: 2,
                frame_count: 3,
                duration: Duration::from_millis(60),
            }
        );

        // Stereo AMR-WB: 2 frame-blocks = 40 ms
        let mut wb = AMR_WB_MC_HEADER.to_vec();
        wb.extend_from_slice(&2u32.to_le_bytes());
        for _ in 0..2 {
            wb.extend_from_slice(&make_frame(8, 60));
            wb.extend_from_slice(&make_frame(15, 0));
        }
        assert!(is_amr(&wb));
        assert_eq!(
            inspect(&wb).unwrap(),
            AmrInfo {
                format: AmrFormat::Wideband,
                channels: 2,
                frame_count: 2,
                duration: Duration::from_millis(40),
            }
        );
    }

    #[test]
    fn rejects_invalid_headers_channels_frame_types_and_truncation() {
        assert!(!is_amr(b"not amr"));
        assert!(matches!(
            inspect(b"not amr"),
            Err(MediaError::Amr(AmrError::InvalidHeader))
        ));
        assert!(matches!(
            inspect(b"#!AMR"),
            Err(MediaError::Amr(AmrError::InvalidHeader))
        ));

        // Zero channels in multi-channel header
        let mut zero_ch = AMR_NB_MC_HEADER.to_vec();
        zero_ch.extend_from_slice(&0u32.to_le_bytes());
        assert!(matches!(
            inspect(&zero_ch),
            Err(MediaError::Amr(AmrError::InvalidChannelCount(0)))
        ));

        // Reserved FT=9 in AMR-NB
        let mut bad_nb_ft = AMR_NB_HEADER.to_vec();
        bad_nb_ft.push(9 << 3);
        assert!(matches!(
            inspect(&bad_nb_ft),
            Err(MediaError::Amr(AmrError::InvalidFrameType(9)))
        ));

        // Reserved FT=11 in AMR-WB
        let mut bad_wb_ft = AMR_WB_HEADER.to_vec();
        bad_wb_ft.push(11 << 3);
        assert!(matches!(
            inspect(&bad_wb_ft),
            Err(MediaError::Amr(AmrError::InvalidFrameType(11)))
        ));

        // Truncated payload (FT=7 expects 31 payload bytes, only 10 provided)
        let mut truncated = AMR_NB_HEADER.to_vec();
        truncated.push((7 << 3) | 0x04);
        truncated.resize(truncated.len() + 10, 0x00);
        assert!(matches!(
            inspect(&truncated),
            Err(MediaError::Amr(AmrError::TruncatedPayload))
        ));

        // Truncated second channel in stereo AMR-NB
        let mut truncated_mc = AMR_NB_MC_HEADER.to_vec();
        truncated_mc.extend_from_slice(&2u32.to_le_bytes());
        truncated_mc.extend_from_slice(&make_frame(0, 12));
        assert!(matches!(
            inspect(&truncated_mc),
            Err(MediaError::Amr(AmrError::TruncatedPayload))
        ));
    }
}
