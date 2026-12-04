use std::{
    fmt::{Display, Formatter},
    fs::File,
    io::{BufRead, BufReader, Cursor, Seek},
    path::Path,
};

use imagesize::ImageType;

use crate::error::{MediaError, Result};

/// Detected image container format.
#[derive(Default, Debug, Copy, Clone, PartialEq, Eq)]
pub enum ImageFormat {
    #[default]
    Unknown,
    Jpeg,
    Png,
    Webp,
    Jpeg2000,
    Bmp,
    Tiff,
    Gif,
}

impl ImageFormat {
    /// Returns the conventional lowercase file extension for this image format.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Jpeg | Self::Jpeg2000 => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::Gif => "gif",
        }
    }
}

impl From<ImageType> for ImageFormat {
    fn from(image_type: ImageType) -> Self {
        match image_type {
            ImageType::Jpeg => Self::Jpeg,
            ImageType::Png => Self::Png,
            ImageType::Webp => Self::Webp,
            ImageType::Bmp => Self::Bmp,
            ImageType::Tiff => Self::Tiff,
            ImageType::Gif => Self::Gif,
            _ => Self::Unknown,
        }
    }
}

impl Display for ImageFormat {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.extension())
    }
}

/// Basic image format and dimension metadata probed from headers without full pixel decoding.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ImageMetadata {
    /// Detected image container format.
    pub format: ImageFormat,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// Probes image format and dimensions from a buffered, seekable reader without decoding pixels.
///
/// # Errors
///
/// Returns [`MediaError::Image`] if the image header cannot be recognized or parsed, or
/// [`MediaError::MissingDimensions`] if reported dimensions exceed `u32::MAX`.
pub fn probe_reader<R: BufRead + Seek>(reader: &mut R) -> Result<ImageMetadata> {
    let image_type = imagesize::reader_type(&mut *reader)?;
    let size = image_type.reader_size(reader)?;
    let width = u32::try_from(size.width).map_err(|_| MediaError::MissingDimensions)?;
    let height = u32::try_from(size.height).map_err(|_| MediaError::MissingDimensions)?;
    Ok(ImageMetadata {
        format: image_type.into(),
        width,
        height,
    })
}

/// Probes image format and dimensions from an in-memory byte buffer.
///
/// # Errors
///
/// Returns [`MediaError::Image`] if the buffer is not a recognized image, or
/// [`MediaError::MissingDimensions`] if reported dimensions exceed `u32::MAX`.
pub fn probe_bytes(data: impl AsRef<[u8]>) -> Result<ImageMetadata> {
    let mut cursor = Cursor::new(data.as_ref());
    probe_reader(&mut cursor)
}

/// Probes image format and dimensions from a local file path.
///
/// # Errors
///
/// Returns [`MediaError::Io`] if opening the file fails, [`MediaError::Image`] if the header
/// cannot be parsed, or [`MediaError::MissingDimensions`] if dimensions exceed `u32::MAX`.
pub fn probe_path(path: impl AsRef<Path>) -> Result<ImageMetadata> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    probe_reader(&mut reader)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn synthetic_jpeg_with_large_exif(width: u16, height: u16, exif_len: usize) -> Vec<u8> {
        let mut data = Vec::new();
        // SOI
        data.extend_from_slice(&[0xFF, 0xD8]);
        // APP1 segment exceeding 1024 bytes
        let segment_len = u16::try_from(exif_len + 2).unwrap();
        data.extend_from_slice(&[0xFF, 0xE1]);
        data.extend_from_slice(&segment_len.to_be_bytes());
        data.resize(data.len() + exif_len, 0x00);
        // SOF0 segment: precision(1) + height(2) + width(2) + components(1)
        data.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
        data.extend_from_slice(&height.to_be_bytes());
        data.extend_from_slice(&width.to_be_bytes());
        data.extend_from_slice(&[0x01, 0x01, 0x11, 0x00]);
        // EOI
        data.extend_from_slice(&[0xFF, 0xD9]);
        data
    }

    #[test]
    fn probe_jpeg_past_1024_bytes() {
        let jpeg = synthetic_jpeg_with_large_exif(1920, 1080, 4096);
        let mut cursor = Cursor::new(jpeg.as_slice());
        let meta = probe_reader(&mut cursor).expect("should probe JPEG with large EXIF");
        assert_eq!(
            meta,
            ImageMetadata {
                format: ImageFormat::Jpeg,
                width: 1920,
                height: 1080,
            }
        );
        assert_eq!(probe_bytes(&jpeg).unwrap(), meta);
    }

    #[test]
    fn probe_png() {
        let png = [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
            0x00, 0x00, 0x00, 0x0D, // IHDR length
            b'I', b'H', b'D', b'R', // IHDR
            0x00, 0x00, 0x01, 0x40, // width = 320
            0x00, 0x00, 0x00, 0xF0, // height = 240
            0x08, 0x06, 0x00, 0x00, 0x00, // bit depth, color type, etc.
            0x00, 0x00, 0x00, 0x00, // dummy CRC
        ];
        let meta = probe_bytes(png).expect("should probe PNG");
        assert_eq!(
            meta,
            ImageMetadata {
                format: ImageFormat::Png,
                width: 320,
                height: 240,
            }
        );
        assert_eq!(meta.format.extension(), "png");
        assert_eq!(meta.format.to_string(), "png");
    }

    #[test]
    fn probe_invalid_returns_error() {
        assert!(matches!(
            probe_bytes(b"not an image at all"),
            Err(MediaError::Image(_))
        ));
    }
}
