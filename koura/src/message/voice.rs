use std::{
    collections::VecDeque,
    fmt::Display,
    io::{BufReader, Cursor, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

use bytes::Bytes;
use digest::Digest;
use koura_media::voice;
use koura_proto::{
    message::v2::{CommonElem, Elem},
    service::v2::{FileInfo, FileType, MsgInfo},
};
use md5::Md5;
use prost::Message;
use sha1::Sha1;
use tokio::fs::File;

use crate::{
    common::entity::Scene,
    message::{
        MessageDecodeCommonElem, MessageEncode, RichMedia, RichMediaExt,
        utils::{extract_info, hash_reader},
    },
    try_parse_hash,
    utils::io::AsyncStream,
};

/// 语音消息
#[derive(Debug, Clone)]
pub struct Voice {
    pub summary: String,
    pub md5: [u8; 16],
    pub sha1: [u8; 20],
    pub duration: u32,
    pub(crate) msg_info: Box<MsgInfo>,
}

impl Display for Voice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[语音]")
    }
}

impl MessageEncode for Voice {
    fn encode(self, scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        let elems = vec![Elem {
            common_elem: Some(CommonElem {
                service_type: Some(48),
                pb_elem: Some(self.msg_info.encode_to_vec().into()),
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

    fn decode_commom_elem(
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
        ) = extract_info(pb_elem)?;
        let pic_ext_biz_info = msg_info
            .ext_biz_info
            .as_ref()
            .and_then(|info| info.pic.as_ref());

        Ok(Some(Self {
            summary: pic_ext_biz_info
                .and_then(|t| t.text_summary.as_ref())
                .cloned()
                .unwrap_or_default(),
            md5: try_parse_hash!(file_hash.unwrap_or_default())?,
            sha1: try_parse_hash!(file_sha1.unwrap_or_default())?,
            duration: time.unwrap_or_default(),
            msg_info: Box::new(msg_info),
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

    pub async fn from_path(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (file, size, md5, sha1, duration) = tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(&path)?;
            let mut reader = BufReader::new(file);
            let duration = voice::inspect_reader(&mut reader)?.duration();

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

    pub async fn from_bytes(data: impl Into<Bytes>) -> anyhow::Result<Self> {
        let data = data.into();
        let duration = voice::inspect(&data)?.duration();
        let size = data.len();
        let md5 = Md5::digest(&data).into();
        let sha1 = Sha1::digest(&data).into();

        Ok(Self {
            size,
            summary: None,
            md5,
            sha1,
            duration,
            stream: Some(Box::new(Cursor::new(data))),
        })
    }
}

#[cfg(test)]
mod tests {
    use koura_media::{amr::AMR_NB_HEADER, silk};
    use tokio::io::AsyncReadExt;

    use super::*;

    fn synthetic_amr_nb(frames: usize) -> Vec<u8> {
        let mut data = AMR_NB_HEADER.to_vec();
        for _ in 0..frames {
            // FT=7 (12.2 kbps) -> 1 header + 31 payload bytes = 20 ms
            data.push((7 << 3) | 0x04);
            data.resize(data.len() + 31, 0x55);
        }
        data
    }

    #[tokio::test]
    async fn from_bytes_and_path_amr_and_silk() {
        // 75 AMR-NB frames = 1500 ms -> rounds to 2s
        let amr = synthetic_amr_nb(75);
        let mut voice_amr = LocalVoice::from_bytes(amr.clone()).await.unwrap();
        assert_eq!(voice_amr.duration, Duration::from_millis(1500));
        assert_eq!(voice_amr.duration_secs(), 2);
        assert_eq!(voice_amr.size, amr.len());
        assert_eq!(voice_amr.md5, <[u8; 16]>::from(Md5::digest(&amr)));
        assert_eq!(voice_amr.sha1, <[u8; 20]>::from(Sha1::digest(&amr)));

        let mut read_back = Vec::new();
        voice_amr
            .stream
            .take()
            .unwrap()
            .read_to_end(&mut read_back)
            .await
            .unwrap();
        assert_eq!(read_back, amr);

        // 1000 ms SILK v3 stream (24 kHz mono s16le = 48_000 bytes)
        let encoded = silk::encode_pcm(vec![0u8; 48_000]).run().unwrap();
        let dir = std::env::temp_dir();
        let silk_path = dir.join(format!("koura_test_voice_{}.silk", std::process::id()));
        std::fs::write(&silk_path, &encoded.data).unwrap();

        let mut voice_silk = LocalVoice::from_path(&silk_path).await.unwrap();
        assert_eq!(voice_silk.duration, Duration::from_secs(1));
        assert_eq!(voice_silk.duration_secs(), 1);
        assert_eq!(voice_silk.size, encoded.data.len());
        assert_eq!(voice_silk.md5, <[u8; 16]>::from(Md5::digest(&encoded.data)));
        assert_eq!(
            voice_silk.sha1,
            <[u8; 20]>::from(Sha1::digest(&encoded.data))
        );

        let mut silk_read_back = Vec::new();
        voice_silk
            .stream
            .take()
            .unwrap()
            .read_to_end(&mut silk_read_back)
            .await
            .unwrap();
        assert_eq!(silk_read_back, encoded.data.as_ref());

        let _ = std::fs::remove_file(&silk_path);
    }

    #[tokio::test]
    async fn from_bytes_rejects_unknown_audio() {
        assert!(LocalVoice::from_bytes(b"not silk or amr".to_vec()).await.is_err());
    }
}
