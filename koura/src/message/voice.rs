use std::{collections::VecDeque, io::Cursor, time::Duration};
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
use koura_types::message::Voice;
use md5::Md5;
use sha1::Sha1;
#[cfg(feature = "media-probe")]
use tokio::fs::File;

#[cfg(feature = "media-probe")]
use crate::message::utils::hash_reader;
use crate::{
    common::entity::Scene,
    message::{
        MessageDecodeCommonElem, MessageEncode, RichMedia, RichMediaExt,
        utils::{extract_info, parse_hash},
    },
    utils::io::AsyncStream,
};

impl MessageEncode for Voice {
    fn encode(self, scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        let pb_elem = self
            .opaque
            .ok_or_else(|| anyhow::anyhow!("voice is missing opaque msg_info payload"))?;
        let elems = vec![Elem {
            common_elem: Some(CommonElem {
                service_type: Some(48),
                pb_elem: Some(pb_elem),
                #[allow(clippy::identity_op)]
                business_type: Some(scene.business_type() * 10 + 2),
            }),
            ..Default::default()
        }];
        Ok(elems)
    }
}

impl MessageDecodeCommonElem for Voice {
    const SERVICE_TYPE: u32 = 48;
    const CATEGORY: u32 = 2;

    fn decode_common_elem(
        pb_elem: Bytes,
        _elem: Elem,
        _elems: &mut VecDeque<Elem>,
        _scene: &Scene,
    ) -> anyhow::Result<Option<Self>> {
        let (
            msg_info,
            _index_node,
            FileInfo {
                file_hash,
                file_sha1,
                time,
                ..
            },
        ) = extract_info(&pb_elem)?;
        let pic_ext_biz_info = msg_info
            .ext_biz_info
            .as_ref()
            .and_then(|info| info.pic.as_ref());

        Ok(Some(Self {
            summary: pic_ext_biz_info
                .and_then(|t| t.text_summary.as_ref())
                .cloned()
                .unwrap_or_default(),
            md5: parse_hash(file_hash.as_deref().unwrap_or_default())?,
            sha1: parse_hash(file_sha1.as_deref().unwrap_or_default())?,
            duration: time.unwrap_or_default(),
            opaque: Some(pb_elem),
        }))
    }
}

pub struct LocalVoice {
    pub(crate) size: usize,
    pub(crate) summary: Option<String>,
    pub(crate) md5: [u8; 16],
    pub(crate) sha1: [u8; 20],
    pub(crate) duration: Duration,
    pub(crate) stream: Option<AsyncStream>,
}

impl RichMedia for LocalVoice {
    const REQUEST_TYPE: u32 = 2;
    const BUSINESS_TYPE: u32 = 3;
}

impl RichMediaExt for LocalVoice {
    fn build_file_info(&self) -> anyhow::Result<FileInfo> {
        let md5 = hex::encode(self.md5);
        let sha1 = hex::encode(self.sha1);
        let file_name = format!("{}.{}", md5, "amr");
        let info = FileInfo {
            file_size: Some(self.size as u32),
            file_hash: Some(md5),
            file_sha1: Some(sha1),
            file_name: Some(file_name),
            r#type: Some(FileType {
                r#type: Some(Self::BUSINESS_TYPE),
                voice_format: Some(1),
                ..Default::default()
            }),
            time: Some(self.duration_secs()),
            ..Default::default()
        };
        Ok(info)
    }
}

impl LocalVoice {
    pub(crate) fn duration_secs(&self) -> u32 {
        self.duration.as_secs_f32().round() as u32
    }

    /// 使用已知的语音字节与时长构造 `LocalVoice`（不依赖 `media-probe` feature）
    pub fn from_parts(data: impl Into<Bytes>, duration: Duration) -> Self {
        let data = data.into();
        let size = data.len();
        let md5 = Md5::digest(&data).into();
        let sha1 = Sha1::digest(&data).into();

        Self {
            size,
            summary: None,
            md5,
            sha1,
            duration,
            stream: Some(Box::new(Cursor::new(data))),
        }
    }

    #[cfg(feature = "media-probe")]
    pub async fn from_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (file, size, md5, sha1, duration) = tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(&path)?;
            let mut reader = BufReader::new(file);
            let duration = koura_media::voice::inspect_reader(&mut reader)?.duration();

            let mut file = reader.into_inner();
            file.seek(SeekFrom::Start(0))?;
            let (size, md5, sha1) = hash_reader(&mut file)?;
            file.seek(SeekFrom::Start(0))?;

            anyhow::Ok((file, size, md5, sha1, duration))
        })
        .await??;

        Ok(Self {
            size,
            summary: None,
            md5,
            sha1,
            duration,
            stream: Some(Box::new(File::from_std(file))),
        })
    }

    #[cfg(feature = "media-probe")]
    pub async fn from_bytes(data: impl Into<Bytes>) -> anyhow::Result<Self> {
        let data = data.into();
        let duration = koura_media::voice::inspect(&data)?.duration();
        Ok(Self::from_parts(data, duration))
    }
}

