use std::fmt::{Display, Formatter};

use bytes::Bytes;

/// 图片容器格式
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

    pub const fn pic_format_code(self) -> u32 {
        match self {
            Self::Unknown => 0,
            Self::Jpeg => 1000,
            Self::Png => 1001,
            Self::Webp => 1002,
            Self::Jpeg2000 => 1003,
            Self::Bmp => 1005,
            Self::Tiff => 1006,
            Self::Gif => 2000,
        }
    }
}

impl Display for ImageFormat {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.extension())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Image {
    pub name: String,
    pub file_uuid: String,
    pub sub_type: u32,
    pub summary: String,
    pub md5: [u8; 16],
    pub sha1: [u8; 20],
    pub width: u32,
    pub height: u32,

    /// `MsgInfo`
    pub opaque: Option<Bytes>,
}

impl Display for Image {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "[图片]")
    }
}
