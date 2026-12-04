use std::{
    fmt::{Display, Formatter},
    io::{BufRead, Seek},
};

use imagesize::ImageType;
use strum::FromRepr;

pub const DEFAULT_WIDTH: u32 = 720;
pub const DEFAULT_HEIGHT: u32 = 1080;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ImageMeta {
    pub format: Format,
    pub width: u32,
    pub height: u32,
}

impl Default for ImageMeta {
    fn default() -> Self {
        Self {
            format: Format::Unknown,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
        }
    }
}

pub fn probe<R: BufRead + Seek>(reader: &mut R) -> anyhow::Result<ImageMeta> {
    let image_type = imagesize::reader_type(&mut *reader)?;
    let size = image_type.reader_size(reader)?;
    Ok(ImageMeta {
        format: image_type.into(),
        width: u32::try_from(size.width)?,
        height: u32::try_from(size.height)?,
    })
}

#[derive(Default, Debug, Copy, Clone, PartialEq, Eq, FromRepr)]
#[repr(u32)]
pub enum Format {
    #[default]
    Unknown = 0,
    Jpeg = 1000,
    Png = 1001,
    Webp = 1002,
    Jpeg2000 = 1003,
    Bmp = 1005,
    Tiff = 1006,
    Gif = 2000,
}

impl Format {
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

impl From<ImageType> for Format {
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

impl Display for Format {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.extension())
    }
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
        let segment_len = (exif_len + 2) as u16;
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
        let meta = probe(&mut cursor).expect("should probe JPEG with large EXIF");
        assert_eq!(
            meta,
            ImageMeta {
                format: Format::Jpeg,
                width: 1920,
                height: 1080,
            }
        );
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
        let mut cursor = Cursor::new(png.as_slice());
        let meta = probe(&mut cursor).expect("should probe PNG");
        assert_eq!(
            meta,
            ImageMeta {
                format: Format::Png,
                width: 320,
                height: 240,
            }
        );
    }

    #[test]
    fn probe_invalid_returns_error() {
        let mut cursor = Cursor::new(b"not an image at all".as_slice());
        assert!(probe(&mut cursor).is_err());
    }
}
