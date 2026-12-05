use std::{
    fs::File,
    io::{self, BufReader, Cursor, Read},
    path::Path,
    time::Duration,
};

use crate::{
    amr::{self, AmrInfo},
    error::{MediaError, Result},
    silk::{self, SilkInfo},
};

/// Maximum magic header length across supported voice containers (`b"#!AMR-WB_MC1.0\n"` = 15 bytes).
const MAX_VOICE_HEADER_LEN: usize = 15;

/// Probed metadata of a lightweight voice stream (SILK v3 or AMR-NB / AMR-WB).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceInfo {
    /// SILK v3 stream (standard or Tencent container).
    Silk(SilkInfo),
    /// AMR-NB or AMR-WB stream (RFC 4867 storage container).
    Amr(AmrInfo),
}

impl VoiceInfo {
    /// Returns the exact voice stream duration.
    #[must_use]
    pub const fn duration(&self) -> Duration {
        match self {
            Self::Silk(info) => info.duration,
            Self::Amr(info) => info.duration,
        }
    }

    /// Returns the total number of 20 ms frames in the voice stream.
    #[must_use]
    pub const fn frame_count(&self) -> usize {
        match self {
            Self::Silk(info) => info.frame_count,
            Self::Amr(info) => info.frame_count,
        }
    }
}

/// Inspects a SILK v3 or AMR-NB/AMR-WB byte buffer without invoking `FFmpeg`.
///
/// # Errors
///
/// Returns [`MediaError::UnsupportedVoiceFormat`] if the header matches neither SILK nor AMR,
/// or a codec-specific error if the stream is malformed.
pub fn inspect(data: impl AsRef<[u8]>) -> Result<VoiceInfo> {
    let bytes = data.as_ref();

    if silk::is_silk(bytes) {
        return Ok(VoiceInfo::Silk(silk::inspect(bytes)?));
    }

    if amr::is_amr(bytes) {
        return Ok(VoiceInfo::Amr(amr::inspect(bytes)?));
    }

    Err(MediaError::UnsupportedVoiceFormat)
}

/// Inspects a SILK v3 or AMR-NB/AMR-WB stream directly from any [`Read`] in `O(1)` memory.
///
/// # Errors
///
/// Returns [`MediaError::Io`] on read failure, [`MediaError::UnsupportedVoiceFormat`] if the
/// magic header is unrecognized, or a codec-specific error if the stream is malformed.
pub fn inspect_reader<R: Read>(reader: &mut R) -> Result<VoiceInfo> {
    let mut prefix = [0u8; MAX_VOICE_HEADER_LEN];
    let n = read_up_to(reader, &mut prefix)?;
    let header = &prefix[..n];

    if silk::is_silk(header) {
        let mut chained = Cursor::new(header).chain(reader);
        return Ok(VoiceInfo::Silk(silk::inspect_reader(&mut chained)?));
    }

    if amr::is_amr(header) {
        let mut chained = Cursor::new(header).chain(reader);
        return Ok(VoiceInfo::Amr(amr::inspect_reader(&mut chained)?));
    }

    Err(MediaError::UnsupportedVoiceFormat)
}

/// Inspects a SILK v3 or AMR-NB/AMR-WB voice file from a local filesystem path.
///
/// # Errors
///
/// Returns [`MediaError::Io`] if opening or reading the file fails,
/// [`MediaError::UnsupportedVoiceFormat`] if the format is unrecognized, or a codec-specific
/// error if the stream is malformed.
pub fn inspect_path(path: impl AsRef<Path>) -> Result<VoiceInfo> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    inspect_reader(&mut reader)
}

/// Computes the exact playback duration of a SILK v3 or AMR-NB/AMR-WB byte buffer.
///
/// # Errors
///
/// Returns an error if the format is unrecognized or the stream is malformed.
pub fn duration(data: impl AsRef<[u8]>) -> Result<Duration> {
    Ok(inspect(data)?.duration())
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::amr::{AMR_NB_HEADER, AMR_WB_HEADER};

    #[test]
    fn inspect_dispatches_amr_bytes_and_reader() {
        let mut amr = AMR_NB_HEADER.to_vec();
        // 5 frames of AMR-NB 12.2 kbps (FT=7, 1 header + 31 payload bytes) = 100 ms
        for _ in 0..5 {
            amr.push((7 << 3) | 0x04);
            amr.resize(amr.len() + 31, 0x11);
        }

        let from_bytes = inspect(&amr).unwrap();
        assert_eq!(from_bytes.duration(), Duration::from_millis(100));
        assert_eq!(from_bytes.frame_count(), 5);
        assert_eq!(duration(&amr).unwrap(), Duration::from_millis(100));

        let mut cursor = Cursor::new(amr.as_slice());
        let from_reader = inspect_reader(&mut cursor).unwrap();
        assert_eq!(from_reader, from_bytes);

        // AMR-WB with 1 frame (FT=0, 17 payload bytes) = 20 ms
        let mut wb = AMR_WB_HEADER.to_vec();
        wb.push(0x04);
        wb.resize(wb.len() + 17, 0x22);
        assert_eq!(duration(&wb).unwrap(), Duration::from_millis(20));
    }

    #[test]
    fn inspect_rejects_unknown_voice_format() {
        assert!(matches!(
            inspect(b"RIFF....WAVE"),
            Err(MediaError::UnsupportedVoiceFormat)
        ));
        let mut cursor = Cursor::new(b"not a voice".as_slice());
        assert!(matches!(
            inspect_reader(&mut cursor),
            Err(MediaError::UnsupportedVoiceFormat)
        ));
    }

    #[test]
    fn inspect_dispatches_synthetic_silk_bytes_and_reader() {
        let mut tencent = vec![silk::TENCENT_PREFIX];
        tencent.extend_from_slice(silk::SILK_HEADER);
        for _ in 0..5 {
            tencent.extend_from_slice(&8i16.to_le_bytes());
            tencent.resize(tencent.len() + 8, 0x22);
        }

        let from_bytes = inspect(&tencent).unwrap();
        assert_eq!(from_bytes.duration(), Duration::from_millis(100));
        assert_eq!(from_bytes.frame_count(), 5);

        let mut cursor = Cursor::new(tencent.as_slice());
        let from_reader = inspect_reader(&mut cursor).unwrap();
        assert_eq!(from_reader, from_bytes);
    }

    #[cfg(feature = "silk")]
    #[test]
    fn inspect_dispatches_silk_bytes_and_reader() {
        // 24 kHz mono, 100 ms = 2400 i16 samples = 4800 s16le bytes
        let pcm = vec![0u8; 4800];
        let encoded = silk::encode_pcm(pcm).run().unwrap();

        let from_bytes = inspect(&encoded.data).unwrap();
        assert_eq!(from_bytes, VoiceInfo::Silk(encoded.info));
        assert_eq!(from_bytes.duration(), Duration::from_millis(100));
        assert_eq!(from_bytes.frame_count(), 5);

        let mut cursor = Cursor::new(encoded.data.as_ref());
        let from_reader = inspect_reader(&mut cursor).unwrap();
        assert_eq!(from_reader, from_bytes);

        // Also test Standard SILK format (with trailing -1 terminator)
        let standard = silk::encode_pcm(vec![0u8; 4800])
            .format(silk::SilkFormat::Standard)
            .run()
            .unwrap();
        let std_bytes = inspect(&standard.data).unwrap();
        let mut std_cursor = Cursor::new(standard.data.as_ref());
        let std_reader = inspect_reader(&mut std_cursor).unwrap();
        assert_eq!(std_reader, std_bytes);
        assert_eq!(std_reader.duration(), Duration::from_millis(100));
    }
}
