use std::{collections::VecDeque, io::Cursor};
#[cfg(feature = "media-probe")]
use std::{
    io::{BufReader, Seek, SeekFrom},
    path::Path,
};

use bytes::Bytes;
use digest::Digest;
use koura_proto::{
    message::v2::{CommonElem, Elem},
    service::highway::v2::{FileInfo, FileType},
};
use koura_types::message::{Image, ImageFormat};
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
        utils::{extract_info, parse_hash},
    },
    utils::io::AsyncStream,
};

#[cfg(feature = "media-probe")]
const DEFAULT_IMAGE_WIDTH: u32 = 720;
#[cfg(feature = "media-probe")]
const DEFAULT_IMAGE_HEIGHT: u32 = 1080;

#[cfg(feature = "media-probe")]
fn image_format_from_media(format: koura_media::image::ImageFormat) -> ImageFormat {
    match format {
        koura_media::image::ImageFormat::Unknown => ImageFormat::Unknown,
        koura_media::image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        koura_media::image::ImageFormat::Png => ImageFormat::Png,
        koura_media::image::ImageFormat::Webp => ImageFormat::Webp,
        koura_media::image::ImageFormat::Jpeg2000 => ImageFormat::Jpeg2000,
        koura_media::image::ImageFormat::Bmp => ImageFormat::Bmp,
        koura_media::image::ImageFormat::Tiff => ImageFormat::Tiff,
        koura_media::image::ImageFormat::Gif => ImageFormat::Gif,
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

impl MessageEncode for Image {
    fn encode(self, scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        let pb_elem = self
            .opaque
            .ok_or_else(|| anyhow::anyhow!("image is missing opaque msg_info payload"))?;
        let elems = vec![Elem {
            common_elem: Some(CommonElem {
                service_type: Some(48),
                pb_elem: Some(pb_elem),
                #[allow(clippy::identity_op)]
                business_type: Some(scene.business_type() * 10 + 0),
            }),
            ..Default::default()
        }];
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
            let pbres = custom_face.pb_reserve.as_ref();
            Ok(Some(Self {
                name: custom_face.file_uuid().to_string(),
                file_uuid: custom_face.file_uuid().to_string(),
                sub_type: pbres.map(|p| p.pic_sub_type()).unwrap_or_default(),
                summary: pbres
                    .and_then(|p| p.text_summary.as_deref())
                    .unwrap_or_default()
                    .to_owned(),
                md5: custom_face.file_md5().try_into()?,
                sha1: Default::default(),
                width: custom_face.pic_width() as u32,
                height: custom_face.pic_height() as u32,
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

    fn decode_common_elem(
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
            md5: parse_hash(file_hash.as_deref().unwrap_or_default())?,
            sha1: parse_hash(file_sha1.as_deref().unwrap_or_default())?,
            width: width.unwrap_or_default(),
            height: height.unwrap_or_default(),
            opaque: Some(pb_elem),
        }))
    }
}

/// 闪照
#[allow(dead_code)]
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
                    .map(|meta| {
                        (
                            image_format_from_media(meta.format),
                            meta.width,
                            meta.height,
                        )
                    })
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
            .map(|meta| {
                (
                    image_format_from_media(meta.format),
                    meta.width,
                    meta.height,
                )
            })
            .unwrap_or_else(|err| {
                tracing::warn!(
                    error = %err,
                    "failed to probe image metadata from bytes, falling back to default"
                );
                default_image_metadata()
            });

        Self::from_parts(data, width, height, format)
    }

    /// | 值  | 含义      |
    /// | -- | ------- |
    /// | 0  | 普通图片    |
    /// | 1  | 收藏表情    |
    /// | 2  | 热图      |
    /// | 3  | 斗图      |
    /// | 4  | Mario   |
    /// | 5  | QQ空间来源  |
    /// | 7  | 推荐来源    |
    /// | 8  | 自拍表情    |
    /// | 9  | 商业广告    |
    /// | 11 | 相册 GIF  |
    /// | 12 | 标签页搜索   |
    /// | 13 | 热搜／热词搜索 |
    pub fn sub_type(mut self, sub_type: u32) -> Self {
        self.sub_type = sub_type;
        self
    }
}
