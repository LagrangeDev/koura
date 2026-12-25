use std::{
    collections::VecDeque,
    io::{Cursor, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

use bytes::Bytes;
use koura_proto::{
    message::v2::{CommonElem, Elem},
    service::highway::v2::{FileInfo, FileType, IndexNode, MsgInfo},
};
use koura_types::message::Video;
use prost::Message;
use tokio::fs::File;

use crate::{
    common::entity::Scene,
    message::{
        LocalImage, MessageDecodeCommonElem, MessageEncode, RichMedia, RichMediaExt,
        utils::parse_hash,
    },
    utils::io::{AsyncStream, hash_reader_with_sha1_stream},
};

pub(crate) fn primary_video_index(msg_info: &MsgInfo) -> Option<&IndexNode> {
    msg_info
        .msg_info_body
        .iter()
        .find_map(|body| {
            body.index
                .as_ref()
                .filter(|index| index.sub_type.unwrap_or_default() == 0)
        })
        .or_else(|| {
            msg_info
                .msg_info_body
                .first()
                .and_then(|body| body.index.as_ref())
        })
}

#[cfg(feature = "video-probe")]
fn inspect_video_source(
    source: koura_media::MediaSource,
) -> anyhow::Result<(u32, u32, Duration, LocalImage)> {
    let inspected = koura_media::video::inspect(source).jpeg().run()?;
    let thumbnail = LocalImage::from_parts(
        inspected.image.data,
        inspected.image.width,
        inspected.image.height,
        crate::message::ImageFormat::Jpeg,
    );
    Ok((
        inspected.metadata.width,
        inspected.metadata.height,
        inspected.metadata.duration.unwrap_or_default(),
        thumbnail,
    ))
}

impl MessageEncode for Video {
    fn encode(self, scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        let pb_elem = self
            .opaque
            .ok_or_else(|| anyhow::anyhow!("video is missing opaque msg_info payload"))?;
        let elems = vec![Elem {
            common_elem: Some(CommonElem {
                service_type: Some(48),
                pb_elem: Some(pb_elem),
                business_type: Some(scene.business_type() * 10 + 1),
            }),
            ..Default::default()
        }];
        Ok(elems)
    }
}

impl MessageDecodeCommonElem for Video {
    const SERVICE_TYPE: u32 = 48;
    const CATEGORY: u32 = 1;

    fn decode_common_elem(
        pb_elem: Bytes,
        _elem: Elem,
        _elems: &mut VecDeque<Elem>,
        _scene: &Scene,
    ) -> anyhow::Result<Option<Self>> {
        let msg_info = MsgInfo::decode(pb_elem.as_ref())?;
        let index_node = primary_video_index(&msg_info)
            .ok_or_else(|| anyhow::anyhow!("video msg_info missing index node"))?;
        let FileInfo {
            file_name,
            file_hash,
            file_sha1,
            width,
            height,
            time,
            ..
        } = index_node
            .info
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("video index node missing file info"))?;

        Ok(Some(Self {
            name: file_name.clone().unwrap_or_default(),
            file_uuid: index_node.file_uuid().to_string(),
            md5: parse_hash(file_hash.as_deref().unwrap_or_default())?,
            sha1: parse_hash(file_sha1.as_deref().unwrap_or_default())?,
            width: width.unwrap_or_default(),
            height: height.unwrap_or_default(),
            duration: time.unwrap_or_default(),
            opaque: Some(pb_elem),
        }))
    }
}

/// 本地视频，不能直接发送
pub struct LocalVideo {
    pub(crate) size: usize,
    pub(crate) md5: [u8; 16],
    pub(crate) sha1: [u8; 20],
    pub(crate) sha1_states: Vec<Bytes>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) duration: Duration,
    pub(crate) thumbnail: LocalImage,
    pub(crate) stream: Option<AsyncStream>,
}

impl RichMedia for LocalVideo {
    const REQUEST_TYPE: u32 = 2;
    const BUSINESS_TYPE: u32 = 2;
}

impl RichMediaExt for LocalVideo {
    fn build_file_info(&self) -> anyhow::Result<FileInfo> {
        let md5 = hex::encode(self.md5);
        let sha1 = hex::encode(self.sha1);
        let info = FileInfo {
            file_size: Some(self.size as u32),
            file_hash: Some(md5),
            file_sha1: Some(sha1),
            file_name: Some("video.mp4".to_string()),
            r#type: Some(FileType {
                r#type: Some(Self::BUSINESS_TYPE),
                pic_format: Some(0),
                video_format: Some(0),
                voice_format: Some(0),
            }),
            width: Some(self.width),
            height: Some(self.height),
            time: Some(self.duration_secs()),
            original: Some(0),
        };
        Ok(info)
    }
}

impl LocalVideo {
    pub(crate) fn duration_secs(&self) -> u32 {
        self.duration.as_secs_f32().round() as u32
    }

    pub(crate) fn build_thumbnail_file_info(&self) -> anyhow::Result<FileInfo> {
        let mut info = self.thumbnail.build_file_info()?;
        info.file_name = Some(format!("video.{}", self.thumbnail.format));
        info.original = Some(0);
        if info.width.unwrap_or_default() == 0 {
            info.width = Some(self.width);
        }
        if info.height.unwrap_or_default() == 0 {
            info.height = Some(self.height);
        }
        Ok(info)
    }

    pub(crate) fn highway_sha1_hashes(&self) -> Vec<Bytes> {
        let mut hashes = Vec::with_capacity(self.sha1_states.len() + 1);
        hashes.extend(self.sha1_states.iter().cloned());
        hashes.push(Bytes::copy_from_slice(&self.sha1));
        hashes
    }

    pub fn from_parts(
        data: impl Into<Bytes>,
        thumbnail: LocalImage,
        width: u32,
        height: u32,
        duration: Duration,
    ) -> Self {
        let data = data.into();
        let hashes = hash_reader_with_sha1_stream(&mut Cursor::new(data.as_ref()))
            .expect("in-memory cursor read cannot fail");

        Self {
            size: hashes.size,
            md5: hashes.md5,
            sha1: hashes.sha1,
            sha1_states: hashes.sha1_states,
            width,
            height,
            duration,
            thumbnail,
            stream: Some(Box::new(Cursor::new(data))),
        }
    }

    pub async fn from_path_with_thumbnail(
        path: impl AsRef<Path>,
        thumbnail: LocalImage,
        width: u32,
        height: u32,
        duration: Duration,
    ) -> anyhow::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (file, hashes) = tokio::task::spawn_blocking(move || {
            let mut file = std::fs::File::open(&path)?;
            let hashes = hash_reader_with_sha1_stream(&mut file)?;
            file.seek(SeekFrom::Start(0))?;
            anyhow::Ok((file, hashes))
        })
        .await??;

        Ok(Self {
            size: hashes.size,
            md5: hashes.md5,
            sha1: hashes.sha1,
            sha1_states: hashes.sha1_states,
            width,
            height,
            duration,
            thumbnail,
            stream: Some(Box::new(File::from_std(file))),
        })
    }

    #[cfg(feature = "video-probe")]
    pub async fn from_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (file, hashes, width, height, duration, thumbnail) =
            tokio::task::spawn_blocking(move || {
                let (width, height, duration, thumbnail) =
                    inspect_video_source(koura_media::MediaSource::path(&path))?;
                let mut file = std::fs::File::open(&path)?;
                let hashes = hash_reader_with_sha1_stream(&mut file)?;
                file.seek(SeekFrom::Start(0))?;
                anyhow::Ok((file, hashes, width, height, duration, thumbnail))
            })
            .await??;

        Ok(Self {
            size: hashes.size,
            md5: hashes.md5,
            sha1: hashes.sha1,
            sha1_states: hashes.sha1_states,
            width,
            height,
            duration,
            thumbnail,
            stream: Some(Box::new(File::from_std(file))),
        })
    }

    #[cfg(feature = "video-probe")]
    pub async fn from_bytes(data: impl Into<Bytes>) -> anyhow::Result<Self> {
        let data = data.into();
        let probe_bytes = data.clone();
        let (width, height, duration, thumbnail) = tokio::task::spawn_blocking(move || {
            inspect_video_source(koura_media::MediaSource::bytes(probe_bytes))
        })
        .await??;

        Ok(Self::from_parts(data, thumbnail, width, height, duration))
    }
}

#[cfg(all(test, feature = "video-probe"))]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::message::ImageFormat;

    fn sample_gif_bytes() -> Vec<u8> {
        vec![
            b'G', b'I', b'F', b'8', b'9', b'a', 0x04, 0x00, 0x04, 0x00, 0x80, 0x00, 0x00, 0xFF,
            0x00, 0x00, 0x00, 0x00, 0xFF, 0x21, 0xF9, 0x04, 0x00, 0x0A, 0x00, 0x00, 0x00, 0x2C,
            0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x04, 0x00, 0x00, 0x02, 0x05, 0x84, 0x8F, 0xA9,
            0xCB, 0xED, 0x00, 0x3B,
        ]
    }

    #[tokio::test]
    async fn video_probe_from_bytes_and_from_path_extract_metadata_and_thumbnail() {
        let gif = sample_gif_bytes();

        let mut from_bytes = LocalVideo::from_bytes(gif.clone()).await.unwrap();
        assert_eq!(from_bytes.size, gif.len());
        assert_eq!((from_bytes.width, from_bytes.height), (4, 4));
        assert_eq!(from_bytes.thumbnail.format, ImageFormat::Jpeg);
        assert_eq!(
            (from_bytes.thumbnail.width, from_bytes.thumbnail.height),
            (4, 4)
        );

        let mut thumb_data = Vec::new();
        from_bytes
            .thumbnail
            .stream
            .as_mut()
            .unwrap()
            .read_to_end(&mut thumb_data)
            .await
            .unwrap();
        assert!(thumb_data.starts_with(&[0xFF, 0xD8, 0xFF]));

        let temp_path =
            std::env::temp_dir().join(format!("koura_video_probe_test_{}.gif", std::process::id()));
        tokio::fs::write(&temp_path, &gif).await.unwrap();
        let res = LocalVideo::from_path(&temp_path).await;
        let _ = tokio::fs::remove_file(&temp_path).await;

        let mut from_path = res.unwrap();
        assert_eq!(from_path.size, gif.len());
        assert_eq!(from_path.md5, from_bytes.md5);
        assert_eq!(from_path.sha1, from_bytes.sha1);
        assert_eq!((from_path.width, from_path.height), (4, 4));

        let mut read_back = Vec::new();
        from_path
            .stream
            .as_mut()
            .unwrap()
            .read_to_end(&mut read_back)
            .await
            .unwrap();
        assert_eq!(read_back, gif);
    }
}
