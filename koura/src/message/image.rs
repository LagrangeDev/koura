use std::{
    collections::VecDeque,
    fmt::{Display, Formatter},
    io::Cursor,
};
#[cfg(feature = "media-probe")]
use std::{
    io::{BufReader, Seek, SeekFrom},
    path::Path,
};

use bytes::Bytes;
use digest::Digest;
use koura_proto::{
    message::v2::{CommonElem, Elem},
    service::v2::{FileInfo, FileType},
};
use md5::Md5;
use sha1::Sha1;
#[cfg(feature = "media-probe")]
use tokio::fs::File;

#[cfg(feature = "media-probe")]
use crate::message::utils::hash_reader;
use crate::{
    common::entity::Scene,
    message::{
        MessageDecode, MessageDecodeCommonElem, MessageEncode, RichMedia, RichMediaExt,
        utils::extract_info,
    },
    try_parse_hash,
    utils::io::AsyncStream,
};

#[cfg(feature = "media-probe")]
const DEFAULT_IMAGE_WIDTH: u32 = 720;
#[cfg(feature = "media-probe")]
const DEFAULT_IMAGE_HEIGHT: u32 = 1080;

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
    /// 返回常见小写扩展名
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

    const fn pic_format_code(self) -> u32 {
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

#[cfg(feature = "media-probe")]
impl From<koura_media::image::ImageFormat> for ImageFormat {
    fn from(format: koura_media::image::ImageFormat) -> Self {
        match format {
            koura_media::image::ImageFormat::Unknown => Self::Unknown,
            koura_media::image::ImageFormat::Jpeg => Self::Jpeg,
            koura_media::image::ImageFormat::Png => Self::Png,
            koura_media::image::ImageFormat::Webp => Self::Webp,
            koura_media::image::ImageFormat::Jpeg2000 => Self::Jpeg2000,
            koura_media::image::ImageFormat::Bmp => Self::Bmp,
            koura_media::image::ImageFormat::Tiff => Self::Tiff,
            koura_media::image::ImageFormat::Gif => Self::Gif,
        }
    }
}

#[cfg(feature = "media-probe")]
const fn default_image_metadata() -> (ImageFormat, u32, u32) {
    (
        ImageFormat::Unknown,
        DEFAULT_IMAGE_WIDTH,
        DEFAULT_IMAGE_HEIGHT,
    )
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

    /// 协议层透传的原始 `MsgInfo` 编码字节
    pub opaque: Option<Bytes>,
}

impl Display for Image {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "[图片]")
    }
}

impl MessageEncode for Image {
    fn encode(self, scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        let pb_elem = self
            .opaque
            .ok_or_else(|| anyhow::anyhow!("image is missing opaque msg_info payload"))?;
        let elems = vec![
            // 这个应该是兼容旧客户端的，如果带上第一个elem，bot收到的消息是两个图片，暂时移除这个elem
            // match scene {
            //     Scene::Private(_, _) => Elem {
            //         not_online_image: Some(NotOnlineImage::decode(self.compact.clone())?),
            //         ..Default::default()
            //     },
            //     Scene::Group(_) => Elem {
            //         custom_face: Some(CustomFace::decode(self.compact.clone())?),
            //         ..Default::default()
            //     },
            // },
            Elem {
                common_elem: Some(CommonElem {
                    service_type: Some(48),
                    pb_elem: Some(pb_elem),
                    #[allow(clippy::identity_op)]
                    business_type: Some(scene.business_type() * 10 + 0),
                }),
                ..Default::default()
            },
        ];
        Ok(elems)
    }
}

impl MessageDecode for Image {
    fn decode(
        elem: &Elem,
        _elems: &mut VecDeque<Elem>,
        _scene: &Scene,
    ) -> anyhow::Result<Option<Self>> {
        if let Some(custom_face) = elem.custom_face.as_ref() {
            let pbres = custom_face.pb_reserve.clone().unwrap_or_default();
            Ok(Some(Self {
                name: custom_face.file_path().to_string(),
                file_uuid: "".to_string(),
                sub_type: pbres.sub_type.unwrap_or_default() as u32,
                summary: pbres.summary.unwrap_or_default(),
                md5: custom_face.md5().try_into()?,
                sha1: Default::default(),
                width: custom_face.width() as u32,
                height: custom_face.height() as u32,
                opaque: None,
            }))
        } else {
            Ok(None)
        }
    }
}

impl MessageDecodeCommonElem for Image {
    const SERVICE_TYPE: u32 = 48;
    const CATEGORY: u32 = 0;

    fn decode_commom_elem(
        pb_elem: Bytes,
        _elem: Elem,
        _elems: &mut VecDeque<Elem>,
        _scene: &Scene,
    ) -> anyhow::Result<Option<Self>> {
        let (
            msg_info,
            index_node,
            FileInfo {
                file_name,
                file_hash,
                file_sha1,
                width,
                height,
                ..
            },
        ) = extract_info(&pb_elem)?;
        let pic_ext_biz_info = msg_info
            .ext_biz_info
            .as_ref()
            .and_then(|info| info.pic.as_ref());
        Ok(Some(Self {
            name: file_name.unwrap_or_default(),
            file_uuid: index_node.file_uuid().to_string(),
            sub_type: pic_ext_biz_info
                .and_then(|t| t.biz_type)
                .unwrap_or_default(),
            summary: pic_ext_biz_info
                .and_then(|t| t.text_summary.as_ref())
                .cloned()
                .unwrap_or_default(),
            md5: try_parse_hash!(file_hash.unwrap_or_default())?,
            sha1: try_parse_hash!(file_sha1.unwrap_or_default())?,
            width: width.unwrap_or_default(),
            height: height.unwrap_or_default(),
            opaque: Some(pb_elem),
        }))
    }
}

/// 闪照
#[derive(Debug, Clone)]
pub struct EphemeralImage {}

/// 本地图片，不能直接发送
pub struct LocalImage {
    pub(crate) size: usize,
    pub(crate) summary: Option<String>,
    pub(crate) sub_type: u32,
    pub(crate) md5: [u8; 16],
    pub(crate) sha1: [u8; 20],
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: ImageFormat,
    pub(crate) stream: Option<AsyncStream>,
}

impl RichMedia for LocalImage {
    const REQUEST_TYPE: u32 = 2;
    const BUSINESS_TYPE: u32 = 1;
}

impl RichMediaExt for LocalImage {
    fn build_file_info(&self) -> anyhow::Result<FileInfo> {
        let md5 = hex::encode(self.md5);
        let sha1 = hex::encode(self.sha1);
        let file_name = format!("{}.{}", md5, self.format);
        let info = FileInfo {
            file_size: Some(self.size as u32),
            file_hash: Some(md5),
            file_sha1: Some(sha1),
            r#type: Some(FileType {
                r#type: Some(Self::BUSINESS_TYPE),
                pic_format: Some(self.format.pic_format_code()),
                video_format: Some(0),
                voice_format: Some(0),
            }),
            width: Some(self.width),
            height: Some(self.height),
            file_name: Some(file_name),
            time: Some(0),
            original: Some(1),
        };
        Ok(info)
    }
}

impl LocalImage {
    /// 使用已知的图片字节与元数据构造 `LocalImage`（不依赖 `media-probe` feature）
    pub fn from_parts(
        data: impl Into<Bytes>,
        width: u32,
        height: u32,
        format: ImageFormat,
    ) -> Self {
        let data = data.into();
        let size = data.len();
        let md5 = Md5::digest(&data).into();
        let sha1 = Sha1::digest(&data).into();

        Self {
            size,
            summary: None,
            md5,
            sha1,
            width,
            height,
            format,
            stream: Some(Box::new(Cursor::new(data))),
            sub_type: 0,
        }
    }

    #[cfg(feature = "media-probe")]
    pub async fn from_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (file, size, md5, sha1, (format, width, height)) =
            tokio::task::spawn_blocking(move || {
                let file = std::fs::File::open(&path)?;
                let mut reader = BufReader::new(file);
                let meta = koura_media::image::probe_reader(&mut reader)
                    .map(|meta| (meta.format.into(), meta.width, meta.height))
                    .unwrap_or_else(|err| {
                        tracing::warn!(
                            path = %path.display(),
                            error = %err,
                            "failed to probe image metadata, falling back to default"
                        );
                        default_image_metadata()
                    });

                let mut file = reader.into_inner();
                file.seek(SeekFrom::Start(0))?;
                let (size, md5, sha1) = hash_reader(&mut file)?;
                file.seek(SeekFrom::Start(0))?;

                anyhow::Ok((file, size, md5, sha1, meta))
            })
            .await??;

        Ok(Self {
            size,
            summary: None,
            md5,
            sha1,
            width,
            height,
            format,
            stream: Some(Box::new(File::from_std(file))),
            sub_type: 0,
        })
    }

    #[cfg(feature = "media-probe")]
    pub fn from_bytes(data: impl Into<Bytes>) -> Self {
        let data = data.into();
        let (format, width, height) = koura_media::image::probe_bytes(&data)
            .map(|meta| (meta.format.into(), meta.width, meta.height))
            .unwrap_or_else(|err| {
                tracing::warn!(
                    error = %err,
                    "failed to probe image metadata from bytes, falling back to default"
                );
                default_image_metadata()
            });

        Self::from_parts(data, width, height, format)
    }

    /// 0 -> 图片
    ///
    /// 1 -> 动画表情
    pub fn sub_type(mut self, sub_type: u32) -> Self {
        self.sub_type = sub_type;
        self
    }
}

#[cfg(all(test, feature = "media-probe"))]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;

    fn minimal_png(width: u32, height: u32) -> Vec<u8> {
        let mut data = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // signature
            0x00, 0x00, 0x00, 0x0D, // IHDR length
            b'I', b'H', b'D', b'R',
        ];
        data.extend_from_slice(&width.to_be_bytes());
        data.extend_from_slice(&height.to_be_bytes());
        data.extend_from_slice(&[0x08, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        data
    }

    #[tokio::test]
    async fn from_bytes_valid_and_fallback() {
        let png = minimal_png(640, 480);
        let mut img = LocalImage::from_bytes(png.clone());
        assert_eq!(img.format, ImageFormat::Png);
        assert_eq!(img.width, 640);
        assert_eq!(img.height, 480);
        assert_eq!(img.size, png.len());
        assert_eq!(img.md5, <[u8; 16]>::from(Md5::digest(&png)));
        assert_eq!(img.sha1, <[u8; 20]>::from(Sha1::digest(&png)));

        let mut read_back = Vec::new();
        img.stream
            .take()
            .unwrap()
            .read_to_end(&mut read_back)
            .await
            .unwrap();
        assert_eq!(read_back, png);

        let invalid = b"invalid image bytes".to_vec();
        let fallback = LocalImage::from_bytes(invalid.clone());
        assert_eq!(fallback.format, ImageFormat::Unknown);
        assert_eq!(fallback.width, DEFAULT_IMAGE_WIDTH);
        assert_eq!(fallback.height, DEFAULT_IMAGE_HEIGHT);
        assert_eq!(fallback.size, invalid.len());
    }

    #[tokio::test]
    async fn from_path_valid_and_fallback() {
        let dir = std::env::temp_dir();
        let valid_path = dir.join(format!("koura_test_valid_{}.png", std::process::id()));
        let invalid_path = dir.join(format!("koura_test_invalid_{}.bin", std::process::id()));

        let png = minimal_png(800, 600);
        std::fs::write(&valid_path, &png).unwrap();
        std::fs::write(&invalid_path, b"corrupted").unwrap();

        let mut img = LocalImage::from_path(&valid_path).await.unwrap();
        assert_eq!(img.format, ImageFormat::Png);
        assert_eq!(img.width, 800);
        assert_eq!(img.height, 600);
        assert_eq!(img.size, png.len());
        assert_eq!(img.md5, <[u8; 16]>::from(Md5::digest(&png)));
        assert_eq!(img.sha1, <[u8; 20]>::from(Sha1::digest(&png)));

        let mut read_back = Vec::new();
        img.stream
            .take()
            .unwrap()
            .read_to_end(&mut read_back)
            .await
            .unwrap();
        assert_eq!(read_back, png);

        let fallback = LocalImage::from_path(&invalid_path).await.unwrap();
        assert_eq!(fallback.format, ImageFormat::Unknown);
        assert_eq!(fallback.width, DEFAULT_IMAGE_WIDTH);
        assert_eq!(fallback.height, DEFAULT_IMAGE_HEIGHT);
        assert_eq!(fallback.size, b"corrupted".len());

        let _ = std::fs::remove_file(&valid_path);
        let _ = std::fs::remove_file(&invalid_path);
    }
}
