use std::{
    fs::File,
    io::{self, BufReader, Cursor, Read},
    path::Path,
    time::Duration,
};

use thiserror::Error;

use crate::error::{MediaError, Result};

/// Duration of one SILK v3 frame in milliseconds.
pub const FRAME_DURATION_MS: u64 = 20;

/// Standard SILK v3 container magic header.
pub const SILK_HEADER: &[u8] = b"#!SILK_V3";

/// Leading byte used by Tencent QQ/WeChat SILK v3 containers before [`SILK_HEADER`].
pub const TENCENT_PREFIX: u8 = 0x02;

/// Maximum valid payload size of a single SILK v3 packet in bytes (`250 * 5`).
pub const MAX_PAYLOAD_BYTES: usize = 1250;

/// Errors produced by pure-Rust SILK v3 stream inspection.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilkInspectError {
    /// Input does not start with a valid standard or Tencent SILK v3 header.
    #[error("invalid or unrecognized SILK v3 header")]
    InvalidHeader,
    /// Encountered a negative packet length other than the `-1` stream terminator.
    #[error("invalid SILK packet length")]
    InvalidPacketLength,
    /// Packet length exceeds [`MAX_PAYLOAD_BYTES`].
    #[error("SILK packet payload exceeds maximum allowed size")]
    PayloadTooLarge,
    /// Stream ended unexpectedly in the middle of a packet length prefix or payload.
    #[error("truncated SILK packet payload")]
    TruncatedPayload,
    /// Frame count or duration calculation overflowed.
    #[error("SILK stream duration overflow")]
    DurationOverflow,
}

/// SILK v3 container format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilkFormat {
    /// Standard SILK v3 stream (`#!SILK_V3`, optionally terminated with `-1i16`).
    Standard,
    /// Tencent QQ/WeChat SILK v3 stream (`\x02#!SILK_V3`).
    Tencent,
}

/// Parsed metadata of a SILK v3 stream obtained via pure-Rust frame scanning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilkInfo {
    /// Detected SILK v3 container format.
    pub format: SilkFormat,
    /// Total number of packets scanned in the stream.
    pub packet_count: usize,
    /// Total number of 20 ms frames counted in the stream.
    pub frame_count: usize,
    /// Stream duration (`frame_count * 20 ms`).
    pub duration: Duration,
}

/// Returns `true` if `data` starts with a standard or Tencent SILK v3 header.
#[must_use]
pub fn is_silk(data: impl AsRef<[u8]>) -> bool {
    let bytes = data.as_ref();
    bytes.starts_with(SILK_HEADER)
        || (bytes.first() == Some(&TENCENT_PREFIX) && bytes[1..].starts_with(SILK_HEADER))
}

/// Inspects a SILK v3 byte buffer via pure-Rust packet/frame scanning without invoking `FFmpeg`
/// or the C SILK SDK.
///
/// # Errors
///
/// Returns [`MediaError::SilkInspect`] if the header is invalid or packet framing is malformed.
pub fn inspect(data: impl AsRef<[u8]>) -> Result<SilkInfo> {
    let mut cursor = Cursor::new(data.as_ref());
    inspect_reader(&mut cursor)
}

/// Inspects a SILK v3 stream directly from any [`Read`] in `O(1)` memory.
///
/// Walks the 2-byte little-endian packet length prefixes until EOF or the `-1i16` terminator.
/// Each packet (including 0-byte DTX comfort-noise frames) is counted as one 20 ms frame.
///
/// # Errors
///
/// Returns [`MediaError::Io`] on underlying read failures, or [`MediaError::SilkInspect`] if the
/// stream header or packet framing is malformed.
pub fn inspect_reader<R: Read>(reader: &mut R) -> Result<SilkInfo> {
    let format = parse_header(reader)?;

    let mut scratch = [0u8; MAX_PAYLOAD_BYTES];
    let mut packet_count = 0usize;
    let mut frame_count = 0usize;

    while let Some(first_len_byte) = read_optional_byte(reader)? {
        let mut second_len_byte = [0u8; 1];
        read_exact_or_inspect_err(
            reader,
            &mut second_len_byte,
            SilkInspectError::TruncatedPayload,
        )?;

        let raw_len = i16::from_le_bytes([first_len_byte, second_len_byte[0]]);
        if raw_len == -1 {
            break;
        }
        if raw_len < 0 {
            return Err(SilkInspectError::InvalidPacketLength.into());
        }

        let len = usize::try_from(raw_len).map_err(|_| SilkInspectError::InvalidPacketLength)?;
        if len > MAX_PAYLOAD_BYTES {
            return Err(SilkInspectError::PayloadTooLarge.into());
        }

        if len > 0 {
            read_exact_or_inspect_err(
                reader,
                &mut scratch[..len],
                SilkInspectError::TruncatedPayload,
            )?;
        }

        packet_count = packet_count
            .checked_add(1)
            .ok_or(SilkInspectError::DurationOverflow)?;
        frame_count = frame_count
            .checked_add(1)
            .ok_or(SilkInspectError::DurationOverflow)?;
    }

    let duration_ms = u64::try_from(frame_count)
        .ok()
        .and_then(|frames| frames.checked_mul(FRAME_DURATION_MS))
        .ok_or(SilkInspectError::DurationOverflow)?;

    Ok(SilkInfo {
        format,
        packet_count,
        frame_count,
        duration: Duration::from_millis(duration_ms),
    })
}

/// Inspects a SILK v3 file from a local filesystem path.
///
/// # Errors
///
/// Returns [`MediaError::Io`] if opening or reading the file fails, or
/// [`MediaError::SilkInspect`] if the file is not a valid SILK v3 stream.
pub fn inspect_path(path: impl AsRef<Path>) -> Result<SilkInfo> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    inspect_reader(&mut reader)
}

/// Computes the playback duration of a SILK v3 byte buffer.
///
/// # Errors
///
/// Returns [`MediaError::SilkInspect`] if the buffer is not a valid SILK v3 stream.
pub fn duration(data: impl AsRef<[u8]>) -> Result<Duration> {
    Ok(inspect(data)?.duration)
}

fn parse_header<R: Read>(reader: &mut R) -> Result<SilkFormat> {
    let Some(first) = read_optional_byte(reader)? else {
        return Err(SilkInspectError::InvalidHeader.into());
    };

    let mut header = [0u8; SILK_HEADER.len()];
    let format = if first == TENCENT_PREFIX {
        read_exact_or_inspect_err(reader, &mut header, SilkInspectError::InvalidHeader)?;
        SilkFormat::Tencent
    } else {
        header[0] = first;
        read_exact_or_inspect_err(reader, &mut header[1..], SilkInspectError::InvalidHeader)?;
        SilkFormat::Standard
    };

    if header != SILK_HEADER {
        return Err(SilkInspectError::InvalidHeader.into());
    }
    Ok(format)
}

fn read_exact_or_inspect_err<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    eof_err: SilkInspectError,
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

    fn synthetic_silk(format: SilkFormat, payload_lens: &[usize], terminated: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        if format == SilkFormat::Tencent {
            buf.push(TENCENT_PREFIX);
        }
        buf.extend_from_slice(SILK_HEADER);
        for &len in payload_lens {
            let raw_len = i16::try_from(len).unwrap();
            buf.extend_from_slice(&raw_len.to_le_bytes());
            buf.resize(buf.len() + len, 0x33);
        }
        if terminated {
            buf.extend_from_slice(&(-1i16).to_le_bytes());
        }
        buf
    }

    #[test]
    fn inspects_standard_tencent_and_dtx_streams() {
        let tencent = synthetic_silk(SilkFormat::Tencent, &[12, 0, 24, 18, 0], false);
        assert!(is_silk(&tencent));
        let info = inspect(&tencent).unwrap();
        assert_eq!(
            info,
            SilkInfo {
                format: SilkFormat::Tencent,
                packet_count: 5,
                frame_count: 5,
                duration: Duration::from_millis(100),
            }
        );
        assert_eq!(duration(&tencent).unwrap(), Duration::from_millis(100));

        let mut cursor = Cursor::new(tencent.as_slice());
        assert_eq!(inspect_reader(&mut cursor).unwrap(), info);

        let standard = synthetic_silk(SilkFormat::Standard, &[16, 20, 0], true);
        assert!(is_silk(&standard));
        let std_info = inspect(&standard).unwrap();
        assert_eq!(
            std_info,
            SilkInfo {
                format: SilkFormat::Standard,
                packet_count: 3,
                frame_count: 3,
                duration: Duration::from_millis(60),
            }
        );
        let mut std_cursor = Cursor::new(standard.as_slice());
        assert_eq!(inspect_reader(&mut std_cursor).unwrap(), std_info);
    }

    #[test]
    fn rejects_malformed_streams() {
        assert!(!is_silk(b"not silk"));
        assert!(!is_silk(b"\x02#!SILK_V2"));

        assert!(matches!(
            inspect(b"not silk"),
            Err(MediaError::SilkInspect(SilkInspectError::InvalidHeader))
        ));
        assert!(matches!(
            inspect(b""),
            Err(MediaError::SilkInspect(SilkInspectError::InvalidHeader))
        ));
        assert!(matches!(
            inspect(b"#!SILK_V3\x05"),
            Err(MediaError::SilkInspect(SilkInspectError::TruncatedPayload))
        ));
        assert!(matches!(
            inspect(b"#!SILK_V3\x05\x00\x01\x02"),
            Err(MediaError::SilkInspect(SilkInspectError::TruncatedPayload))
        ));

        let mut negative_len = SILK_HEADER.to_vec();
        negative_len.extend_from_slice(&(-2i16).to_le_bytes());
        assert!(matches!(
            inspect(&negative_len),
            Err(MediaError::SilkInspect(
                SilkInspectError::InvalidPacketLength
            ))
        ));

        let mut oversized = SILK_HEADER.to_vec();
        let too_big = i16::try_from(MAX_PAYLOAD_BYTES + 1).unwrap();
        oversized.extend_from_slice(&too_big.to_le_bytes());
        assert!(matches!(
            inspect(&oversized),
            Err(MediaError::SilkInspect(SilkInspectError::PayloadTooLarge))
        ));
    }
}
