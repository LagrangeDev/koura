#[cfg(feature = "media-probe")]
use std::io::Read;

#[cfg(feature = "media-probe")]
use digest::Digest;
use koura_proto::service::v2::{FileInfo, IndexNode, MsgInfo};
#[cfg(feature = "media-probe")]
use md5::Md5;
use prost::Message;
#[cfg(feature = "media-probe")]
use sha1::Sha1;

#[cfg(feature = "media-probe")]
pub(crate) fn hash_reader<R: Read>(reader: &mut R) -> std::io::Result<(usize, [u8; 16], [u8; 20])> {
    let mut md5_hasher = Md5::new();
    let mut sha1_hasher = Sha1::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut size = 0usize;

    loop {
        let count = reader.read(&mut buf)?;
        if count == 0 {
            break;
        }
        let chunk = &buf[..count];
        md5_hasher.update(chunk);
        sha1_hasher.update(chunk);
        size += count;
    }

    Ok((
        size,
        md5_hasher.finalize().into(),
        sha1_hasher.finalize().into(),
    ))
}

pub(crate) fn extract_info(pb: &[u8]) -> anyhow::Result<(MsgInfo, IndexNode, FileInfo)> {
    let msg_info = MsgInfo::decode(pb)?;
    let index_node = msg_info
        .msg_info_body
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Missing msg_info_body"))?
        .index
        .ok_or_else(|| anyhow::anyhow!("Message info index0 is empty"))?;
    let file_info = index_node
        .info
        .clone()
        .ok_or_else(|| anyhow::anyhow!("Message info is empty"))?;
    Ok((msg_info, index_node, file_info))
}

#[macro_export]
macro_rules! try_parse_hash {
    ($val:expr) => {
        try_parse_hash!($val, "parse hash error")
    };
    ($val:expr, $msg:expr) => {
        hex::decode($val)?
            .try_into()
            .map_err(|e| anyhow::anyhow!("{}, raw data {:?}", $msg, e))
    };
}
